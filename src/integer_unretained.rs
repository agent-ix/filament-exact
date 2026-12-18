// SPDX-License-Identifier: AGPL-3.0-or-later
//! Integer arithmetic and division on the shared accounting cursor that retain
//! no result.
//!
//! A decimal or quantity route composes several integer operations and retains
//! only its own final value, once. The retaining entries
//! ([`crate::evaluate_integer_arithmetic_v2`], [`crate::evaluate_integer_division_v2`])
//! each end with a `ResultRetention` grant, so composing them would charge one
//! result unit per intermediate. The entries here make every other grant of
//! those operations (the size gate, the capacity and compute blocks, the domain
//! size) and end at the pending event the owner names.

// The shared accounting stop types are large, as in `numeric.rs`.
#![allow(clippy::result_large_err)]

use alloc::vec::Vec;
use ix_trace_rs::implements;

use crate::accounting::LimitKind;
use crate::accounting_v2::{
    AdmissionResult, BulkPhase, Cursor, EventDescriptor, EventKind, GrantRequest, PreflightOutcome,
    SizeIncrement,
};
use crate::division::{DivisionMember, DivisionProfile};
use crate::integer::{Integer, IntegerDomain, IntegerInterval, IntegerReserveError};
use crate::numeric::{
    division_plan, evaluate_integer_division_member_unretained_v2,
    evaluate_integer_division_pair_unretained_v2 as evaluate_division_pair,
    integer_arithmetic_size, DivisionV2Error, IntegerArithmetic, IntegerV2Error,
    V2PhysicalReservation,
};
use crate::rational_unretained::FundedReservation;
use crate::reservation::{Reservation, Unlimited};
use crate::v2_funded::V2Funded;
use crate::ValueFundingRequest;

/// Updates in one compute block and bytes in one capacity block.
const COMPUTE_BLOCK_UPDATES: usize = 256;
const CAPACITY_BLOCK_BYTES: usize = 512;
const LIMB_BYTES: usize = core::mem::size_of::<u32>();

/// The blocks of one bulk schedule in event order: a phase kind and its block
/// count. Phases with no blocks are skipped.
type Phases = [(EventKind, u64); 4];

/// The size-derived grants of one integer arithmetic operation.
struct ArithmeticPlan {
    /// `IntegerBits` of the size gate.
    bits: u64,
    bulk: bool,
    phases: Phases,
}

impl ArithmeticPlan {
    fn of(operation: IntegerArithmetic<'_>) -> Result<Self, IntegerV2Error> {
        let (left_bits, right_bits) = match operation {
            IntegerArithmetic::Add(left, right)
            | IntegerArithmetic::Subtract(left, right)
            | IntegerArithmetic::Multiply(left, right) => {
                (left.magnitude_bits(), right.magnitude_bits())
            }
            IntegerArithmetic::Negate(operand) => (operand.magnitude_bits(), 0),
        };
        let bits = integer_arithmetic_size(operation)
            .ok_or(IntegerV2Error::SizeOverflow)?
            .max(left_bits)
            .max(right_bits);
        let limbs = |bits: u64| {
            usize::try_from(bits)
                .map(|bits| bits.div_ceil(32).max(1))
                .map_err(|_| IntegerV2Error::SizeOverflow)
        };
        let blocks = |count: usize, block: usize| {
            u64::try_from(count.div_ceil(block)).map_err(|_| IntegerV2Error::SizeOverflow)
        };
        let overflow = || IntegerV2Error::SizeOverflow;
        let none = (EventKind::Span, 0);
        if let IntegerArithmetic::Multiply(..) = operation {
            let (n, m) = (limbs(left_bits)?, limbs(right_bits)?);
            let a = n
                .checked_add(m)
                .and_then(|sum| sum.checked_add(1))
                .ok_or_else(overflow)?;
            let cross = n.checked_mul(m).ok_or_else(overflow)?;
            let envelope = a
                .checked_mul(2)
                .and_then(|ends| ends.checked_add(cross))
                .ok_or_else(overflow)?;
            let bytes = a.checked_mul(LIMB_BYTES).ok_or_else(overflow)?;
            return Ok(Self {
                bits,
                bulk: envelope > COMPUTE_BLOCK_UPDATES || bytes > CAPACITY_BLOCK_BYTES,
                phases: [
                    (
                        EventKind::BulkCapacity(BulkPhase::MultiplyCapacity),
                        blocks(bytes, CAPACITY_BLOCK_BYTES)?,
                    ),
                    (
                        EventKind::BulkCompute(BulkPhase::MultiplyInitialization),
                        blocks(a, COMPUTE_BLOCK_UPDATES)?,
                    ),
                    (
                        EventKind::BulkCompute(BulkPhase::MultiplyCrossProduct),
                        blocks(cross, COMPUTE_BLOCK_UPDATES)?,
                    ),
                    (
                        EventKind::BulkCompute(BulkPhase::MultiplyFinish),
                        blocks(a, COMPUTE_BLOCK_UPDATES)?,
                    ),
                ],
            });
        }
        let operand_limbs = limbs(left_bits.max(right_bits))?;
        let bytes = operand_limbs
            .checked_add(1)
            .and_then(|limbs| limbs.checked_mul(LIMB_BYTES))
            .ok_or_else(overflow)?;
        let envelope = operand_limbs
            .checked_mul(5)
            .and_then(|work| work.checked_add(6))
            .ok_or_else(overflow)?;
        Ok(Self {
            bits,
            bulk: envelope > COMPUTE_BLOCK_UPDATES || bytes > CAPACITY_BLOCK_BYTES,
            phases: [
                (
                    EventKind::BulkCapacity(BulkPhase::IntegerArithmeticCapacity),
                    blocks(bytes, CAPACITY_BLOCK_BYTES)?,
                ),
                (
                    EventKind::BulkCompute(BulkPhase::IntegerArithmeticCompute),
                    blocks(envelope, COMPUTE_BLOCK_UPDATES)?,
                ),
                none,
                none,
            ],
        })
    }

    /// The bulk events in stream order; none when the operation is ordinary.
    fn events(&self) -> impl Iterator<Item = (EventKind, u64)> + '_ {
        let phases: &[(EventKind, u64)] = if self.bulk { &self.phases } else { &[] };
        phases
            .iter()
            .flat_map(|(kind, blocks)| (0..*blocks).map(move |block| (*kind, block)))
    }
}

/// The work grants and the first event of one unretained integer arithmetic
/// operation, for a caller that must name the pending events around it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IntegerArithmeticUnretainedV2Schedule {
    /// One W per capacity and compute block; zero for an ordinary operation.
    pub work_grants: u64,
    /// The kind the first grant is recorded at: the first capacity block
    /// (block 0) for a bulk operation, and `None` for an ordinary one, whose
    /// one grant is a `ScalarSize`. This is informational: the cursor's
    /// pending event kind is never compared with it, so a caller that learns
    /// whether the operation is bulk only after its predecessor ran need not
    /// have named it.
    pub first_event: Option<EventKind>,
}

/// The [`IntegerArithmeticUnretainedV2Schedule`] of `operation`, from operand
/// sizes alone.
#[doc(hidden)]
#[implements("FR-418-AC-2")]
pub fn integer_arithmetic_unretained_v2_schedule(
    operation: IntegerArithmetic<'_>,
) -> Result<IntegerArithmeticUnretainedV2Schedule, IntegerV2Error> {
    let plan = ArithmeticPlan::of(operation)?;
    let work_grants = plan
        .events()
        .try_fold(0_u64, |total, _| total.checked_add(1))
        .ok_or(IntegerV2Error::SizeOverflow)?;
    Ok(IntegerArithmeticUnretainedV2Schedule {
        work_grants,
        first_event: plan.bulk.then_some(plan.phases[0].0),
    })
}

/// Evaluate one `Add`, `Subtract`, `Multiply` or `Negate` through the cursor
/// without retaining the result.
///
/// The admissions are those of [`crate::evaluate_integer_arithmetic_v2`]: the
/// size gate `IntegerBits = max(operand bits, result bound bits)` comes before
/// any work, an ordinary envelope (at most 256 updates and 512 bytes) pays no
/// W, and a bulk envelope pays one W per capacity and compute block before the
/// kernel runs. No `ResultRetention` grant is made, so the operation consumes
/// no result unit; the owner retains its own value once.
///
/// # Pending-event contract
///
/// The cursor may be pending at any event kind. Each grant is recorded at the
/// kind and phase block of the operation's own schedule, at the pending
/// ordinal and locus, so only an ordinal mismatch is an error. *Ordinary*
/// operands make one `ScalarSize` grant (size gate only: W 0, R 0), ending at
/// `next_pending`. *Bulk* operands (see
/// [`integer_arithmetic_unretained_v2_schedule`]) make one W grant per
/// `BulkCapacity` block then `BulkCompute` block (`MultiplyCapacity` for
/// multiply, `IntegerArithmeticCapacity` otherwise); the size gate rides on
/// the first; every inner next event is built by the operation with the
/// pending locus; the last grant ends at `next_pending`, whose stream ordinal
/// must be the pending ordinal plus the work grants (the ordinary case: plus
/// one). `next_pending` is the owner's next event: its next operation's size
/// gate or its own result retention. With `bound`, a result outside it
/// returns [`IntegerV2Error::DomainRefused`] after the bulk grants and before
/// the ordinary grant is committed; the cursor is then at `next_pending` for a
/// bulk operation and unmoved for an ordinary one.
#[doc(hidden)]
#[implements("FR-418-AC-2", "FR-418-AC-4")]
pub fn evaluate_integer_arithmetic_unretained_v2(
    operation: IntegerArithmetic<'_>,
    bound: Option<&IntegerInterval>,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
) -> Result<Integer, IntegerV2Error> {
    evaluate_arithmetic_reserved(operation, bound, cursor, next_pending, &mut Unlimited)
}

/// [`evaluate_integer_arithmetic_unretained_v2`] with the caller's native
/// funding.
///
/// Every native request reaches `before` exactly once, in execution order
/// and before it takes effect. For add, subtract and negate these are the
/// requests of the guarded limb kernel. For multiply they are, in order, one
/// `Reserve` of the product buffer (`4 * (n + m + 1)` bytes), then for each
/// block of up to 256 buffer limbs an `InitializeInteger` and a `Work` of
/// that many limbs, then one `Work` per 256 cross-product updates, then one
/// `Work` per 256 finish limbs. A refusal by `before` is
/// [`V2Funded::Funding`] carrying the caller's error unchanged; grants
/// already made stay paid and no value is returned. Every other stop is
/// [`V2Funded::Accounting`]. The grants, the pending-event contract and the
/// cancellation points are those of [`evaluate_integer_arithmetic_unretained_v2`].
#[doc(hidden)]
#[implements("FR-418-AC-2", "FR-418-AC-4")]
pub fn evaluate_integer_arithmetic_unretained_v2_with_funding<E>(
    operation: IntegerArithmetic<'_>,
    bound: Option<&IntegerInterval>,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
    before: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
) -> Result<Integer, V2Funded<E, IntegerV2Error>> {
    let mut funded = FundedReservation {
        before,
        refusal: None,
    };
    let result = evaluate_arithmetic_reserved(operation, bound, cursor, next_pending, &mut funded);
    funded.finish(result)
}

fn evaluate_arithmetic_reserved(
    operation: IntegerArithmetic<'_>,
    bound: Option<&IntegerInterval>,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
    reservation: &mut dyn Reservation,
) -> Result<Integer, IntegerV2Error> {
    let plan = ArithmeticPlan::of(operation)?;
    let sizes = || {
        alloc::vec![SizeIncrement {
            kind: LimitKind::IntegerBits,
            amount: plan.bits,
        }]
    };
    let token = if plan.bulk {
        grant_bulk(cursor, &plan, sizes(), next_pending)?;
        None
    } else {
        match cursor.preflight(GrantRequest {
            event: event_at(cursor.pending(), EventKind::ScalarSize, None),
            next_pending,
            work: 0,
            results: 0,
            projection: 0,
            sizes: sizes(),
        }) {
            PreflightOutcome::Ready(token) => Some(token),
            PreflightOutcome::Stopped(stop) => return Err(IntegerV2Error::Preflight(stop)),
        }
    };
    if cursor.observe_cancellation().is_some() {
        return Err(IntegerV2Error::CancellationObserved);
    }
    let result = match operation {
        IntegerArithmetic::Multiply(left, right) => multiply(left, right, cursor, reservation)?,
        linear => add_subtract(linear, cursor, reservation)?,
    };
    if bound.is_some_and(|domain| !domain.contains(&result)) {
        return Err(IntegerV2Error::DomainRefused);
    }
    if let Some(token) = token {
        match cursor.commit(token) {
            AdmissionResult::Granted(_) => {}
            stopped => return Err(IntegerV2Error::Admission(stopped)),
        }
    }
    Ok(result)
}

/// The event a grant is recorded at: the schedule's kind and phase block at
/// the pending ordinal and locus. The pending event's own kind is not
/// compared; only its ordinal must be the grant's.
fn event_at(
    pending: &EventDescriptor,
    kind: EventKind,
    phase_block: Option<u64>,
) -> EventDescriptor {
    EventDescriptor {
        kind,
        stream_ordinal: pending.stream_ordinal,
        phase_block,
        locus: pending.locus.clone(),
    }
}

fn grant_bulk(
    cursor: &mut Cursor<'_>,
    plan: &ArithmeticPlan,
    sizes: Vec<SizeIncrement>,
    next_pending: EventDescriptor,
) -> Result<(), IntegerV2Error> {
    let mut sizes = Some(sizes);
    let mut events = plan.events().peekable();
    while let Some((kind, block)) = events.next() {
        let pending = cursor.pending().clone();
        let following = match events.peek() {
            Some((next_kind, next_block)) => EventDescriptor {
                kind: *next_kind,
                stream_ordinal: pending
                    .stream_ordinal
                    .checked_add(1)
                    .ok_or(IntegerV2Error::SizeOverflow)?,
                phase_block: Some(*next_block),
                locus: pending.locus.clone(),
            },
            None => next_pending.clone(),
        };
        let token = match cursor.preflight(GrantRequest {
            event: event_at(&pending, kind, Some(block)),
            next_pending: following,
            work: 1,
            results: 0,
            projection: 0,
            sizes: sizes.take().unwrap_or_default(),
        }) {
            PreflightOutcome::Ready(token) => token,
            PreflightOutcome::Stopped(stop) => return Err(IntegerV2Error::Preflight(stop)),
        };
        match cursor.commit(token) {
            AdmissionResult::Granted(_) => {}
            stopped => return Err(IntegerV2Error::Admission(stopped)),
        }
    }
    Ok(())
}

fn add_subtract(
    operation: IntegerArithmetic<'_>,
    cursor: &mut Cursor<'_>,
    reservation: &mut dyn Reservation,
) -> Result<Integer, IntegerV2Error> {
    let zero = Integer::zero();
    let (left, right, subtract) = match operation {
        IntegerArithmetic::Add(left, right) => (left, right, false),
        IntegerArithmetic::Subtract(left, right) => (left, right, true),
        IntegerArithmetic::Negate(operand) => (&zero, operand, true),
        IntegerArithmetic::Multiply(..) => return Err(IntegerV2Error::NativeFallbackRequired),
    };
    let mut reservation = V2PhysicalReservation {
        cursor,
        inner: reservation,
        since_poll: 0,
        cancelled: false,
    };
    let result = if subtract {
        left.sub_reserved(right, &mut reservation)
    } else {
        left.add_reserved(right, &mut reservation)
    };
    if reservation.cancelled {
        return Err(IntegerV2Error::CancellationObserved);
    }
    result.map_err(IntegerV2Error::Kernel)
}

/// Schoolbook multiply into a buffer the grants already paid for, polling
/// cancellation after every bounded block.
fn multiply(
    left: &Integer,
    right: &Integer,
    cursor: &mut Cursor<'_>,
    reservation: &mut dyn Reservation,
) -> Result<Integer, IntegerV2Error> {
    let limbs = |value: &Integer| {
        usize::try_from(value.magnitude_bits())
            .map(|bits| bits.div_ceil(32).max(1))
            .map_err(|_| IntegerV2Error::SizeOverflow)
    };
    let (n, m) = (limbs(left)?, limbs(right)?);
    let digits = n
        .checked_add(m)
        .and_then(|sum| sum.checked_add(1))
        .ok_or(IntegerV2Error::SizeOverflow)?;
    let cross = n.checked_mul(m).ok_or(IntegerV2Error::SizeOverflow)?;
    let poll = |cursor: &mut Cursor<'_>| {
        if cursor.observe_cancellation().is_some() {
            Err(IntegerV2Error::CancellationObserved)
        } else {
            Ok(())
        }
    };
    let denied = |_| IntegerV2Error::Kernel(IntegerReserveError::Denied);
    let bytes = digits.saturating_mul(LIMB_BYTES);
    reservation.reserve(bytes).map_err(denied)?;
    let mut output = Vec::new();
    output.try_reserve_exact(digits).map_err(|_| {
        IntegerV2Error::Kernel(IntegerReserveError::Allocation { requested: bytes })
    })?;
    while output.len() < digits {
        let start = output.len();
        let end = (start + COMPUTE_BLOCK_UPDATES).min(digits);
        reservation
            .initialize_integer(start, end - start)
            .map_err(denied)?;
        reservation
            .mechanical_work((end - start) as u64)
            .map_err(denied)?;
        output.resize(end, 0);
        poll(cursor)?;
    }
    let mut carry = 0_u64;
    for start in (0..cross).step_by(COMPUTE_BLOCK_UPDATES) {
        let end = (start + COMPUTE_BLOCK_UPDATES).min(cross);
        reservation
            .mechanical_work((end - start) as u64)
            .map_err(denied)?;
        carry = Integer::multiply_row_major_block(left, right, &mut output, start, end, carry);
        poll(cursor)?;
    }
    let mut normalized_len = 0;
    for start in (0..digits).step_by(COMPUTE_BLOCK_UPDATES) {
        let end = (start + COMPUTE_BLOCK_UPDATES).min(digits);
        reservation
            .mechanical_work((end - start) as u64)
            .map_err(denied)?;
        normalized_len =
            Integer::normalized_multiply_len_block(&output, start, end, normalized_len);
        poll(cursor)?;
    }
    output.truncate(normalized_len);
    Integer::from_scheduled_multiply(left.is_negative() ^ right.is_negative(), output)
        .map_err(IntegerV2Error::Kernel)
}

/// The size-derived schedule of one unretained integer division.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IntegerDivisionUnretainedV2Schedule {
    /// `IntegerBits` of the size gate: the larger operand's bit length.
    pub bits: u64,
    /// Capacity blocks, `BulkCapacity(IntegerDivisionCapacity)`; zero when the
    /// operands are ordinary or fit one capacity block.
    pub capacity_blocks: u64,
    /// Compute blocks, `BulkCompute(IntegerDivision)`; zero when ordinary.
    pub compute_blocks: u64,
}

impl IntegerDivisionUnretainedV2Schedule {
    /// One W per block.
    #[must_use]
    pub const fn work_grants(self) -> u64 {
        self.capacity_blocks + self.compute_blocks
    }

    /// The sizes of the first grant, the size gate: `IntegerBits` the larger
    /// operand's bit length and `ValueOccurrences` 2.
    #[must_use]
    pub fn first_sizes(self) -> [SizeIncrement; 2] {
        [
            SizeIncrement {
                kind: LimitKind::IntegerBits,
                amount: self.bits,
            },
            SizeIncrement {
                kind: LimitKind::ValueOccurrences,
                amount: 2,
            },
        ]
    }

    /// The grants of a single-member division: the size gate, the work
    /// blocks and one domain S. The owner's continuation is at the pending
    /// ordinal plus this count.
    #[must_use]
    pub const fn grants(self) -> u64 {
        self.work_grants() + 2
    }

    /// The grants of [`evaluate_integer_division_pair_unretained_v2`]: the
    /// single-member grants and a second domain S.
    #[must_use]
    pub const fn pair_grants(self) -> u64 {
        self.work_grants() + 3
    }
}

/// The [`IntegerDivisionUnretainedV2Schedule`] of `dividend / divisor`, from
/// operand sizes alone. A zero divisor is `Undefined` before any grant.
#[doc(hidden)]
#[implements("FR-396-AC-11", "FR-418-AC-2")]
pub fn integer_division_unretained_v2_schedule(
    dividend: &Integer,
    divisor: &Integer,
) -> Result<IntegerDivisionUnretainedV2Schedule, DivisionV2Error> {
    let plan = division_plan(dividend, divisor)?;
    let (capacity_blocks, compute_blocks) = if plan.bulk {
        (plan.capacity_blocks, plan.compute_blocks)
    } else {
        (0, 0)
    };
    Ok(IntegerDivisionUnretainedV2Schedule {
        bits: plan.bits,
        capacity_blocks,
        compute_blocks,
    })
}

/// Evaluate one division member through the caller's cursor without retaining
/// the result.
///
/// The admissions are those of [`crate::evaluate_integer_division_v2`]: a zero
/// divisor is `Undefined` before any grant; the size gate (`IntegerBits`
/// `max(bits(dividend), bits(divisor))`, `ValueOccurrences` 2) comes first;
/// bulk operands pay `capacity_blocks` capacity grants then `compute_blocks`
/// compute grants, 1 W each; the exact kernel runs after them; the domain size
/// (`ValueOccurrences` 3) is admitted and the quotient or remainder checked
/// against `domain`, a violation being `DivisionV2Error::Refused`. No
/// `ResultRetention` grant is made; the owner retains the returned integer
/// once.
///
/// # Pending-event contract
///
/// The cursor may be pending at any event kind; each grant is recorded at
/// its schedule's own kind and phase block at the pending ordinal and locus,
/// and only an ordinal mismatch is an error. `next_pending(n)` returns
/// the descriptor of stream ordinal `n` and is called once before each grant
/// for the event that follows it: with the pending ordinal `p`, the ordinary
/// division calls `next_pending(p + 1)` (the domain S, kind `ScalarSize`);
/// bulk division then calls `p + 1` for the first capacity block
/// (`BulkCapacity(IntegerDivisionCapacity)`, block 0, or
/// `BulkCompute(IntegerDivision)` block 0 when there are no capacity blocks),
/// the rest by block, then the domain S (`ScalarSize`, no block). The last
/// call, for the ordinal after the domain S, is the owner's continuation and
/// the last grant ends there. The grants between S and the domain S number
/// [`IntegerDivisionUnretainedV2Schedule::work_grants`]. A `Refused` result
/// leaves the cursor at the domain S, whose grant was not committed.
#[doc(hidden)]
#[implements("FR-396-AC-11", "FR-418-AC-2")]
pub fn evaluate_integer_division_unretained_v2(
    profile: DivisionProfile,
    member: DivisionMember,
    dividend: &Integer,
    divisor: &Integer,
    domain: &IntegerDomain,
    cursor: &mut Cursor<'_>,
    mut next_pending: impl FnMut(u64) -> EventDescriptor,
) -> Result<Integer, DivisionV2Error> {
    evaluate_integer_division_member_unretained_v2(
        profile,
        member,
        dividend,
        divisor,
        domain,
        false,
        cursor,
        &mut next_pending,
        &mut Unlimited,
    )
}

/// [`evaluate_integer_division_unretained_v2`] with the caller's native
/// funding: every native request of the exact kernel (and of building a
/// domain refusal's target) reaches `before` exactly once, in execution
/// order, before it takes effect. A refusal by `before` is
/// [`V2Funded::Funding`] carrying the caller's error unchanged, with the
/// grants already made paid and no value; every other stop is
/// [`V2Funded::Accounting`]. The grants and pending-event contract are those
/// of [`evaluate_integer_division_unretained_v2`].
#[doc(hidden)]
#[implements("FR-396-AC-11", "FR-418-AC-2")]
pub fn evaluate_integer_division_unretained_v2_with_funding<E>(
    profile: DivisionProfile,
    member: DivisionMember,
    dividend: &Integer,
    divisor: &Integer,
    domain: &IntegerDomain,
    cursor: &mut Cursor<'_>,
    mut next_pending: impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
) -> Result<Integer, V2Funded<E, DivisionV2Error>> {
    let mut funded = FundedReservation {
        before,
        refusal: None,
    };
    let result = evaluate_integer_division_member_unretained_v2(
        profile,
        member,
        dividend,
        divisor,
        domain,
        false,
        cursor,
        &mut next_pending,
        &mut funded,
    );
    funded.finish(result)
}

/// Evaluate the Euclidean remainder through the caller's cursor without
/// retaining the result, with the grants and pending-event contract of
/// [`evaluate_integer_division_unretained_v2`] for a remainder; a violation of
/// `domain` is `Refusal::ModuloOutOfDomain`.
#[doc(hidden)]
#[implements("FR-396-AC-11", "FR-418-AC-2")]
pub fn evaluate_integer_modulo_unretained_v2(
    dividend: &Integer,
    divisor: &Integer,
    domain: &IntegerDomain,
    cursor: &mut Cursor<'_>,
    mut next_pending: impl FnMut(u64) -> EventDescriptor,
) -> Result<Integer, DivisionV2Error> {
    evaluate_integer_division_member_unretained_v2(
        DivisionProfile::Euclidean,
        DivisionMember::Remainder,
        dividend,
        divisor,
        domain,
        true,
        cursor,
        &mut next_pending,
        &mut Unlimited,
    )
}

/// [`evaluate_integer_modulo_unretained_v2`] with the caller's native funding,
/// with the contract of [`evaluate_integer_division_unretained_v2_with_funding`].
#[doc(hidden)]
#[implements("FR-396-AC-11", "FR-418-AC-2")]
pub fn evaluate_integer_modulo_unretained_v2_with_funding<E>(
    dividend: &Integer,
    divisor: &Integer,
    domain: &IntegerDomain,
    cursor: &mut Cursor<'_>,
    mut next_pending: impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
) -> Result<Integer, V2Funded<E, DivisionV2Error>> {
    let mut funded = FundedReservation {
        before,
        refusal: None,
    };
    let result = evaluate_integer_division_member_unretained_v2(
        DivisionProfile::Euclidean,
        DivisionMember::Remainder,
        dividend,
        divisor,
        domain,
        true,
        cursor,
        &mut next_pending,
        &mut funded,
    );
    funded.finish(result)
}

/// Evaluate one division exposing both the quotient and the remainder through
/// the caller's cursor without retaining either.
///
/// One size gate, one set of bulk blocks and one run of the exact kernel serve
/// both members, as in [`evaluate_integer_division_unretained_v2`]; the domain
/// size (`ValueOccurrences` 3) is then admitted once per member, quotient
/// first and remainder second, and each member is checked against `domain`
/// after its own size grant. A violation is `DivisionV2Error::Refused` with
/// that member (`Refusal::DivisionOutOfDomain { member, .. }`) and that grant
/// uncommitted, so the cursor is at the refused member's domain S. No
/// `ResultRetention` is granted; the owner retains whichever members it keeps.
///
/// # Pending-event contract
///
/// As [`evaluate_integer_division_unretained_v2`] with a second domain S:
/// after the bulk blocks (their count is
/// [`IntegerDivisionUnretainedV2Schedule::work_grants`]) `next_pending(n)`
/// is called for the quotient's domain S (`ScalarSize`), then for the
/// remainder's domain S (`ScalarSize`), then for the owner's continuation at
/// the ordinal after the remainder's domain S, where the last grant ends. With
/// the size gate at ordinal `p` the owner's event is `p + work_grants + 3`.
#[doc(hidden)]
#[implements("FR-396-AC-11", "FR-418-AC-2")]
pub fn evaluate_integer_division_pair_unretained_v2(
    profile: DivisionProfile,
    dividend: &Integer,
    divisor: &Integer,
    domain: &IntegerDomain,
    cursor: &mut Cursor<'_>,
    mut next_pending: impl FnMut(u64) -> EventDescriptor,
) -> Result<(Integer, Integer), DivisionV2Error> {
    evaluate_division_pair(
        profile,
        dividend,
        divisor,
        domain,
        cursor,
        &mut next_pending,
        &mut Unlimited,
    )
}

/// [`evaluate_integer_division_pair_unretained_v2`] with the caller's native
/// funding, with the contract of
/// [`evaluate_integer_division_unretained_v2_with_funding`]: the one exact
/// kernel's requests reach `before` once for both members.
#[doc(hidden)]
#[implements("FR-396-AC-11", "FR-418-AC-2")]
pub fn evaluate_integer_division_pair_unretained_v2_with_funding<E>(
    profile: DivisionProfile,
    dividend: &Integer,
    divisor: &Integer,
    domain: &IntegerDomain,
    cursor: &mut Cursor<'_>,
    mut next_pending: impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
) -> Result<(Integer, Integer), V2Funded<E, DivisionV2Error>> {
    let mut funded = FundedReservation {
        before,
        refusal: None,
    };
    let result = evaluate_division_pair(
        profile,
        dividend,
        divisor,
        domain,
        cursor,
        &mut next_pending,
        &mut funded,
    );
    funded.finish(result)
}
