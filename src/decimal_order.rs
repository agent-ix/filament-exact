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
use crate::bulk_blocks;
use crate::decimal::Decimal;
use crate::integer::{Integer, IntegerReserveError};
use crate::integer_seams::{
    cancellation_status, census_digits, census_envelope, IntegerSeamV2Error,
};
use crate::numeric_order::{
    close_grants, compare_integers, grant_block, open_grants, successor, CompareStop,
    FundedReservation, GrantStop, Sink,
};
use crate::reservation::{Reservation, ReservationDenied};
use crate::v2_funded::V2Funded;
use crate::value_funding::Funding;
use crate::{ValueFundingError, ValueFundingRequest};

use crate::bulk_blocks::{CAPACITY_BLOCK_BYTES, COMPUTE_BLOCK_UPDATES};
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

impl From<IntegerSeamV2Error> for DecimalOrderV2Error {
    fn from(error: IntegerSeamV2Error) -> Self {
        match error {
            IntegerSeamV2Error::Preflight(stop) => Self::Preflight(stop),
            IntegerSeamV2Error::Admission(stop) => Self::Admission(stop),
            IntegerSeamV2Error::CancellationObserved => Self::CancellationObserved,
            IntegerSeamV2Error::Kernel(error) => Self::Kernel(error),
            IntegerSeamV2Error::SizeOverflow => Self::SizeOverflow,
        }
    }
}

/// One multiply step of the reference algorithm, in blocks per phase.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct MultiplyStep {
    capacity: u64,
    initialization: u64,
    cross_product: u64,
    finish: u64,
}

/// The reference envelope of the decimal digit census of one coefficient:
/// its bit-derived update and byte bounds ([`census_envelope`]).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct Census {
    updates: u64,
    bytes: u64,
}

impl Census {
    fn of(coefficient: &Integer) -> Result<Self, IntegerSeamV2Error> {
        let (updates, bytes) = census_envelope(coefficient.magnitude_bits())?;
        Ok(Self { updates, bytes })
    }

    /// The census blocks of a bulk schedule: one W per started 512 bytes of
    /// chunk storage, then one per started block of 256 updates.
    fn events(self) -> impl Iterator<Item = (EventKind, u64)> {
        let (capacity, compute) = bulk_blocks::bulk_stage_blocks(self.updates, self.bytes);
        let phase = |kind: EventKind, blocks: u64| (0..blocks).map(move |block| (kind, block));
        phase(
            EventKind::BulkCapacity(BulkPhase::IntegerDecimalCapacity),
            capacity,
        )
        .chain(phase(
            EventKind::BulkCompute(BulkPhase::IntegerDecimal),
            compute,
        ))
    }
}

/// The size-derived work of counting digits, aligning and comparing, in
/// algorithm order.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct Envelope {
    /// The digit census of the left and the right coefficient.
    census: [Census; 2],
    steps: Vec<MultiplyStep>,
    comparison_blocks: u64,
    /// Updates of the alignment and the comparison, without the census.
    updates: u64,
    /// Capacity of the alignment, without the census.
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

    /// Whether the whole envelope, census included, is bulk.
    fn is_bulk(&self) -> bool {
        let [left, right] = self.census;
        bulk_blocks::is_bulk(
            self.updates
                .saturating_add(left.updates)
                .saturating_add(right.updates),
            self.capacity_bytes
                .saturating_add(left.bytes)
                .saturating_add(right.bytes),
        )
    }

    /// The census blocks of both coefficients, left then right.
    fn census_events(&self) -> impl Iterator<Item = (EventKind, u64)> + '_ {
        self.census.iter().flat_map(|census| census.events())
    }

    /// The blocks of the alignment steps and the comparison, in order.
    fn alignment_events(&self) -> impl Iterator<Item = (EventKind, u64)> + '_ {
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
/// max(kᵢ)` and `value_occurrences = 2`. `integer_bits`, `scale_expansion` and
/// `value_occurrences` are bit-derived and ride on the operation's first
/// grant. `decimal_digits` needs the digit count of each coefficient, which is
/// work: the census is part of the reference envelope and is paid before it
/// runs, and the `decimal_digits` gate is then checked on the first
/// alignment grant, before any power of ten is formed (`FR-363-AC-4`). An
/// ordinary operation has one grant and carries all four gates.
///
/// The reference envelope, in order, is the digit census of the left and then
/// the right coefficient (the envelope of
/// [`crate::IntegerDecimalDigitsV2Schedule`], from the coefficient's bit width
/// alone), the steps of `10^k` by left-to-right binary exponentiation (those
/// of the integer power with a four-bit base), the multiply of the shifted
/// coefficient by `10^k` and one integer comparison pass of
/// `limbs(integer_bits) + 1` updates. A multiply step of `n x m` limbs has `A
/// = n + m + 1`, `X = n * m` and capacity `4A` bytes plus the Karatsuba
/// scratch bound. The operation is ordinary, with no work grant, when the
/// whole envelope is at most 256 updates and its capacity at most 512 bytes.
/// Otherwise it is bulk and one work grant is made per started block, per
/// stage and phase in this order: for each coefficient the census capacity
/// (`ceil(bytes/512)`) then compute (`ceil(updates/256)`), then for each
/// alignment step capacity (512 bytes per block), initialization
/// (`ceil(A/256)`), cross products (`ceil(X/256)`), finish (`ceil(A/256)`),
/// then the comparison (`ceil(updates/256)`). Result retention follows in both
/// cases and adds no work; an unretained ordering makes no retention grant.
///
/// Every count of the schedule, the first event and the grant totals included,
/// derives from the bit widths and the scales and never from a digit count, so
/// the helpers of the schedule run in constant time and form no digit census
/// and no power of ten.
#[doc(hidden)]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DecimalOrderV2Schedule {
    /// `integer_bits`: the largest `sbits` of the two coefficients.
    bits: u64,
    /// `scale_expansion`: the largest alignment shift.
    expansion: u64,
    /// `None` when a counter of the envelope overflows `u64`, which is bulk by
    /// size.
    envelope: Option<Envelope>,
    shifts: (u64, u64),
}

impl DecimalOrderV2Schedule {
    /// The schedule of ordering `left` against `right`. It reads only the
    /// retained bit widths and scales in constant time; no digit is counted
    /// and no power of ten is formed.
    #[doc(hidden)]
    #[implements("FR-418-AC-2")]
    pub fn of(left: &Decimal, right: &Decimal) -> Self {
        crate::value_funding::permitting(|funding| Self::measure(left, right, funding))
    }

    /// The `FR-363` size amounts without `decimal_digits`: `sbits` of the left
    /// and right coefficients, which is a fixed number of 64-bit steps.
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
        let bits = left_bits.max(right_bits);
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
            let mut envelope = Envelope {
                census: [
                    Census::of(left_coefficient).ok()?,
                    Census::of(right_coefficient).ok()?,
                ],
                ..Envelope::default()
            };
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
            bits,
            expansion: shifts.0.max(shifts.1),
            envelope,
            shifts,
        })
    }

    /// The gates known without any work, in `ScalarLimits` field order:
    /// `integer_bits`, `scale_expansion` and `value_occurrences = 2`; and, when
    /// the digit counts are known, `decimal_digits` between the first two.
    fn sizes(&self, digits: Option<u64>) -> Vec<SizeIncrement> {
        let mut sizes = alloc::vec![SizeIncrement {
            kind: LimitKind::IntegerBits,
            amount: self.bits,
        }];
        sizes.extend(digits.map(|amount| SizeIncrement {
            kind: LimitKind::DecimalDigits,
            amount,
        }));
        sizes.push(SizeIncrement {
            kind: LimitKind::ScaleExpansion,
            amount: self.expansion,
        });
        sizes.push(SizeIncrement {
            kind: LimitKind::ValueOccurrences,
            amount: 2,
        });
        sizes
    }

    fn is_bulk(&self) -> bool {
        self.envelope.as_ref().is_none_or(Envelope::is_bulk)
    }

    /// The census blocks of a bulk schedule, which come first.
    fn census_events(&self) -> Option<impl Iterator<Item = (EventKind, u64)> + '_> {
        self.envelope
            .as_ref()
            .filter(|envelope| envelope.is_bulk())
            .map(Envelope::census_events)
    }

    /// The alignment and comparison blocks of a bulk schedule, which follow
    /// the census.
    fn alignment_events(&self) -> Option<impl Iterator<Item = (EventKind, u64)> + '_> {
        self.envelope
            .as_ref()
            .filter(|envelope| envelope.is_bulk())
            .map(Envelope::alignment_events)
    }

    /// Every block of a bulk schedule, in order.
    fn bulk_events(&self) -> Option<impl Iterator<Item = (EventKind, u64)> + '_> {
        let census = self.census_events()?;
        Some(census.chain(self.alignment_events()?))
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
        let census = envelope.census.iter().try_fold(0_u64, |total, census| {
            let (capacity, compute) = bulk_blocks::bulk_stage_blocks(census.updates, census.bytes);
            total.checked_add(capacity)?.checked_add(compute)
        })?;
        envelope.steps.iter().try_fold(
            census.checked_add(envelope.comparison_blocks)?,
            |total, step| {
                total
                    .checked_add(step.capacity)?
                    .checked_add(step.initialization)?
                    .checked_add(step.cross_product)?
                    .checked_add(step.finish)
            },
        )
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
/// The cursor's pending stream ordinal is the first grant's; its kind and
/// phase block are not checked. Each grant names its kind and phase block from
/// the schedule ([`DecimalOrderV2Schedule::first_event`]: `ResultRetention`
/// when ordinary, else the first bulk block) and takes the pending locus. The
/// operation consumes, in order:
///
/// 0. Cancellation requested on entry is `Preflight(Cancelled)` before any
///    size is measured, any digit counted or any grant made.
/// 1. The first grant. An ordinary schedule makes one grant that carries all
///    four S gates (`integer_bits`, `decimal_digits`, `scale_expansion` and
///    `value_occurrences = 2`), after the bounded digit count of its two
///    coefficients. A bulk schedule's first grant is the first census block
///    and carries the bit-derived gates `integer_bits`, `scale_expansion`
///    and `value_occurrences`; a denial there means no digit counted, no work
///    and no power of ten.
/// 2. Bulk only: one W per started block of the digit census of each
///    coefficient (before the count, which polls cancellation every 256
///    primitives), then the `decimal_digits` gate on the first alignment
///    grant (a denial means no power of ten), then one W per started block of
///    the rest of the envelope.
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
    compare_decimals_with_channel(left, right, cursor, pending_for, reservation, &mut |_| {
        Ok::<(), Infallible>(())
    })
    .map_err(V2Funded::into_accounting)
}

/// [`compare_decimals_v2`] with the caller's native funding as the only native
/// channel; it takes no `Reservation`.
///
/// `before` is shown, once each, the `sbits` size measurements of both
/// operands before the first grant, then every `Work`, `InitializeInteger`
/// and `Reserve` request of the digit count of each coefficient, the power of
/// ten, the product and the comparison, in execution order and before each
/// executes. The digit count of a bulk schedule follows its paid census
/// grants. A refusal
/// returns [`V2Funded::Funding`] with the caller's error unchanged (never a
/// storage or capacity error), leaving earlier grants paid and retaining
/// nothing. Cursor stops are `Accounting` with their existing precedence; an
/// allocation failure of an admitted block is `Accounting(Kernel)`.
#[doc(hidden)]
#[implements("FR-418-AC-2", "FR-418-AC-4")]
pub fn compare_decimals_v2_with_funding<E>(
    left: &Decimal,
    right: &Decimal,
    cursor: &mut Cursor<'_>,
    pending_for: impl FnOnce(u64) -> EventDescriptor,
    before: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
) -> Result<Ordering, V2Funded<E, DecimalOrderV2Error>> {
    compare_decimals_with_channel(
        left,
        right,
        cursor,
        pending_for,
        &mut crate::reservation::Unlimited,
        before,
    )
}

fn compare_decimals_with_channel<E>(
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
    if let Some(status) = cancellation_status(cursor) {
        // A cancelled cursor consumes nothing: no size is measured, no digit
        // counted and no grant made.
        return Err(accounting(DecimalOrderV2Error::Preflight(
            PreflightStop::Cancelled(status),
        )));
    }
    let schedule = sink.measure(DecimalOrderV2Error::Physical, |funding| {
        DecimalOrderV2Schedule::measure(left, right, funding)
    })?;
    let bulk = schedule.is_bulk();
    if schedule.envelope.is_none() {
        // An overflowed envelope is bulk by size: the one grant carries the
        // bit-derived gates, so their denial still comes first, and it ends
        // at the caller's next slot, the ordinal after it.
        let first = EventKind::BulkCapacity(BulkPhase::MultiplyCapacity);
        let ordinal = cursor
            .pending()
            .stream_ordinal
            .checked_add(1)
            .ok_or_else(|| accounting(DecimalOrderV2Error::SizeOverflow))?;
        let next = pending_for(ordinal);
        grant_block(cursor, first, 0, next, schedule.sizes(None))
            .map_err(|stop| accounting(stop.into()))?;
        return Err(accounting(DecimalOrderV2Error::SizeOverflow));
    }
    if bulk {
        // The digit census is paid work: its blocks are granted, the first
        // carrying the bit-derived gates, before any digit is counted.
        grant_census(cursor, &schedule).map_err(|stop| accounting(stop.into()))?;
    }
    // An ordinary schedule's whole envelope, census included, is at most 256
    // updates over 512 bytes, so its count is bounded and unpaid by rule.
    let digits = count_digits(left, right, cursor, reservation, sink).map_err(accounting)?;
    let gate = digits
        .0
        .saturating_add(schedule.shifts.0)
        .max(digits.1.saturating_add(schedule.shifts.1));
    // `decimal_digits` rides on the first alignment grant of a bulk schedule,
    // which no power of ten precedes, and with every other gate on the one
    // grant of an ordinary schedule.
    let sizes = if bulk {
        alloc::vec![SizeIncrement {
            kind: LimitKind::DecimalDigits,
            amount: gate,
        }]
    } else {
        schedule.sizes(Some(gate))
    };
    let ending = open_grants(
        cursor,
        schedule.alignment_events(),
        sizes,
        retain,
        pending_for,
    )
    .map_err(|stop| accounting(stop.into()))?;
    let ordering = run_kernel(
        left,
        right,
        &schedule,
        digits,
        bulk,
        cursor,
        reservation,
        sink,
    )
    .map_err(accounting)?;
    close_grants(cursor, ending).map_err(|stop| accounting(stop.into()))?;
    Ok(ordering)
}

/// Pay the census blocks of a bulk schedule: the first grant carries the
/// bit-derived gates and the last ends at the first alignment block.
fn grant_census(
    cursor: &mut Cursor<'_>,
    schedule: &DecimalOrderV2Schedule,
) -> Result<(), GrantStop> {
    let (Some(census), Some(mut alignment)) =
        (schedule.census_events(), schedule.alignment_events())
    else {
        return Ok(());
    };
    let first_alignment = alignment.next().ok_or(GrantStop::SizeOverflow)?;
    // A bulk census has at least one compute block per coefficient, so the
    // gates always ride on a first grant.
    let mut sizes = Some(schedule.sizes(None));
    let mut events = census.peekable();
    while let Some((kind, block)) = events.next() {
        let (next_kind, next_block) = events.peek().copied().unwrap_or(first_alignment);
        let next = successor(cursor, next_kind, Some(next_block))?;
        grant_block(cursor, kind, block, next, sizes.take().unwrap_or_default())?;
    }
    Ok(())
}

/// The decimal digit counts of the two coefficients, each polled for
/// cancellation at every request and every 256 work units and shown to the
/// native channel (the caller's funding, then the reservation).
fn count_digits<F, E>(
    left: &Decimal,
    right: &Decimal,
    cursor: &mut Cursor<'_>,
    reservation: &mut (impl Reservation + ?Sized),
    sink: &mut Sink<'_, F, E>,
) -> Result<(u64, u64), DecimalOrderV2Error>
where
    F: FnMut(ValueFundingRequest) -> Result<(), E>,
{
    let mut funded = FundedReservation {
        sink,
        inner: reservation,
    };
    let mut count = |decimal: &Decimal| {
        census_digits(decimal.representation().coefficient(), cursor, &mut funded)
            .map_err(DecimalOrderV2Error::from)
    };
    Ok((count(left)?, count(right)?))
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

#[allow(clippy::too_many_arguments)]
fn run_kernel<F, E>(
    left: &Decimal,
    right: &Decimal,
    schedule: &DecimalOrderV2Schedule,
    digits: (u64, u64),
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
        (0, 0) => return compare(left, right, bulk, cursor, sink, reservation),
        (shift, _) if shift > 0 => (left, shift, right, digits, false),
        (_, shift) => (right, shift, left, (digits.1, digits.0), true),
    };
    let mut funded = FundedReservation {
        sink: &mut *sink,
        inner: &mut *reservation,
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
        Ok(Aligned::Product(product)) => compare(&product, y, bulk, cursor, sink, reservation)?,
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

fn compare<F, E>(
    left: &Integer,
    right: &Integer,
    bulk: bool,
    cursor: &mut Cursor<'_>,
    sink: &mut Sink<'_, F, E>,
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<Ordering, DecimalOrderV2Error>
where
    F: FnMut(ValueFundingRequest) -> Result<(), E>,
{
    compare_integers(left, right, bulk, cursor, sink, reservation).map_err(|stop| match stop {
        CompareStop::Cancelled => DecimalOrderV2Error::CancellationObserved,
        CompareStop::ReservationDenied => DecimalOrderV2Error::Kernel(IntegerReserveError::Denied),
    })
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
