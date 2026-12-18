// SPDX-License-Identifier: AGPL-3.0-or-later
//! Decimal ordering through the shared accounting cursor.
//!
//! Two retained decimals `(c1, s1)` and `(c2, s2)` are ordered by aligning
//! both to the larger scale and comparing the aligned coefficients. The S
//! gates are the semantic-size amounts of `FR-363`, rolled into the first
//! grant of the operation; the whole size-derived reference envelope of the
//! alignment is granted before the power of ten is formed; the kernel then
//! runs through the reserved multiply and polls cancellation at bounded
//! intervals.

// The shared accounting stop types are large, as in `numeric.rs`.
#![allow(clippy::result_large_err)]

use alloc::vec::Vec;
use core::cmp::Ordering;
use core::convert::Infallible;
use ix_trace_rs::implements;

use crate::accounting::LimitKind;
use crate::accounting_v2::{
    AdmissionResult, BulkPhase, Cursor, EventDescriptor, EventKind, PreflightStop, SizeIncrement,
};
use crate::decimal::Decimal;
use crate::integer::{Integer, IntegerReserveError};
use crate::numeric_order::{
    close_grants, grant_block, open_grants, successor, FundedReservation, Sink,
};
use crate::reservation::{Reservation, ReservationDenied};
use crate::v2_funded::V2Funded;
use crate::value_funding::Funding;
use crate::{ValueFundingError, ValueFundingRequest};

/// Updates in one compute block and bytes in one capacity block.
const COMPUTE_BLOCK_UPDATES: u64 = 256;
const CAPACITY_BLOCK_BYTES: u64 = 512;
/// Limbs hold 32 bits.
const LIMB_BITS: u64 = 32;
const LIMB_BYTES: u64 = 4;
/// The shorter factor length, in limbs, from which the exact multiply splits
/// and asks for scratch.
const KARATSUBA_LIMBS: u64 = 64;
/// `Integer::magnitude_bits` of ten, the base of the alignment power.
const TEN_BITS: u64 = 4;

/// Failure while ordering two decimals through the shared cursor.
#[doc(hidden)]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DecimalOrderV2Error {
    /// Cancellation, a semantic-size denial or a request-shape failure stopped
    /// the operation before a grant committed.
    Preflight(PreflightStop),
    /// A logical grant was denied or cancelled while committing.
    Admission(AdmissionResult),
    /// The cursor was not positioned at the operation's first event.
    CursorMismatch {
        expected: EventKind,
        expected_phase_block: Option<u64>,
        actual: EventKind,
        actual_phase_block: Option<u64>,
    },
    /// Cancellation was observed between grants and the kernel, or inside a
    /// bounded physical chunk of the kernel.
    CancellationObserved,
    /// The reserved exact kernel failed to allocate a block it was admitted.
    Kernel(IntegerReserveError),
    /// The kernel requested more canonical capacity than the envelope grants.
    CapacityBoundExceeded,
    /// The size-derived reference envelope or a counter amount overflowed.
    SizeOverflow,
    /// Native storage or capacity refused a size measurement.
    Physical(ValueFundingError<Infallible>),
}

/// One multiply step of the reference algorithm, in blocks per phase.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct MultiplyStep {
    capacity: u64,
    initialization: u64,
    cross_product: u64,
    finish: u64,
}

/// The size-derived work of aligning and comparing, in algorithm order.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct Envelope {
    steps: Vec<MultiplyStep>,
    comparison_blocks: u64,
    updates: u64,
    capacity_bytes: u64,
}

impl Envelope {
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

    /// The steps of `10^exponent` by left-to-right binary exponentiation, the
    /// reference algorithm of the integer power with a four-bit base.
    fn push_power_of_ten(&mut self, exponent: u64) -> Option<()> {
        let limbs = |power: u64| {
            power
                .checked_mul(TEN_BITS)
                .map(|bits| bits.div_ceil(LIMB_BITS).max(1))
        };
        let base_limbs = limbs(1)?;
        let mut power = 1_u64;
        let top = exponent.checked_ilog2()?;
        for bit in (0..top).rev() {
            let operand = limbs(power)?;
            self.push(operand, operand)?;
            power = power.checked_mul(2)?;
            if exponent >> bit & 1 == 1 {
                self.push(limbs(power)?, base_limbs)?;
                power = power.checked_add(1)?;
            }
        }
        Some(())
    }

    fn is_bulk(&self) -> bool {
        self.updates > COMPUTE_BLOCK_UPDATES || self.capacity_bytes > CAPACITY_BLOCK_BYTES
    }

    fn events(&self) -> impl Iterator<Item = (EventKind, u64)> + '_ {
        let phase = |kind: EventKind, blocks: u64| (0..blocks).map(move |block| (kind, block));
        self.steps
            .iter()
            .flat_map(move |step| {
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
            .chain(phase(
                EventKind::BulkCompute(BulkPhase::IntegerComparison),
                self.comparison_blocks,
            ))
    }
}

/// Upper bound on the scratch bytes one exact multiply of `n x m` limbs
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

fn limbs(bits: u64) -> u64 {
    bits.div_ceil(LIMB_BITS).max(1)
}

fn amount(value: &Integer) -> u64 {
    value.to_u64().unwrap_or(u64::MAX)
}

/// The cursor schedule of ordering one decimal against another.
///
/// With `t = max(s1, s2)` and `kᵢ = t - sᵢ`, at most one `kᵢ` is positive. Its
/// side's coefficient is multiplied by `10^k`, and the aligned coefficients
/// are compared. The semantic sizes are those of `FR-363`: `integer_bits =
/// max(SB(cᵢ, kᵢ))`, `decimal_digits = max(SD(cᵢ, kᵢ))`, `scale_expansion =
/// max(kᵢ)` and `value_occurrences = 2`. They ride on the operation's first
/// grant.
///
/// The reference envelope, in order, is the steps of `10^k` by left-to-right
/// binary exponentiation (those of the integer power with a four-bit base),
/// the multiply of the shifted coefficient by `10^k` and one integer
/// comparison pass of `limbs(integer_bits) + 1` updates. A multiply step of
/// `n x m` limbs has `A = n + m + 1`, `X = n * m` and capacity `4A` bytes plus
/// the Karatsuba scratch bound. The operation is ordinary, with no work grant,
/// when the whole envelope is at most 256 updates and its capacity at most 512
/// bytes. Otherwise one work grant is made per started block, per step and
/// phase in this order: capacity (512 bytes per block), initialization
/// (`ceil(A/256)`), cross products (`ceil(X/256)`), finish (`ceil(A/256)`),
/// then the comparison (`ceil(updates/256)`). Result retention follows in both
/// cases and adds no work; an unretained ordering makes no retention grant.
#[doc(hidden)]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DecimalOrderV2Schedule {
    sizes: Vec<SizeIncrement>,
    /// `None` when a counter of the envelope overflows `u64`, which is bulk by
    /// size.
    envelope: Option<Envelope>,
    shifts: (u64, u64),
    /// The decimal digit counts of the two coefficients, read once when the
    /// sizes were measured.
    digits: (u64, u64),
}

impl DecimalOrderV2Schedule {
    /// The schedule of ordering `left` against `right`. It reads only the
    /// retained sizes; no power of ten is formed.
    #[doc(hidden)]
    #[implements("FR-418-AC-2")]
    pub fn of(left: &Decimal, right: &Decimal) -> Self {
        crate::value_funding::permitting(|funding| Self::measure(left, right, funding))
    }

    /// The schedule, measuring sizes under `funding`: `sbits` then `sdigits`
    /// of the left and right coefficients.
    fn measure<E>(
        left: &Decimal,
        right: &Decimal,
        funding: &mut Funding<'_, E>,
    ) -> Result<Self, ValueFundingError<E>> {
        let (left_repr, right_repr) = (left.representation(), right.representation());
        let (left_coefficient, right_coefficient) =
            (left_repr.coefficient(), right_repr.coefficient());
        let aligned = left_repr.scale().max(right_repr.scale());
        let shifts = (
            u64::from(aligned - left_repr.scale()),
            u64::from(aligned - right_repr.scale()),
        );
        let left_bits = amount(&crate::decimal::sbits_funded(
            left_coefficient,
            shifts.0,
            funding,
        )?);
        let right_bits = amount(&crate::decimal::sbits_funded(
            right_coefficient,
            shifts.1,
            funding,
        )?);
        let left_digits = amount(&crate::decimal::sdigits_funded(
            left_coefficient,
            shifts.0,
            funding,
        )?);
        let right_digits = amount(&crate::decimal::sdigits_funded(
            right_coefficient,
            shifts.1,
            funding,
        )?);
        let (bits, digits) = (left_bits.max(right_bits), left_digits.max(right_digits));
        let sizes = alloc::vec![
            SizeIncrement {
                kind: LimitKind::IntegerBits,
                amount: bits,
            },
            SizeIncrement {
                kind: LimitKind::DecimalDigits,
                amount: digits,
            },
            SizeIncrement {
                kind: LimitKind::ScaleExpansion,
                amount: shifts.0.max(shifts.1),
            },
            SizeIncrement {
                kind: LimitKind::ValueOccurrences,
                amount: 2,
            },
        ];
        // The shifted side's `sbits` is `bits(c) + bits(10^k)`.
        let shifted = match shifts {
            (0, 0) => None,
            (shift, _) if shift > 0 => Some((
                left_coefficient,
                shift,
                left_bits.saturating_sub(left_coefficient.magnitude_bits()),
            )),
            (_, shift) => Some((
                right_coefficient,
                shift,
                right_bits.saturating_sub(right_coefficient.magnitude_bits()),
            )),
        };
        let envelope = (|| {
            let mut envelope = Envelope::default();
            if let Some((coefficient, shift, power_bits)) = shifted {
                envelope.push_power_of_ten(shift)?;
                envelope.push(limbs(coefficient.magnitude_bits()), limbs(power_bits))?;
            }
            let updates = limbs(bits).checked_add(1)?;
            envelope.updates = envelope.updates.checked_add(updates)?;
            envelope.comparison_blocks = updates.div_ceil(COMPUTE_BLOCK_UPDATES);
            Some(envelope)
        })();
        Ok(Self {
            sizes,
            envelope,
            shifts,
            digits: (
                left_digits.saturating_sub(shifts.0),
                right_digits.saturating_sub(shifts.1),
            ),
        })
    }

    fn is_bulk(&self) -> bool {
        self.envelope.as_ref().is_none_or(Envelope::is_bulk)
    }

    fn bulk_events(&self) -> Option<impl Iterator<Item = (EventKind, u64)> + '_> {
        self.envelope
            .as_ref()
            .filter(|envelope| envelope.is_bulk())
            .map(Envelope::events)
    }

    /// The event the cursor must be pending at before the first grant of a
    /// retaining ordering: `ResultRetention` when ordinary.
    #[doc(hidden)]
    pub fn first_event(&self) -> (EventKind, Option<u64>) {
        self.first_event_or(EventKind::ResultRetention)
    }

    /// The event the cursor must be pending at before the first grant of an
    /// ordering that retains no result: [`EventKind::ScalarSize`] when
    /// ordinary.
    #[doc(hidden)]
    pub fn first_event_unretained(&self) -> (EventKind, Option<u64>) {
        self.first_event_or(EventKind::ScalarSize)
    }

    fn first_event_or(&self, ordinary: EventKind) -> (EventKind, Option<u64>) {
        if self.envelope.is_none() {
            return (
                EventKind::BulkCapacity(BulkPhase::MultiplyCapacity),
                Some(0),
            );
        }
        self.bulk_events()
            .and_then(|mut events| events.next())
            .map_or((ordinary, None), |(kind, _)| (kind, Some(0)))
    }

    /// The number of grants, including the final result retention. `None`
    /// when the envelope overflows.
    #[doc(hidden)]
    pub fn grants(&self) -> Option<u64> {
        let bulk = self.grants_unretained()?;
        if self.is_bulk() {
            bulk.checked_add(1)
        } else {
            Some(1)
        }
    }

    /// The number of grants of an ordering that retains no result: one
    /// size-only grant when ordinary, one per bulk block otherwise. `None`
    /// when the envelope overflows.
    #[doc(hidden)]
    pub fn grants_unretained(&self) -> Option<u64> {
        let envelope = self.envelope.as_ref()?;
        if !envelope.is_bulk() {
            return Some(1);
        }
        envelope
            .steps
            .iter()
            .try_fold(envelope.comparison_blocks, |total, step| {
                total
                    .checked_add(step.capacity)?
                    .checked_add(step.initialization)?
                    .checked_add(step.cross_product)?
                    .checked_add(step.finish)
            })
    }

    fn guard_bytes(&self) -> usize {
        self.envelope.as_ref().map_or(usize::MAX, |envelope| {
            usize::try_from(envelope.capacity_bytes).unwrap_or(usize::MAX)
        })
    }
}

/// The schedule of ordering `left` against `right`.
#[doc(hidden)]
pub fn decimal_order_v2_schedule(left: &Decimal, right: &Decimal) -> DecimalOrderV2Schedule {
    DecimalOrderV2Schedule::of(left, right)
}

/// Order `left` against `right` through the caller's one accounting cursor.
///
/// # Event stream
///
/// The cursor is pending at [`DecimalOrderV2Schedule::first_event`]: a
/// `ResultRetention` event when the schedule is ordinary, otherwise the first
/// bulk event of the schedule. The operation consumes, in order:
///
/// 1. The first grant, which also carries the S gates `integer_bits`,
///    `decimal_digits`, `scale_expansion` and `value_occurrences = 2`. A
///    denial here means no work, no allocation and no power of ten.
/// 2. Bulk only: one W per started block of the rest of the envelope.
/// 3. The kernel, which pays nothing and polls cancellation through the
///    reservation every 256 primitives.
/// 4. `ResultRetention` (R): results 1, W 0. A denied R returns the stop with
///    no ordering and leaves every earlier grant paid. An ordinary schedule
///    preflights it, with the S gates, before the kernel runs.
///
/// `pending_for(n)` names the slot of stream ordinal `n` after the retention.
/// Every event inside the operation uses a descriptor the operation builds,
/// with the locus of the pending event it started from.
#[doc(hidden)]
#[implements("FR-418-AC-2", "FR-418-AC-4")]
pub fn compare_decimals_v2(
    left: &Decimal,
    right: &Decimal,
    cursor: &mut Cursor<'_>,
    pending_for: impl FnOnce(u64) -> EventDescriptor,
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<Ordering, DecimalOrderV2Error> {
    compare_decimals_v2_with_funding(left, right, cursor, pending_for, reservation, &mut |_| {
        Ok::<(), Infallible>(())
    })
    .map_err(V2Funded::into_accounting)
}

/// [`compare_decimals_v2`] with the caller's native funding.
///
/// `before` sees the `sbits` and `sdigits` size measurements of both
/// operands, in that order and before the first grant, then every `Work`,
/// `InitializeInteger` and `Reserve` request of the kernel's power of ten,
/// product and comparison, in execution order and before each executes. A
/// refusal returns [`V2Funded::Funding`] with the caller's error unchanged,
/// leaving earlier grants paid and retaining nothing. `reservation` sees the
/// physical requests after `before` accepts them.
#[doc(hidden)]
#[implements("FR-418-AC-2", "FR-418-AC-4")]
pub fn compare_decimals_v2_with_funding<E>(
    left: &Decimal,
    right: &Decimal,
    cursor: &mut Cursor<'_>,
    pending_for: impl FnOnce(u64) -> EventDescriptor,
    reservation: &mut (impl Reservation + ?Sized),
    before: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
) -> Result<Ordering, V2Funded<E, DecimalOrderV2Error>> {
    let mut sink = Sink::new(before);
    let mut pending_for = Some(pending_for);
    let result = order_decimals(
        left,
        right,
        true,
        cursor,
        &mut |ordinal| (pending_for.take().expect("named once"))(ordinal),
        reservation,
        &mut sink,
    );
    sink.finish(result)
}

/// The shared decimal ordering. `retain` selects the retaining or the
/// unretained schedule; see [`DecimalOrderV2Schedule`].
pub(crate) fn order_decimals<F, E>(
    left: &Decimal,
    right: &Decimal,
    retain: bool,
    cursor: &mut Cursor<'_>,
    pending_for: &mut dyn FnMut(u64) -> EventDescriptor,
    reservation: &mut (impl Reservation + ?Sized),
    sink: &mut Sink<'_, F, E>,
) -> Result<Ordering, V2Funded<(), DecimalOrderV2Error>>
where
    F: FnMut(ValueFundingRequest) -> Result<(), E>,
{
    let accounting = V2Funded::Accounting;
    let schedule = sink.measure(DecimalOrderV2Error::Physical, |funding| {
        DecimalOrderV2Schedule::measure(left, right, funding)
    })?;
    let bulk = schedule.is_bulk();
    if schedule.envelope.is_none() {
        // An overflowed envelope is bulk by size: the first grant carries the
        // semantic sizes, so their denial still comes first.
        let first = EventKind::BulkCapacity(BulkPhase::MultiplyCapacity);
        let next = successor(cursor, first, Some(1)).map_err(|stop| accounting(stop.into()))?;
        grant_block(cursor, first, 0, next, schedule.sizes.clone())
            .map_err(|stop| accounting(stop.into()))?;
        return Err(accounting(DecimalOrderV2Error::SizeOverflow));
    }
    let ending = open_grants(
        cursor,
        schedule.bulk_events(),
        schedule.sizes.clone(),
        retain,
        pending_for,
    )
    .map_err(|stop| accounting(stop.into()))?;
    let ordering =
        run_kernel(left, right, &schedule, bulk, cursor, reservation, sink).map_err(accounting)?;
    close_grants(cursor, ending).map_err(|stop| accounting(stop.into()))?;
    Ok(ordering)
}

/// What aligning the shifted coefficient decided.
enum Aligned {
    /// The order is known without forming the product.
    Decided(Ordering),
    /// The shifted coefficient times the power of ten, to compare with the
    /// other coefficient.
    Product(Integer),
}

/// Order `x * 10^shift` against `y`. The product is formed only when the
/// magnitudes have the same decimal length, so the power of ten is never
/// longer than `y`. `digits` are the decimal digit counts of `x` and `y`.
fn align(
    x: &Integer,
    shift: u64,
    y: &Integer,
    digits: (u64, u64),
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<Aligned, IntegerReserveError> {
    if x.is_zero() {
        return Ok(Aligned::Decided(Integer::zero().cmp(y)));
    }
    if y.is_zero() || x.is_negative() != y.is_negative() {
        return Ok(Aligned::Decided(x.cmp(y)));
    }
    let by_length = digits.0.saturating_add(shift).cmp(&digits.1);
    if by_length != Ordering::Equal {
        return Ok(Aligned::Decided(if x.is_negative() {
            by_length.reverse()
        } else {
            by_length
        }));
    }
    let ten = Integer::from(10_i64);
    let top = shift.ilog2();
    let mut power = ten.clone();
    for bit in (0..top).rev() {
        power = power.mul_reserved(&power, reservation)?;
        if shift >> bit & 1 == 1 {
            power = power.mul_reserved(&ten, reservation)?;
        }
    }
    Ok(Aligned::Product(x.mul_reserved(&power, reservation)?))
}

fn run_kernel<F, E>(
    left: &Decimal,
    right: &Decimal,
    schedule: &DecimalOrderV2Schedule,
    bulk: bool,
    cursor: &mut Cursor<'_>,
    reservation: &mut (impl Reservation + ?Sized),
    sink: &mut Sink<'_, F, E>,
) -> Result<Ordering, DecimalOrderV2Error>
where
    F: FnMut(ValueFundingRequest) -> Result<(), E>,
{
    if bulk && cursor.observe_cancellation().is_some() {
        return Err(DecimalOrderV2Error::CancellationObserved);
    }
    let (left, right) = (
        left.representation().coefficient(),
        right.representation().coefficient(),
    );
    let (x, shift, y, digits, flipped) = match schedule.shifts {
        (0, 0) => return compare(left, right, bulk, cursor, sink),
        (shift, _) if shift > 0 => (left, shift, right, schedule.digits, false),
        (_, shift) => (
            right,
            shift,
            left,
            (schedule.digits.1, schedule.digits.0),
            true,
        ),
    };
    let mut funded = FundedReservation {
        sink: &mut *sink,
        inner: reservation,
    };
    let mut guarded = GuardedReservation {
        cursor: &mut *cursor,
        inner: &mut funded,
        capacity_bytes: schedule.guard_bytes(),
        requested_bytes: 0,
        since_poll: 0,
        cancelled: false,
        capacity_exceeded: false,
    };
    let aligned = align(x, shift, y, digits, &mut guarded);
    let (cancelled, capacity_exceeded) = (guarded.cancelled, guarded.capacity_exceeded);
    let ordering = match aligned {
        Ok(Aligned::Decided(ordering)) => ordering,
        Ok(Aligned::Product(product)) => compare(&product, y, bulk, cursor, sink)?,
        Err(_) if cancelled => return Err(DecimalOrderV2Error::CancellationObserved),
        Err(_) if capacity_exceeded => return Err(DecimalOrderV2Error::CapacityBoundExceeded),
        Err(error) => return Err(DecimalOrderV2Error::Kernel(error)),
    };
    Ok(if flipped {
        ordering.reverse()
    } else {
        ordering
    })
}

/// Compare two integers, showing the native work to the caller's funding and
/// polling cancellation every 256 updates when bulk.
fn compare<F, E>(
    left: &Integer,
    right: &Integer,
    bulk: bool,
    cursor: &mut Cursor<'_>,
    sink: &mut Sink<'_, F, E>,
) -> Result<Ordering, DecimalOrderV2Error>
where
    F: FnMut(ValueFundingRequest) -> Result<(), E>,
{
    let mut observed = 0_u64;
    let mut before = |request| {
        sink.request(request)?;
        if let (true, ValueFundingRequest::Work { units }) = (bulk, request) {
            let mut remaining = units;
            while remaining > 0 {
                let take = remaining.min(COMPUTE_BLOCK_UPDATES - observed);
                observed += take;
                remaining -= take;
                if observed == COMPUTE_BLOCK_UPDATES {
                    if cursor.observe_cancellation().is_some() {
                        return Err(());
                    }
                    observed = 0;
                }
            }
        }
        Ok(())
    };
    let ordering = left.compare_with_funding(right, &mut before);
    drop(before);
    ordering.map_err(|_| DecimalOrderV2Error::CancellationObserved)
}

/// Admits the kernel's physical requests against the granted capacity and
/// polls cancellation on each block and every 256 primitives of work.
struct GuardedReservation<'a, 'b, R: Reservation + ?Sized> {
    cursor: &'a mut Cursor<'b>,
    inner: &'a mut R,
    capacity_bytes: usize,
    requested_bytes: usize,
    since_poll: u64,
    cancelled: bool,
    capacity_exceeded: bool,
}

impl<R: Reservation + ?Sized> GuardedReservation<'_, '_, R> {
    fn poll(&mut self) -> Result<(), ReservationDenied> {
        if self.cursor.observe_cancellation().is_some() {
            self.cancelled = true;
            Err(ReservationDenied)
        } else {
            Ok(())
        }
    }
}

impl<R: Reservation + ?Sized> Reservation for GuardedReservation<'_, '_, R> {
    #[implements("FR-418-AC-2")]
    fn reserve(&mut self, bytes: usize) -> Result<(), ReservationDenied> {
        let Some(requested) = self.requested_bytes.checked_add(bytes) else {
            self.capacity_exceeded = true;
            return Err(ReservationDenied);
        };
        if requested > self.capacity_bytes {
            self.capacity_exceeded = true;
            return Err(ReservationDenied);
        }
        self.inner.reserve(bytes)?;
        self.poll()?;
        self.requested_bytes = requested;
        Ok(())
    }

    fn mechanical_work(&mut self, units: u64) -> Result<(), ReservationDenied> {
        self.inner.mechanical_work(units)?;
        let mut remaining = units;
        while remaining > 0 {
            let take = remaining.min(COMPUTE_BLOCK_UPDATES - self.since_poll);
            self.since_poll += take;
            remaining -= take;
            if self.since_poll == COMPUTE_BLOCK_UPDATES {
                self.poll()?;
                self.since_poll = 0;
            }
        }
        Ok(())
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
}
