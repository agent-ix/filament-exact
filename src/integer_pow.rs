// SPDX-License-Identifier: AGPL-3.0-or-later
//! Integer power through the shared accounting cursor.
//!
//! The result size is checked before any work; the whole size-derived
//! reference envelope is granted before the value-dependent kernel starts; the
//! kernel then runs through the reserved multiply and polls cancellation at
//! bounded intervals.

// The shared accounting stop types are large, as in `numeric.rs`; boxing them
// is a branch-wide change.
#![allow(clippy::result_large_err)]

use alloc::vec::Vec;
use ix_trace_rs::implements;

use crate::accounting::LimitKind;
use crate::accounting_v2::{
    AdmissionResult, BulkPhase, CancellationStatus, Cursor, EventDescriptor, EventKind,
    GrantRequest, PreflightOutcome, PreflightStop, PreflightToken, SizeIncrement,
};
use crate::identity_copy::IdentityCopyError;
use crate::integer::{Integer, IntegerInterval, IntegerReserveError};
use crate::rational_unretained::FundedReservation;
use crate::reservation::{forward_funding_request, Reservation, ReservationDenied, Unlimited};
use crate::v2_funded::V2Funded;
use crate::value_funding::Funding;
use crate::ValueFundingRequest;

/// Bounded physical primitives between two cancellation polls.
const POLL_INTERVAL: u64 = 256;
/// Updates in one compute block and bytes in one capacity block.
const COMPUTE_BLOCK_UPDATES: u64 = 256;
const CAPACITY_BLOCK_BYTES: u64 = 512;
/// Limbs hold 32 bits.
const LIMB_BITS: u64 = 32;
const LIMB_BYTES: u64 = 4;
/// The shorter factor length, in limbs, from which `mul_reserved` splits
/// (`KARATSUBA_LIMBS` in `integer/reserved.rs`) and asks for scratch.
const KARATSUBA_LIMBS: u64 = 64;

/// Failure while evaluating an integer power through the shared cursor.
#[doc(hidden)]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum IntegerPowV2Error {
    /// Cancellation, a semantic-size denial or a request-shape failure stopped
    /// the operation before a grant committed.
    Preflight(PreflightStop),
    /// A logical grant was denied or cancelled while committing.
    Admission(AdmissionResult),
    /// Cancellation was observed between grants and the kernel, or inside a
    /// bounded physical chunk of the kernel. The unspent slot is the cursor's
    /// pending descriptor.
    CancellationObserved,
    /// The reserved exact kernel failed to allocate a block it was admitted.
    Kernel(IntegerReserveError),
    /// The size-derived reference envelope or a counter amount overflowed.
    SizeOverflow,
    /// The result is outside the declared domain.
    DomainRefused,
}

/// `base ^ |exponent|` through the caller's accounting cursor.
///
/// This is [`evaluate_integer_pow_unretained_v2`] followed by one
/// `ResultRetention` (R) grant for the kernel-created integer, so the two
/// entries share one accounting and differ only by that last event.
///
/// # Event stream
///
/// The cursor may be pending at any event kind; each grant is recorded at its
/// schedule's own kind and phase block at the pending ordinal. The operation
/// consumes, in order, the events of [`evaluate_integer_pow_unretained_v2`]
/// (its items 1 to 4: S, the bulk grants, the kernel, the optional domain S),
/// then:
///
/// 5. `ResultRetention` (R): results 1, W 0, P 0, for the kernel-created
///    integer, as division does. A denied R returns the stop with no value
///    and leaves every earlier grant paid. Trivial results pay it too.
///
/// `pending_for(n)` is called once, for the descriptor of stream
/// ordinal `n` that follows the R event; every event inside the
/// operation uses a descriptor the operation builds itself, with the locus of
/// the pending event it started from.
///
/// The reference envelope and the size gate are documented on
/// [`evaluate_integer_pow_unretained_v2`].
#[implements("FR-418-AC-2")]
#[doc(hidden)]
pub fn evaluate_integer_pow_v2(
    base: &Integer,
    exponent: &Integer,
    bound: Option<&IntegerInterval>,
    cursor: &mut Cursor<'_>,
    mut pending_for: impl FnMut(u64) -> EventDescriptor,
) -> Result<Integer, IntegerPowV2Error> {
    evaluate_with_kernel(
        base,
        exponent,
        bound,
        cursor,
        &mut pending_for,
        || {},
        |reservation, exponent| square_and_multiply(base, exponent, reservation),
    )
}

/// `base ^ |exponent|` through the caller's accounting cursor, without
/// retaining the result.
///
/// A composed operation (a decimal rescale, a power-of-ten multiply) admits
/// several integer intermediates on one cursor and retains only its own final
/// value, once. This entry makes every grant of [`evaluate_integer_pow_v2`]
/// except the final `ResultRetention`, so the intermediate consumes no result
/// unit.
///
/// # Pending-event contract
///
/// The cursor may be pending at any event kind: the operation records each
/// grant at the kind and phase block of its own schedule, at the cursor's
/// pending ordinal and locus, and only an ordinal mismatch is an error. The
/// operation consumes, in order:
///
/// 1. `evaluation.span` (S): `IntegerBits` high-water `bits(|base|^|exponent|)`
///    from [`Integer::power_product_bits`], saturated at `u64::MAX`, and
///    `ValueOccurrences` 2. Denial here means no work and no allocation.
/// 2. Bulk only: the envelope grants below, 1 W each.
/// 3. The kernel, which pays nothing and polls cancellation.
/// 4. With `bound`: `evaluation.span` (S) `ValueOccurrences` 3, checked after the
///    value exists. A result outside `bound` returns
///    [`IntegerPowV2Error::DomainRefused`] without committing this event.
///
/// The last grant is the last bulk block of item 2 when the power is bulk and
/// has no `bound`, the domain S of item 4 when there is a `bound`, and
/// otherwise the first S of item 1 (an ordinary power has no W). That grant
/// advances the cursor to `pending_for(n)`, called once, where `n` is the
/// stream ordinal after the last grant. The owner continues from that event:
/// its next operation's S, or its own result retention. Every earlier event
/// inside the operation uses a descriptor the operation builds itself, with
/// the locus of the pending event it started from. After a
/// [`IntegerPowV2Error::DomainRefused`] or a failed or cancelled kernel the
/// cursor is at the event the failed step was to leave, as in
/// [`evaluate_integer_pow_v2`].
///
/// # Reference envelope
///
/// Let `b = bits(|base|)` (`Integer::magnitude_bits`), `e = |exponent|` and
/// `limbs(k) = max(1, ceil(k*b / 32))`, the u32 limbs of `|base|^k` bounded
/// from sizes alone. The reference algorithm is left-to-right binary
/// exponentiation: `k = 1`, then for each bit of `e` below its top bit, high
/// to low, square (`k -> 2k`, operands `limbs(k) x limbs(k)`) and, if the bit
/// is set, multiply by the base (`k -> k+1`, operands `limbs(2k) x limbs(1)`).
///
/// One multiply step with operand limbs `n x m` has `A = n + m + 1`,
/// `X = n*m` and capacity `C = 4A + T` bytes, where the Karatsuba scratch
/// bound `T` is `0` when `min(n, m) < 64` and `4 * (8*max(n, m) + 512)`
/// otherwise. `T` bounds the scratch block `mul_reserved` requests
/// (`mul_scratch` in `integer/reserved.rs`) from sizes alone, with the same
/// bound `rational.rs` uses for its guard. The step pays one W for each block
/// of:
///
/// | phase (`BulkPhase`) | blocks |
/// |---|---|
/// | `MultiplyCapacity` (`BulkCapacity`) | `ceil(C / 512)` |
/// | `MultiplyInitialization` | `ceil(A / 256)` |
/// | `MultiplyCrossProduct` | `ceil(X / 256)` |
/// | `MultiplyFinish` | `ceil(A / 256)` |
///
/// emitted in that phase order with block ordinals from 0, per step, steps in
/// algorithm order. Total W is the sum over steps; unused credit is never
/// refunded. The envelope's total updates are `sum(2A + X)` and its total
/// capacity is `sum(C)` bytes. The operation is ordinary, with no W at all,
/// when total updates are at most 256 and total capacity at most 512 bytes;
/// otherwise it is bulk and pays the whole schedule before the kernel runs.
/// All arithmetic is checked and failure is `SizeOverflow` after the first S.
/// An overflowed envelope has no bulk blocks: the first S is the only grant
/// and it ends at `pending_for(p + 1)`, the caller's slot for the ordinal
/// after it, so the cursor is left at the caller's own event.
///
/// Trivial cases (`exponent == 0`, `base == 0`, `|base| == 1`) have no steps,
/// are ordinary and run no kernel.
///
/// The result size for the first S comes from [`Integer::power_product_bits`],
/// which is unmetered; this is accepted because it reads only the operands'
/// sizes and a bracketing precision, never the power itself.
#[implements("FR-418-AC-2")]
#[doc(hidden)]
pub fn evaluate_integer_pow_unretained_v2(
    base: &Integer,
    exponent: &Integer,
    bound: Option<&IntegerInterval>,
    cursor: &mut Cursor<'_>,
    pending_for: impl FnMut(u64) -> EventDescriptor,
) -> Result<Integer, IntegerPowV2Error> {
    evaluate_pow_reserved(base, exponent, bound, cursor, pending_for, &mut Unlimited)
}

/// [`evaluate_integer_pow_unretained_v2`] with the caller's native funding.
///
/// Every native request of the operation reaches `before` exactly once, in
/// execution order and before it takes effect: the size planning's limb work,
/// then each `Reserve`, `Work` and `InitializeInteger` of the guarded
/// multiplies. A refusal by `before` is [`V2Funded::Funding`] carrying the
/// caller's error unchanged; grants already made stay paid and no value is
/// returned. Every other stop is [`V2Funded::Accounting`] with its existing
/// precedence. The event stream, the pending-event contract and the
/// cancellation points are those of [`evaluate_integer_pow_unretained_v2`].
#[implements("FR-418-AC-2")]
#[doc(hidden)]
pub fn evaluate_integer_pow_unretained_v2_with_funding<E>(
    base: &Integer,
    exponent: &Integer,
    bound: Option<&IntegerInterval>,
    cursor: &mut Cursor<'_>,
    pending_for: impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
) -> Result<Integer, V2Funded<E, IntegerPowV2Error>> {
    let mut funded = FundedReservation {
        before,
        refusal: None,
    };
    let result = evaluate_pow_reserved(base, exponent, bound, cursor, pending_for, &mut funded);
    funded.finish(result)
}

fn evaluate_pow_reserved(
    base: &Integer,
    exponent: &Integer,
    bound: Option<&IntegerInterval>,
    cursor: &mut Cursor<'_>,
    mut pending_for: impl FnMut(u64) -> EventDescriptor,
    reservation: &mut dyn Reservation,
) -> Result<Integer, IntegerPowV2Error> {
    evaluate_unretained_with_kernel(
        base,
        exponent,
        bound,
        cursor,
        &mut pending_for,
        reservation,
        || {},
        |reservation, exponent| square_and_multiply(base, exponent, reservation),
    )
}

/// `10 ^ exponent` through the caller's accounting cursor, without retaining
/// the result: [`evaluate_integer_pow_unretained_v2`] with base ten and the
/// decimal scale as the exponent, with the same pending-event contract and
/// error.
///
/// The first S carries `bits(10^exponent)`, which equals
/// [`crate::power_of_ten_bits`]`(exponent)`, the `SB` term of a decimal
/// `sbits` size, so the caller's size model and this admission agree.
///
/// The grants are at stream ordinals `p ..= p + g - 1` for the pending
/// ordinal `p` and `g` grants (the size gate, the bulk blocks and a domain S
/// when `bound` is given); `pending_for` is called once, for the ordinal
/// `p + g` of the owner's continuation.
#[implements("FR-418-AC-2")]
#[doc(hidden)]
pub fn evaluate_integer_pow10_unretained_v2(
    exponent: u64,
    bound: Option<&IntegerInterval>,
    cursor: &mut Cursor<'_>,
    pending_for: impl FnMut(u64) -> EventDescriptor,
) -> Result<Integer, IntegerPowV2Error> {
    evaluate_integer_pow_unretained_v2(
        &Integer::from(10_i64),
        &Integer::from(exponent),
        bound,
        cursor,
        pending_for,
    )
}

/// [`evaluate_integer_pow10_unretained_v2`] with the caller's native funding,
/// with the contract of [`evaluate_integer_pow_unretained_v2_with_funding`].
#[implements("FR-418-AC-2")]
#[doc(hidden)]
pub fn evaluate_integer_pow10_unretained_v2_with_funding<E>(
    exponent: u64,
    bound: Option<&IntegerInterval>,
    cursor: &mut Cursor<'_>,
    pending_for: impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
) -> Result<Integer, V2Funded<E, IntegerPowV2Error>> {
    evaluate_integer_pow_unretained_v2_with_funding(
        &Integer::from(10_i64),
        &Integer::from(exponent),
        bound,
        cursor,
        pending_for,
        before,
    )
}

/// One multiply step of the reference algorithm, in blocks per phase.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct MultiplyStep {
    capacity: u64,
    initialization: u64,
    cross_product: u64,
    finish: u64,
}

/// The size-derived grants of one power, in algorithm order.
#[derive(Debug, Default)]
pub(crate) struct Envelope {
    steps: Vec<MultiplyStep>,
    pub(crate) updates: u64,
    pub(crate) capacity_bytes: u64,
}

impl Envelope {
    pub(crate) fn of(base_bits: u64, exponent: u64) -> Option<Self> {
        let limbs = |power: u64| {
            power
                .checked_mul(base_bits)
                .map(|bits| bits.div_ceil(LIMB_BITS).max(1))
        };
        let base_limbs = limbs(1)?;
        let mut envelope = Self::default();
        // The `e == 1` kernel must still create an owned result. Model that
        // copy as a multiply by one so its allocation is covered by the same
        // capacity envelope as every other result-producing step.
        if exponent == 1 {
            envelope.push(base_limbs, 1)?;
            return Some(envelope);
        }
        let mut power = 1_u64;
        let top = exponent.checked_ilog2()?;
        for bit in (0..top).rev() {
            let operand = limbs(power)?;
            envelope.push(operand, operand)?;
            power = power.checked_mul(2)?;
            if exponent >> bit & 1 == 1 {
                envelope.push(limbs(power)?, base_limbs)?;
                power = power.checked_add(1)?;
            }
        }
        Some(envelope)
    }

    fn push(&mut self, n: u64, m: u64) -> Option<()> {
        let a = n.checked_add(m)?.checked_add(1)?;
        let cross = n.checked_mul(m)?;
        let bytes = a
            .checked_mul(LIMB_BYTES)?
            .checked_add(karatsuba_scratch_bytes(n, m)?)?;
        self.updates = self
            .updates
            .checked_add(a.checked_mul(2)?.checked_add(cross)?)?;
        self.capacity_bytes = self.capacity_bytes.checked_add(bytes)?;
        self.steps.push(MultiplyStep {
            capacity: bytes.div_ceil(CAPACITY_BLOCK_BYTES),
            initialization: a.div_ceil(COMPUTE_BLOCK_UPDATES),
            cross_product: cross.div_ceil(COMPUTE_BLOCK_UPDATES),
            finish: a.div_ceil(COMPUTE_BLOCK_UPDATES),
        });
        Some(())
    }

    fn is_bulk(&self) -> bool {
        self.updates > COMPUTE_BLOCK_UPDATES || self.capacity_bytes > CAPACITY_BLOCK_BYTES
    }

    /// The number of events of every step, without walking them.
    pub(crate) fn event_count(&self) -> Option<u64> {
        self.steps.iter().try_fold(0_u64, |total, step| {
            total
                .checked_add(step.capacity)?
                .checked_add(step.initialization)?
                .checked_add(step.cross_product)?
                .checked_add(step.finish)
        })
    }

    /// Whether two powers scheduled together exceed the ordinary limits, by
    /// their summed updates and capacity. A sum that overflows is bulk.
    pub(crate) fn is_bulk_with(&self, other: &Self) -> bool {
        let updates = self.updates.checked_add(other.updates);
        let capacity = self.capacity_bytes.checked_add(other.capacity_bytes);
        match (updates, capacity) {
            (Some(updates), Some(capacity)) => {
                updates > COMPUTE_BLOCK_UPDATES || capacity > CAPACITY_BLOCK_BYTES
            }
            _ => true,
        }
    }

    /// The bulk events in stream order; none when the power is ordinary.
    fn bulk_events(&self) -> impl Iterator<Item = (EventKind, u64)> + '_ {
        let steps: &[MultiplyStep] = if self.is_bulk() { &self.steps } else { &[] };
        Self::step_events(steps)
    }

    /// The events of every step in stream order, whether or not this power is
    /// bulk on its own: a composite schedule decides bulk for its parts.
    pub(crate) fn events(&self) -> impl Iterator<Item = (EventKind, u64)> + '_ {
        Self::step_events(&self.steps)
    }

    fn step_events(steps: &[MultiplyStep]) -> impl Iterator<Item = (EventKind, u64)> + '_ {
        steps.iter().flat_map(|step| {
            let phase = |kind: EventKind, blocks: u64| (0..blocks).map(move |block| (kind, block));
            phase(
                EventKind::BulkCapacity(BulkPhase::MultiplyCapacity),
                step.capacity,
            )
            .chain(phase(
                EventKind::BulkCompute(BulkPhase::MultiplyInitialization),
                step.initialization,
            ))
            .chain(phase(
                EventKind::BulkCompute(BulkPhase::MultiplyCrossProduct),
                step.cross_product,
            ))
            .chain(phase(
                EventKind::BulkCompute(BulkPhase::MultiplyFinish),
                step.finish,
            ))
        })
    }
}

/// Upper bound on the scratch bytes one `mul_reserved` of `n x m` limbs
/// requests: none below the Karatsuba threshold, otherwise eight limbs per
/// limb of the longer factor plus a fixed allowance for the recursion depth.
fn karatsuba_scratch_bytes(n: u64, m: u64) -> Option<u64> {
    if n.min(m) < KARATSUBA_LIMBS {
        return Some(0);
    }
    n.max(m)
        .checked_mul(8)?
        .checked_add(512)?
        .checked_mul(LIMB_BYTES)
}

/// The result when no multiply is needed.
pub(crate) fn trivial_power(base: &Integer, exponent: &Integer) -> Option<Integer> {
    if exponent.is_zero() {
        return Some(Integer::one());
    }
    if base.is_zero() {
        return Some(Integer::zero());
    }
    if base.magnitude_bits() == 1 {
        return Some(if base.is_negative() && !exponent.is_even() {
            Integer::from(-1_i64)
        } else {
            Integer::one()
        });
    }
    None
}

pub(crate) fn exponent_magnitude(exponent: &Integer) -> Option<u64> {
    let magnitude = exponent.magnitude();
    match magnitude.as_slice() {
        [] => Some(0),
        [low] => Some(u64::from(*low)),
        [low, high] => Some(u64::from(*low) | u64::from(*high) << LIMB_BITS),
        _ => None,
    }
}

/// An event the operation builds for its own stream, `None` for the first
/// event after the operation.
type Upcoming = Option<(EventKind, Option<u64>)>;

fn next_pending(
    cursor: &Cursor<'_>,
    upcoming: Upcoming,
    pending_for: &mut impl FnMut(u64) -> EventDescriptor,
) -> Result<EventDescriptor, IntegerPowV2Error> {
    let ordinal = cursor
        .pending()
        .stream_ordinal
        .checked_add(1)
        .ok_or(IntegerPowV2Error::SizeOverflow)?;
    Ok(match upcoming {
        Some((kind, phase_block)) => EventDescriptor {
            kind,
            stream_ordinal: ordinal,
            phase_block,
            locus: cursor.pending().locus.clone(),
        },
        None => pending_for(ordinal),
    })
}

/// The event a grant is recorded at: the schedule's kind and phase block at
/// the cursor's pending ordinal and locus. The pending event's own kind is not
/// compared; only its ordinal must be the grant's.
pub(crate) fn event_at(
    cursor: &Cursor<'_>,
    (kind, phase_block): (EventKind, Option<u64>),
) -> EventDescriptor {
    EventDescriptor {
        kind,
        stream_ordinal: cursor.pending().stream_ordinal,
        phase_block,
        locus: cursor.pending().locus.clone(),
    }
}

fn preflight(
    cursor: &mut Cursor<'_>,
    event: (EventKind, Option<u64>),
    work: u64,
    results: u64,
    sizes: Vec<SizeIncrement>,
    next_pending: EventDescriptor,
) -> Result<PreflightToken, IntegerPowV2Error> {
    match cursor.preflight(GrantRequest {
        event: event_at(cursor, event),
        next_pending,
        work,
        results,
        projection: 0,
        sizes,
    }) {
        PreflightOutcome::Ready(token) => Ok(token),
        PreflightOutcome::Stopped(stop) => Err(IntegerPowV2Error::Preflight(stop)),
    }
}

fn commit(cursor: &mut Cursor<'_>, token: PreflightToken) -> Result<(), IntegerPowV2Error> {
    let result = cursor.commit(token);
    if matches!(result, AdmissionResult::Granted(_)) || cfg!(kani_mutant_publish_denied) {
        Ok(())
    } else {
        Err(IntegerPowV2Error::Admission(result))
    }
}

fn grant(
    cursor: &mut Cursor<'_>,
    event: (EventKind, Option<u64>),
    work: u64,
    results: u64,
    sizes: Vec<SizeIncrement>,
    next_pending: EventDescriptor,
) -> Result<(), IntegerPowV2Error> {
    let token = preflight(cursor, event, work, results, sizes, next_pending)?;
    commit(cursor, token)
}

/// `bits(|base|^|exponent|)`, saturated at `u64::MAX`, for the size gate.
///
/// This planning runs before the first grant, so it is bounded and polls the
/// caller's cancellation: once before it starts and at every funded request
/// it makes (one per limb of the base and per precision step, never an
/// allocation of the power). A cancellation stops with the same
/// [`PreflightStop::Cancelled`] a first grant would report, with nothing
/// consumed.
pub(crate) fn planned_result_bits(
    base: &Integer,
    exponent: &Integer,
    cursor: &mut Cursor<'_>,
    reservation: &mut dyn Reservation,
) -> Result<u64, IntegerPowV2Error> {
    /// Why the planning stopped: the cursor's cancellation or the caller's
    /// reservation.
    enum Stop {
        Cancelled(CancellationStatus),
        Denied,
    }
    fn cancelled(cursor: &mut Cursor<'_>) -> Option<CancellationStatus> {
        cursor
            .observe_cancellation()
            .map(|record| CancellationStatus {
                policy: record.policy,
                cause: record.cause,
                paid: record.paid,
            })
    }
    if let Some(status) = cancelled(cursor) {
        return Err(IntegerPowV2Error::Preflight(PreflightStop::Cancelled(
            status,
        )));
    }
    let mut poll = |request| {
        if let Some(status) = cancelled(cursor) {
            return Err(Stop::Cancelled(status));
        }
        forward_funding_request(reservation, request).map_err(|ReservationDenied| Stop::Denied)
    };
    let mut funding = Funding::new(&mut poll);
    match Integer::power_product_bits_funded(&Integer::one(), base, exponent, &mut funding) {
        Ok(bits) => Ok(bits.to_u64().unwrap_or(u64::MAX)),
        Err(IdentityCopyError::Policy(Stop::Cancelled(status))) => Err(
            IntegerPowV2Error::Preflight(PreflightStop::Cancelled(status)),
        ),
        Err(IdentityCopyError::Policy(Stop::Denied)) => {
            Err(IntegerPowV2Error::Kernel(IntegerReserveError::Denied))
        }
        Err(IdentityCopyError::Allocation { .. } | IdentityCopyError::Capacity { .. }) => {
            Err(IntegerPowV2Error::SizeOverflow)
        }
    }
}

/// The retaining power: the unretained core, then one `ResultRetention`.
fn evaluate_with_kernel<F: FnMut(u64) -> EventDescriptor>(
    base: &Integer,
    exponent: &Integer,
    bound: Option<&IntegerInterval>,
    cursor: &mut Cursor<'_>,
    pending_for: &mut F,
    before_kernel: impl FnOnce(),
    kernel: impl FnOnce(&mut PhysicalReservation<'_, '_>, u64) -> Result<Integer, IntegerReserveError>,
) -> Result<Integer, IntegerPowV2Error> {
    let locus = cursor.pending().locus.clone();
    let mut retention_pending = |stream_ordinal| EventDescriptor {
        kind: EventKind::ResultRetention,
        stream_ordinal,
        phase_block: None,
        locus: locus.clone(),
    };
    let result = evaluate_unretained_with_kernel(
        base,
        exponent,
        bound,
        cursor,
        &mut retention_pending,
        &mut Unlimited,
        before_kernel,
        kernel,
    )?;
    retain_result(cursor, pending_for, result)
}

/// The power up to its last grant; `pending_for` names the event after it.
fn evaluate_unretained_with_kernel<F: FnMut(u64) -> EventDescriptor>(
    base: &Integer,
    exponent: &Integer,
    bound: Option<&IntegerInterval>,
    cursor: &mut Cursor<'_>,
    pending_for: &mut F,
    reservation: &mut dyn Reservation,
    before_kernel: impl FnOnce(),
    kernel: impl FnOnce(&mut PhysicalReservation<'_, '_>, u64) -> Result<Integer, IntegerReserveError>,
) -> Result<Integer, IntegerPowV2Error> {
    let result_bits = planned_result_bits(base, exponent, cursor, reservation)?;
    let trivial = trivial_power(base, exponent);
    let exponent_value = exponent_magnitude(exponent);
    let envelope = match &trivial {
        Some(_) => Some(Envelope::default()),
        None => exponent_value.and_then(|value| Envelope::of(base.magnitude_bits(), value)),
    };
    // Past the kernel only the domain S is the operation's own event; the
    // event after the last grant is the caller's.
    let after_kernel: Upcoming = bound.map(|_| (EventKind::Span, None));
    let bulk_start = |envelope: &Envelope| {
        envelope
            .bulk_events()
            .next()
            .map(|(kind, block)| (kind, Some(block)))
            .or(after_kernel)
    };
    // An overflowed envelope has no schedule: the first S is its only grant and
    // ends at the caller's slot for the ordinal after it.
    let first_upcoming = envelope.as_ref().and_then(bulk_start);
    let first_next = next_pending(cursor, first_upcoming, pending_for)?;
    grant(
        cursor,
        (EventKind::Span, None),
        0,
        0,
        alloc::vec![
            SizeIncrement {
                kind: LimitKind::IntegerBits,
                amount: result_bits,
            },
            SizeIncrement {
                kind: LimitKind::ValueOccurrences,
                amount: 2,
            },
        ],
        first_next,
    )?;
    let envelope = envelope.ok_or(IntegerPowV2Error::SizeOverflow)?;

    let mut events = envelope.bulk_events().peekable();
    while let Some((kind, block)) = events.next() {
        let upcoming = events
            .peek()
            .map(|(kind, block)| (*kind, Some(*block)))
            .or(after_kernel);
        let following = next_pending(cursor, upcoming, pending_for)?;
        grant(cursor, (kind, Some(block)), 1, 0, Vec::new(), following)?;
    }

    let result = match trivial {
        Some(result) => result,
        None => {
            before_kernel();
            if cursor.observe_cancellation().is_some() {
                return Err(IntegerPowV2Error::CancellationObserved);
            }
            let exponent_value = exponent_value.ok_or(IntegerPowV2Error::SizeOverflow)?;
            let mut reservation = PhysicalReservation::new(cursor, reservation);
            match kernel(&mut reservation, exponent_value) {
                Ok(result) => result,
                Err(IntegerReserveError::Denied) if reservation.cancelled => {
                    return Err(IntegerPowV2Error::CancellationObserved);
                }
                Err(error) => return Err(IntegerPowV2Error::Kernel(error)),
            }
        }
    };

    if let Some(interval) = bound {
        let following = next_pending(cursor, None, pending_for)?;
        let token = preflight(
            cursor,
            (EventKind::Span, None),
            0,
            0,
            alloc::vec![SizeIncrement {
                kind: LimitKind::ValueOccurrences,
                amount: 3,
            }],
            following,
        )?;
        if !interval.contains(&result) {
            return Err(IntegerPowV2Error::DomainRefused);
        }
        commit(cursor, token)?;
    }
    Ok(result)
}

/// The final result retention (R): the value is handed back only when that
/// grant committed, so a denied or cancelled retention publishes nothing.
fn retain_result<F: FnMut(u64) -> EventDescriptor>(
    cursor: &mut Cursor<'_>,
    pending_for: &mut F,
    result: Integer,
) -> Result<Integer, IntegerPowV2Error> {
    let following = next_pending(cursor, None, pending_for)?;
    grant(
        cursor,
        (EventKind::ResultRetention, None),
        0,
        1,
        Vec::new(),
        following,
    )?;
    Ok(result)
}

/// Left-to-right binary exponentiation of a nontrivial power through the
/// reserved multiply; `exponent` is at least 2 or the base has two bits.
pub(crate) fn square_and_multiply(
    base: &Integer,
    exponent: u64,
    reservation: &mut PhysicalReservation<'_, '_>,
) -> Result<Integer, IntegerReserveError> {
    if exponent == 1 {
        return base.mul_reserved(&Integer::one(), reservation);
    }
    let Some(top) = exponent.checked_ilog2() else {
        return Ok(Integer::one());
    };
    let mut power = base.clone();
    for bit in (0..top).rev() {
        reservation.mechanical_work(1)?;
        power = power.mul_reserved(&power, reservation)?;
        if exponent >> bit & 1 == 1 {
            power = power.mul_reserved(base, reservation)?;
        }
    }
    Ok(power)
}

/// Polls the caller's cancellation every [`POLL_INTERVAL`] announced
/// primitives and never denies storage: the logical grants already paid for it.
pub(crate) struct PhysicalReservation<'a, 'b> {
    cursor: &'a mut Cursor<'b>,
    /// The caller's reservation, shown every request before it takes effect.
    inner: &'a mut dyn Reservation,
    since_poll: u64,
    cancelled: bool,
    /// Bytes the kernel asked for, to compare with the granted capacity.
    #[cfg(test)]
    reserved_bytes: u64,
}

impl<'a, 'b> PhysicalReservation<'a, 'b> {
    pub(crate) fn new(cursor: &'a mut Cursor<'b>, inner: &'a mut dyn Reservation) -> Self {
        Self {
            cursor,
            inner,
            since_poll: 0,
            cancelled: false,
            #[cfg(test)]
            reserved_bytes: 0,
        }
    }

    /// Whether a denial came from the cursor's cancellation, not the caller's
    /// reservation.
    pub(crate) fn cancelled(&self) -> bool {
        self.cancelled
    }
}

impl Reservation for PhysicalReservation<'_, '_> {
    fn reserve(&mut self, bytes: usize) -> Result<(), ReservationDenied> {
        #[cfg(test)]
        {
            self.reserved_bytes = self
                .reserved_bytes
                .saturating_add(u64::try_from(bytes).unwrap_or(u64::MAX));
        }
        self.inner.reserve(bytes)
    }

    fn initialize_integer(
        &mut self,
        previous_limbs32: usize,
        initialized_limbs32: usize,
    ) -> Result<(), ReservationDenied> {
        self.inner
            .initialize_integer(previous_limbs32, initialized_limbs32)
    }

    fn initialize_payload(
        &mut self,
        retention: crate::ValueRetention,
        initialized_bytes: usize,
    ) -> Result<(), ReservationDenied> {
        self.inner.initialize_payload(retention, initialized_bytes)
    }

    fn mechanical_work(&mut self, units: u64) -> Result<(), ReservationDenied> {
        self.inner.mechanical_work(units)?;
        let mut remaining = units;
        while remaining > 0 {
            let consumed = remaining.min(POLL_INTERVAL - self.since_poll);
            self.since_poll += consumed;
            remaining -= consumed;
            if self.since_poll == POLL_INTERVAL {
                self.since_poll = 0;
                if self.cursor.observe_cancellation().is_some() {
                    self.cancelled = true;
                    return Err(ReservationDenied);
                }
            }
        }
        Ok(())
    }
}

// Proofs of the result-retention wrapper (`docs/accounting-kani-gate.md`).
#[cfg(kani)]
#[path = "integer_pow_proofs.rs"]
mod proofs;

#[cfg(test)]
mod tests {
    use core::cell::Cell;

    use ix_trace_rs::trace;

    use super::*;
    use crate::accounting::ScalarLimits;
    use crate::accounting_v2::{Counter, EventLocus, PreflightStop, SelectedAccount};
    use crate::cancel::{Cancel, CancelCause};
    use crate::location::{Location, Origin, Role};
    use crate::node::NodeKey;

    /// `2^32 - 1`: one full limb, so `limbs(k) = k` in the envelope.
    const FULL_LIMB: i64 = 4_294_967_295;

    fn limits(work: u64) -> ScalarLimits {
        ScalarLimits {
            integer_bits: u64::MAX,
            decimal_digits: u64::MAX,
            scale_expansion: u64::MAX,
            text_input_bytes: u64::MAX,
            text_scalars: u64::MAX,
            normalized_scalars: u64::MAX,
            unit_edges: u64::MAX,
            value_occurrences: u64::MAX,
            work_units: work,
            result_units: u64::MAX,
            projection_bytes: u64::MAX,
        }
    }

    fn location() -> Location {
        Location::new(
            NodeKey::fixture(1),
            Origin::new(Role::from("expression"), 0),
        )
    }

    fn account(limits: ScalarLimits) -> SelectedAccount {
        SelectedAccount::new(
            limits,
            EventDescriptor {
                kind: EventKind::Span,
                stream_ordinal: 0,
                phase_block: None,
                locus: EventLocus::Checked(location()),
            },
        )
        .expect("a span event has no phase block")
    }

    fn span(ordinal: u64) -> EventDescriptor {
        EventDescriptor {
            kind: EventKind::Span,
            stream_ordinal: ordinal,
            phase_block: None,
            locus: EventLocus::Checked(location()),
        }
    }

    fn retention(ordinal: u64) -> EventDescriptor {
        EventDescriptor {
            kind: EventKind::ResultRetention,
            ..span(ordinal)
        }
    }

    fn integer(value: i64) -> Integer {
        Integer::from(value)
    }

    fn work(cursor: &Cursor<'_>) -> u64 {
        cursor.snapshot().consumed(LimitKind::WorkUnits).unwrap()
    }

    /// Blocks per phase (capacity, initialization, cross-product, finish) of
    /// each multiply step of `(2^32-1)^45`, worked by hand from the
    /// left-to-right chain k = 1, 2, 4, 5, 10, 11, 22, 44, 45 with
    /// `limbs(k) = k`: operands (1,1) (2,2) (4,1) (5,5) (10,1) (11,11)
    /// (22,22) (44,1). Only (22,22) has A = 45 and X = 484 > 256.
    const POWER_45_STEPS: [[u64; 4]; 8] = [
        [1, 1, 1, 1],
        [1, 1, 1, 1],
        [1, 1, 1, 1],
        [1, 1, 1, 1],
        [1, 1, 1, 1],
        [1, 1, 1, 1],
        [1, 1, 2, 1],
        [1, 1, 1, 1],
    ];
    /// 7 steps of four blocks and one of five.
    const POWER_45_WORK: u64 = 33;
    /// `bits((2^32-1)^45)`: `45 * 32`, since `(1 - 2^-32)^45` stays above one half.
    const POWER_45_BITS: u64 = 1_440;

    fn power_45_events() -> Vec<(EventKind, u64)> {
        events_of(&POWER_45_STEPS)
    }

    fn events_of(steps: &[[u64; 4]]) -> Vec<(EventKind, u64)> {
        let phases = [
            EventKind::BulkCapacity(BulkPhase::MultiplyCapacity),
            EventKind::BulkCompute(BulkPhase::MultiplyInitialization),
            EventKind::BulkCompute(BulkPhase::MultiplyCrossProduct),
            EventKind::BulkCompute(BulkPhase::MultiplyFinish),
        ];
        let mut events = Vec::new();
        for step in steps {
            for (kind, blocks) in phases.into_iter().zip(*step) {
                events.extend((0..blocks).map(|block| (kind, block)));
            }
        }
        events
    }

    fn pow(
        base: &Integer,
        exponent: &Integer,
        bound: Option<&IntegerInterval>,
        limits: ScalarLimits,
    ) -> (Result<Integer, IntegerPowV2Error>, SelectedAccount) {
        let mut account = account(limits);
        let result = evaluate_integer_pow_v2(base, exponent, bound, &mut account.cursor(), span);
        (result, account)
    }

    #[test]
    #[trace("FR-418-AC-2")]
    fn small_pow_is_ordinary_and_pays_no_work() {
        let (result, mut account) = pow(&integer(3), &integer(5), None, limits(0));
        let cursor = account.cursor();
        assert_eq!(result.unwrap(), integer(243));
        assert_eq!(work(&cursor), 0);
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(1));
        assert_eq!(cursor.snapshot().consumed(LimitKind::IntegerBits), Some(8));
        assert_eq!(
            cursor.snapshot().consumed(LimitKind::ValueOccurrences),
            Some(2)
        );
        assert_eq!(cursor.pending(), &span(2));
    }

    #[test]
    #[trace("FR-418-AC-2")]
    fn trivial_exponents_and_bases_cost_like_ordinary_operations() {
        let huge = Integer::from(10_i128.pow(30) + 1);
        let huge_even = Integer::from(10_i128.pow(30));
        let cases = [
            (integer(7), integer(0), integer(1)),
            (integer(0), integer(0), integer(1)),
            (integer(-7), integer(0), integer(1)),
            (integer(0), integer(5), integer(0)),
            (integer(0), huge.clone(), integer(0)),
            (integer(1), huge.clone(), integer(1)),
            (integer(-1), huge, integer(-1)),
            (integer(-1), huge_even, integer(1)),
            (integer(-1), integer(-3), integer(-1)),
            (integer(-1), integer(4), integer(1)),
        ];
        for (base, exponent, expected) in cases {
            let (result, mut account) = pow(&base, &exponent, None, limits(0));
            let cursor = account.cursor();
            assert_eq!(result.unwrap(), expected);
            assert_eq!(work(&cursor), 0);
            assert_eq!(cursor.snapshot().consumed(LimitKind::IntegerBits), Some(1));
            assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(1));
            assert_eq!(cursor.pending(), &span(2));
        }
    }

    #[test]
    #[trace("FR-418-AC-2")]
    fn negative_base_takes_the_sign_of_the_exponent_parity() {
        for (base, exponent, expected) in [
            (-3, 5, -243),
            (-3, 4, 81),
            (-3, -5, -243),
            (-2, 1, -2),
            (5, 1, 5),
        ] {
            let (result, _) = pow(&integer(base), &integer(exponent), None, limits(0));
            assert_eq!(result.unwrap(), integer(expected));
        }
    }

    #[test]
    #[trace("FR-418-AC-2")]
    fn values_equal_the_unmetered_reference() {
        let wide = Integer::from(-(10_i128.pow(30)) - 7);
        let cases = [
            (integer(FULL_LIMB), integer(45)),
            (integer(FULL_LIMB), integer(-45)),
            (integer(-FULL_LIMB), integer(46)),
            (integer(-FULL_LIMB), integer(47)),
            (wide, integer(37)),
            (integer(2), integer(1000)),
            (integer(-3), integer(200)),
            (integer(10), integer(64)),
            (integer(i64::MIN), integer(3)),
            (integer(7), integer(1)),
        ];
        for (base, exponent) in cases {
            let (result, _) = pow(&base, &exponent, None, limits(u64::MAX));
            assert_eq!(result.unwrap(), base.pow(&exponent));
        }
    }

    #[test]
    #[trace("FR-418-AC-2")]
    fn last_ordinary_and_first_bulk_powers_pay_zero_and_hand_counted_work() {
        // e = 18: operands (1,1) (2,2) (4,4) (8,1) (9,9) total 202 updates,
        // 184 bytes: ordinary. e = 19 adds (18,1): 202 + 58 = 260 updates:
        // bulk, six steps of one block per phase = 24 W.
        let base = integer(FULL_LIMB);
        let (last_ordinary, mut account) = pow(&base, &integer(18), None, limits(0));
        assert_eq!(last_ordinary.unwrap(), base.pow(&integer(18)));
        assert_eq!(work(&account.cursor()), 0);
        assert_eq!(account.cursor().pending(), &span(2));

        let (first_bulk, mut account) = pow(&base, &integer(19), None, limits(24));
        assert_eq!(first_bulk.unwrap(), base.pow(&integer(19)));
        assert_eq!(work(&account.cursor()), 24);
        assert_eq!(account.cursor().pending(), &span(26));

        let (short, mut account) = pow(&base, &integer(19), None, limits(23));
        assert!(matches!(
            short,
            Err(IntegerPowV2Error::Admission(AdmissionResult::Denied(_)))
        ));
        assert_eq!(work(&account.cursor()), 23);
    }

    #[test]
    #[trace("FR-418-AC-2")]
    fn exponent_one_reserves_the_owned_copy() {
        use num_traits::One;

        // A 512-limb value copied through multiplication by one needs 2,056
        // capacity bytes and 1,540 updates, so the copy is admitted as bulk.
        let base = Integer::from_big((num_bigint::BigInt::one() << (32 * 512)) - 1_u32);
        let (result, mut account) = pow(&base, &integer(1), None, limits(13));
        assert_eq!(result.unwrap(), base);
        assert_eq!(work(&account.cursor()), 13);
        assert_eq!(account.cursor().pending(), &span(15));

        let (short, mut account) = pow(&base, &integer(1), None, limits(12));
        let Err(IntegerPowV2Error::Admission(AdmissionResult::Denied(denial))) = short else {
            panic!("one short of the final multiply grant must deny");
        };
        assert_eq!(
            denial.event.kind,
            EventKind::BulkCompute(BulkPhase::MultiplyFinish)
        );
        assert_eq!(denial.event.phase_block, Some(2));
        assert_eq!(denial.event.stream_ordinal, 13);
        assert_eq!(work(&account.cursor()), 12);
    }

    #[test]
    #[trace("FR-418-AC-2")]
    fn bulk_power_is_exact_and_one_short_at_every_phase() {
        let base = integer(FULL_LIMB);
        let exponent = integer(45);
        let events = power_45_events();
        assert_eq!(events.len() as u64, POWER_45_WORK);

        let mut calls = Vec::new();
        let mut exact = account(limits(POWER_45_WORK));
        let result = evaluate_integer_pow_v2(&base, &exponent, None, &mut exact.cursor(), |n| {
            calls.push(n);
            span(n)
        })
        .unwrap();
        assert_eq!(result, base.pow(&exponent));
        assert_eq!(result.magnitude_bits(), POWER_45_BITS);
        assert_eq!(work(&exact.cursor()), POWER_45_WORK);
        assert_eq!(
            exact.cursor().snapshot().consumed(LimitKind::IntegerBits),
            Some(POWER_45_BITS)
        );
        assert_eq!(calls, [POWER_45_WORK + 2]);
        assert_eq!(
            exact.cursor().snapshot().consumed(LimitKind::ResultUnits),
            Some(1)
        );

        // A limit of w denies the (w+1)-th W grant: stream ordinal w + 1, with
        // exactly w paid and the denied slot still pending.
        for (paid, (kind, block)) in events.iter().enumerate() {
            let paid = paid as u64;
            let (failure, mut account) = pow(&base, &exponent, None, limits(paid));
            let Err(IntegerPowV2Error::Admission(AdmissionResult::Denied(denial))) = failure else {
                panic!("limit {paid} must deny the grant");
            };
            assert_eq!(denial.event.kind, *kind, "limit {paid}");
            assert_eq!(denial.event.phase_block, Some(*block), "limit {paid}");
            assert_eq!(denial.event.stream_ordinal, paid + 1, "limit {paid}");
            assert_eq!(denial.denied.counter, Counter::Work);
            assert_eq!(denial.denied.limit, paid);
            assert_eq!(denial.denied.consumed, paid);
            assert_eq!(denial.denied.next, 1);
            let cursor = account.cursor();
            assert_eq!(work(&cursor), paid);
            assert_eq!(cursor.pending().stream_ordinal, paid + 1);
            assert_eq!(
                cursor.snapshot().consumed(LimitKind::IntegerBits),
                Some(POWER_45_BITS)
            );
        }
    }

    #[test]
    #[trace("FR-418-AC-2")]
    fn a_denied_result_retention_leaves_every_earlier_grant_paid() {
        let mut none = limits(POWER_45_WORK);
        none.result_units = 0;
        let mut called = false;
        let mut account = account(none);
        let failure = evaluate_integer_pow_v2(
            &integer(FULL_LIMB),
            &integer(45),
            None,
            &mut account.cursor(),
            |ordinal| {
                called = true;
                span(ordinal)
            },
        );
        let Err(IntegerPowV2Error::Admission(AdmissionResult::Denied(denial))) = failure else {
            panic!("R = 0 must deny the result retention");
        };
        assert_eq!(denial.event.kind, EventKind::ResultRetention);
        assert_eq!(denial.event.stream_ordinal, POWER_45_WORK + 1);
        assert_eq!(denial.denied.counter, Counter::Results);
        assert_eq!(denial.denied.limit, 0);
        assert_eq!(denial.denied.next, 1);
        let cursor = account.cursor();
        assert_eq!(work(&cursor), POWER_45_WORK);
        assert_eq!(
            cursor.snapshot().consumed(LimitKind::IntegerBits),
            Some(POWER_45_BITS)
        );
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
        assert_eq!(cursor.pending(), &retention(POWER_45_WORK + 1));
        assert!(called, "the descriptor after R is fixed in the request");
    }

    #[test]
    #[trace("FR-418-AC-2")]
    fn oversized_result_is_denied_by_size_before_any_work() {
        let base = integer(FULL_LIMB);
        let exponent = integer(45);
        let kernel_ran = Cell::new(false);
        let mut short = limits(u64::MAX);
        short.integer_bits = POWER_45_BITS - 1;
        let mut denied = account(short);
        let failure = evaluate_with_kernel(
            &base,
            &exponent,
            None,
            &mut denied.cursor(),
            &mut span,
            || kernel_ran.set(true),
            |_, _| {
                kernel_ran.set(true);
                Ok(Integer::zero())
            },
        );
        let Err(IntegerPowV2Error::Preflight(PreflightStop::Denied(denial))) = failure else {
            panic!("an oversized result must be denied by the S check");
        };
        assert_eq!(denial.event.kind, EventKind::Span);
        assert_eq!(denial.event.stream_ordinal, 0);
        assert_eq!(denial.denied.counter, Counter::Size(LimitKind::IntegerBits));
        assert_eq!(denial.denied.next, POWER_45_BITS);
        assert!(!kernel_ran.get());
        let cursor = denied.cursor();
        assert_eq!(work(&cursor), 0);
        assert_eq!(cursor.snapshot().consumed(LimitKind::IntegerBits), Some(0));
        assert_eq!(cursor.pending().stream_ordinal, 0);

        let mut exact = limits(POWER_45_WORK);
        exact.integer_bits = POWER_45_BITS;
        let (result, _) = pow(&base, &exponent, None, exact);
        assert_eq!(result.unwrap(), base.pow(&exponent));
    }

    #[test]
    #[trace("FR-418-AC-2")]
    fn a_result_beyond_any_host_size_is_denied_without_work() {
        let mut bounded = limits(u64::MAX);
        bounded.integer_bits = 1 << 30;
        let exponent = Integer::from(10_i128.pow(30));
        let (result, mut account) = pow(&integer(3), &exponent, None, bounded);
        assert!(matches!(
            result,
            Err(IntegerPowV2Error::Preflight(PreflightStop::Denied(_)))
        ));
        assert_eq!(work(&account.cursor()), 0);

        let mut unbounded = limits(u64::MAX);
        unbounded.integer_bits = u64::MAX;
        let (result, mut account) = pow(&integer(3), &exponent, None, unbounded);
        assert_eq!(result, Err(IntegerPowV2Error::SizeOverflow));
        assert_eq!(work(&account.cursor()), 0);

        // The only grant is the size gate; the unretained operation leaves the
        // cursor at the caller's slot for the ordinal after it.
        let mut account = self::account(unbounded);
        let mut asked = Vec::new();
        let result = evaluate_integer_pow_unretained_v2(
            &integer(3),
            &exponent,
            None,
            &mut account.cursor(),
            |n| {
                asked.push(n);
                span(n)
            },
        );
        assert_eq!(result, Err(IntegerPowV2Error::SizeOverflow));
        assert_eq!(asked, [1]);
        assert_eq!(account.cursor().pending(), &span(1));
    }

    #[test]
    #[trace("FR-418-AC-2")]
    fn cancellation_reports_the_pending_slot_at_every_stage() {
        let base = integer(FULL_LIMB);
        let exponent = integer(45);

        // Before the first event.
        let cancel = Cancel::new();
        cancel.cancel(CancelCause::Requested);
        let mut early = account(limits(POWER_45_WORK)).with_cancel(cancel);
        let failure = evaluate_integer_pow_v2(&base, &exponent, None, &mut early.cursor(), span);
        assert!(matches!(
            failure,
            Err(IntegerPowV2Error::Preflight(PreflightStop::Cancelled(_)))
        ));
        assert_eq!(work(&early.cursor()), 0);
        assert_eq!(early.cursor().pending().stream_ordinal, 0);

        // After the whole envelope is paid, before the kernel.
        let cancel = Cancel::new();
        let mut gate = account(limits(POWER_45_WORK)).with_cancel(cancel.clone());
        let failure = evaluate_with_kernel(
            &base,
            &exponent,
            None,
            &mut gate.cursor(),
            &mut span,
            || cancel.cancel(CancelCause::Deadline),
            |_, _| panic!("a cancelled operation must not start its kernel"),
        );
        assert_eq!(failure, Err(IntegerPowV2Error::CancellationObserved));
        assert_eq!(work(&gate.cursor()), POWER_45_WORK);
        assert_eq!(gate.cursor().pending(), &retention(POWER_45_WORK + 1));

        // Inside the kernel, observed at a bounded poll.
        let cancel = Cancel::new();
        let mut inside = account(limits(POWER_45_WORK)).with_cancel(cancel.clone());
        let failure = evaluate_with_kernel(
            &base,
            &exponent,
            None,
            &mut inside.cursor(),
            &mut span,
            || {},
            |reservation, exponent| {
                cancel.cancel(CancelCause::Requested);
                square_and_multiply(&base, exponent, reservation)
            },
        );
        assert_eq!(failure, Err(IntegerPowV2Error::CancellationObserved));
        assert_eq!(work(&inside.cursor()), POWER_45_WORK);
        assert_eq!(inside.cursor().pending(), &retention(POWER_45_WORK + 1));
    }

    #[test]
    #[trace("FR-418-AC-2")]
    fn allocation_failure_is_typed_and_keeps_the_paid_grants() {
        let mut account = account(limits(POWER_45_WORK));
        let failure = evaluate_with_kernel(
            &integer(FULL_LIMB),
            &integer(45),
            None,
            &mut account.cursor(),
            &mut span,
            || {},
            |_, _| Err(IntegerReserveError::Allocation { requested: 180 }),
        );
        assert_eq!(
            failure,
            Err(IntegerPowV2Error::Kernel(IntegerReserveError::Allocation {
                requested: 180
            }))
        );
        assert_eq!(work(&account.cursor()), POWER_45_WORK);
        assert_eq!(account.cursor().pending(), &retention(POWER_45_WORK + 1));
    }

    #[test]
    #[trace("FR-418-AC-2")]
    fn bound_is_checked_by_size_before_the_result_is_retained() {
        let bound = IntegerInterval::new(integer(0), integer(1_000)).unwrap();
        let (inside, mut account) = pow(&integer(3), &integer(5), Some(&bound), limits(0));
        assert_eq!(inside.unwrap(), integer(243));
        let cursor = account.cursor();
        assert_eq!(
            cursor.snapshot().consumed(LimitKind::ValueOccurrences),
            Some(3)
        );
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(1));
        assert_eq!(cursor.pending(), &span(3));

        let (outside, mut account) = pow(&integer(3), &integer(7), Some(&bound), limits(0));
        assert_eq!(outside, Err(IntegerPowV2Error::DomainRefused));
        let cursor = account.cursor();
        assert_eq!(
            cursor.snapshot().consumed(LimitKind::ValueOccurrences),
            Some(2)
        );
        assert_eq!(cursor.pending().stream_ordinal, 1);

        let mut tight = limits(0);
        tight.value_occurrences = 2;
        let (denied, mut account) = pow(&integer(3), &integer(5), Some(&bound), tight);
        let Err(IntegerPowV2Error::Preflight(PreflightStop::Denied(denial))) = denied else {
            panic!("the domain S check must be denied by the occurrence limit");
        };
        assert_eq!(denial.event.kind, EventKind::Span);
        assert_eq!(denial.event.stream_ordinal, 1);
        assert_eq!(account.cursor().pending().stream_ordinal, 1);
    }

    #[test]
    #[trace("FR-418-AC-2")]
    fn bulk_power_with_a_bound_pays_the_domain_check_after_the_kernel() {
        let bound = IntegerInterval::new(integer(0), Integer::from(10_i128.pow(30))).unwrap();
        let (outside, mut account) = pow(
            &integer(FULL_LIMB),
            &integer(45),
            Some(&bound),
            limits(POWER_45_WORK),
        );
        assert_eq!(outside, Err(IntegerPowV2Error::DomainRefused));
        let cursor = account.cursor();
        assert_eq!(work(&cursor), POWER_45_WORK);
        assert_eq!(cursor.pending().kind, EventKind::Span);
        assert_eq!(cursor.pending().stream_ordinal, POWER_45_WORK + 1);
    }

    #[test]
    #[trace("FR-418-AC-2")]
    fn the_pending_event_kind_is_not_compared_and_only_the_ordinal_is() {
        let base = integer(FULL_LIMB);
        for first in [span(0), retention(0)] {
            let mut account = SelectedAccount::new(limits(24), first).unwrap();
            let result =
                evaluate_integer_pow_v2(&base, &integer(19), None, &mut account.cursor(), span);
            assert_eq!(result.unwrap(), base.pow(&integer(19)));
            assert_eq!(work(&account.cursor()), 24);
        }

        let mut account = account(limits(0));
        let failure = evaluate_integer_pow_v2(
            &integer(2),
            &integer(3),
            None,
            &mut account.cursor(),
            |_| span(9),
        );
        assert!(matches!(
            failure,
            Err(IntegerPowV2Error::Preflight(PreflightStop::Invalid(_)))
        ));
        // The size gate was paid; the retention's wrong next ordinal stopped it.
        assert_eq!(account.cursor().pending().stream_ordinal, 1);
    }

    /// Blocks per phase of each step of `(2^32-1)^128`, worked by hand from
    /// seven squarings (k, k) for k = 1, 2, 4, 8, 16, 32, 64 with
    /// `limbs(k) = k`. A = 2k + 1, so C = 4A is 12, 20, 36, 68, 132, 260 bytes
    /// (one block each); (16,16) has X = 256 (one cross block), (32,32) has
    /// X = 1024 (four). (64,64) has A = 129 and X = 4096 (16 blocks), and its
    /// shorter factor reaches 64 limbs, so the Karatsuba bound adds
    /// 4 * (8*64 + 512) = 4096 bytes: C = 516 + 4096 = 4612, ten blocks.
    const POWER_128_STEPS: [[u64; 4]; 7] = [
        [1, 1, 1, 1],
        [1, 1, 1, 1],
        [1, 1, 1, 1],
        [1, 1, 1, 1],
        [1, 1, 1, 1],
        [1, 1, 4, 1],
        [10, 1, 16, 1],
    ];
    /// 5 steps of four blocks, one of seven and one of twenty-eight.
    const POWER_128_WORK: u64 = 55;

    #[test]
    #[trace("FR-418-AC-2")]
    fn karatsuba_scratch_is_part_of_the_granted_capacity() {
        let base = integer(FULL_LIMB);
        let exponent = integer(128);
        let events = events_of(&POWER_128_STEPS);
        assert_eq!(events.len() as u64, POWER_128_WORK);

        let reserved = Cell::new(0_u64);
        let mut exact = account(limits(POWER_128_WORK));
        let result = evaluate_with_kernel(
            &base,
            &exponent,
            None,
            &mut exact.cursor(),
            &mut span,
            || {},
            |reservation, exponent| {
                let power = square_and_multiply(&base, exponent, reservation);
                reserved.set(reservation.reserved_bytes);
                power
            },
        )
        .unwrap();
        assert_eq!(result, base.pow(&exponent));
        assert_eq!(work(&exact.cursor()), POWER_128_WORK);
        assert_eq!(exact.cursor().pending(), &span(POWER_128_WORK + 2));

        // The product blocks of the seven squarings are at most
        // 8 * (1+2+4+8+16+32+64) = 1,016 bytes, and the product-only
        // envelope 12+20+36+68+132+260+516 = 1,044 bytes; the kernel asked
        // for more because the 64-limb squaring also requests scratch. The
        // granted capacity is sixteen 512-byte blocks.
        let granted = 16 * CAPACITY_BLOCK_BYTES;
        assert!(reserved.get() > 1_044, "the scratch request is real");
        assert!(reserved.get() <= granted);

        for (paid, (kind, block)) in events.iter().enumerate() {
            let paid = paid as u64;
            let (failure, mut account) = pow(&base, &exponent, None, limits(paid));
            let Err(IntegerPowV2Error::Admission(AdmissionResult::Denied(denial))) = failure else {
                panic!("limit {paid} must deny the grant");
            };
            assert_eq!(denial.event.kind, *kind, "limit {paid}");
            assert_eq!(denial.event.phase_block, Some(*block), "limit {paid}");
            assert_eq!(denial.event.stream_ordinal, paid + 1, "limit {paid}");
            assert_eq!(work(&account.cursor()), paid);
        }
        // The scratch-bearing step's ten capacity blocks are ordinals 28..=37.
        assert_eq!(
            events[27],
            (EventKind::BulkCapacity(BulkPhase::MultiplyCapacity), 0)
        );
        assert_eq!(
            events[36],
            (EventKind::BulkCapacity(BulkPhase::MultiplyCapacity), 9)
        );
        assert_eq!(
            events[37],
            (EventKind::BulkCompute(BulkPhase::MultiplyInitialization), 0)
        );
    }

    #[test]
    #[trace("FR-418-AC-2")]
    fn the_update_threshold_is_inclusive_at_256() {
        use num_traits::One;

        // 2^192 - 1 has six limbs; e = 4 squares (6,6) then (12,12):
        // (2*13 + 36) + (2*25 + 144) = 62 + 194 = 256 updates, 152 bytes.
        let six_limbs = Integer::from_big((num_bigint::BigInt::one() << 192) - 1_u32);
        assert_eq!(six_limbs.magnitude_bits(), 192);
        let (at_threshold, mut account) = pow(&six_limbs, &integer(4), None, limits(0));
        assert_eq!(at_threshold.unwrap(), six_limbs.pow(&integer(4)));
        assert_eq!(work(&account.cursor()), 0);
        assert_eq!(account.cursor().pending(), &span(2));

        // 2^30 - 1 with e = 19 has limbs(k) = ceil(30k/32): operands (1,1)
        // (2,2) (4,4) (8,1) (9,9) (17,1) give 7 + 14 + 34 + 28 + 119 + 55 =
        // 257 updates: bulk, six steps of four blocks.
        let base = integer((1 << 30) - 1);
        let (zero, _) = pow(&base, &integer(19), None, limits(0));
        let Err(IntegerPowV2Error::Admission(AdmissionResult::Denied(denial))) = zero else {
            panic!("257 updates is bulk and needs W");
        };
        assert_eq!(
            denial.event.kind,
            EventKind::BulkCapacity(BulkPhase::MultiplyCapacity)
        );
        let (above, mut account) = pow(&base, &integer(19), None, limits(24));
        assert_eq!(above.unwrap(), base.pow(&integer(19)));
        assert_eq!(work(&account.cursor()), 24);
    }
}
