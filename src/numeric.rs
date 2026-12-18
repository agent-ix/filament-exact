// SPDX-License-Identifier: AGPL-3.0-or-later
//! Metered exact numeric kernels: `Integer`/`Int[..]` arithmetic,
//! `Rational[..]` arithmetic, numeric ordering and Boolean connectives, with
//! Meter-based entrypoints retained as mechanical consumer bridges.
//!
//! Every size amount is derived before the value it measures is retained; no
//! power of ten is allocated to measure an aligned decimal coefficient.
//!
//! [`ArithmeticOperator`] is `pub` because
//! [`crate::rational::RationalDomain::result_of`] (a scalar operation this crate
//! exposes to its consumers) names it in a public signature.
//!
//! [`OrderingOperator::holds`] is `pub`: it is a pure decision over an
//! already-computed `Ordering`, so exposing it exposes no unmetered
//! computation.

use alloc::vec::Vec;
use core::cmp::Ordering;
use ix_trace_rs::implements;
#[cfg(verus_keep_ghost)]
use vstd::prelude::verus_spec;

use crate::accounting::{Charge, ChargePoint, LimitKind, Meter, UnitsCharge};
use crate::accounting_v2::{
    AdmissionResult, BulkPhase, Cursor, EventDescriptor, EventKind, EventLocus, GrantRequest,
    PreflightOutcome, PreflightStop, SizeIncrement,
};
use crate::decimal::Decimal;
use crate::division::{DivisionMember, DivisionProfile};
use crate::integer::{Integer, IntegerDomain, IntegerInterval, NonZeroInteger};
use crate::location::Location;
use crate::outcome::{Outcome, Refusal, Stop, Undefined};
use crate::rational::{Rational, RationalDomain};
use crate::reservation::{forward_funding_request, Reservation, ReservationDenied, Unlimited};

/// A binary `+`, `-`, `*` or `/` before its operand values exist.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ArithmeticOperator {
    /// `a + b`.
    Add,
    /// `a - b`.
    Subtract,
    /// `a * b`.
    Multiply,
    /// `a / b`.
    Divide,
}

/// A numeric ordering operator. Equality has its own QSpec-FR-149 schedule.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum OrderingOperator {
    /// `<`.
    Less,
    /// `<=`.
    LessOrEqual,
    /// `>`.
    Greater,
    /// `>=`.
    GreaterOrEqual,
}

#[cfg_attr(verus_keep_ghost, vstd::prelude::verus_verify)]
impl OrderingOperator {
    /// `pub`, not `fn`-private: a caller's own numeric ordering, which
    /// returns its own outcome type, calls it directly. It is a pure decision over an
    /// already-computed `Ordering`, so widening charges or exposes nothing.
    #[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == crate::verus_kernel_model::ordering_holds(self, ordering)))]
    pub fn holds(self, ordering: Ordering) -> bool {
        match self {
            Self::Less => ordering.is_lt(),
            Self::LessOrEqual => ordering.is_le(),
            Self::Greater => ordering.is_gt(),
            Self::GreaterOrEqual => ordering.is_ge(),
        }
    }
}

/// The two operands of one numeric ordering, both of one exact kind.
#[derive(Clone, Copy, Debug)]
pub enum OrderedOperands<'a> {
    /// `Integer` or `Int[..]` operands.
    Integers(&'a Integer, &'a Integer),
    /// `Rational[..]` operands.
    Rationals(&'a Rational, &'a Rational),
    /// `Decimal[..]` operands in their retained representations.
    Decimals(&'a Decimal, &'a Decimal),
}

/// Order two exact numbers: `ordering.operands`, `ordering.arithmetic`, then
/// `ordering.result-retain`.
#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
pub fn order_numbers(
    operator: OrderingOperator,
    operands: OrderedOperands<'_>,
    meter: &mut Meter,
) -> Outcome<bool> {
    crate::value_funding::permitting(|funding| {
        crate::scalar_funding::finish(order(operator, operands, meter, funding))
    })
}

/// Order exact numbers using the original Meter and caller-funded native work
/// and storage, including decimal size measurement and rational products.
#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
pub fn order_numbers_with_funding<E>(
    operator: OrderingOperator,
    operands: OrderedOperands<'_>,
    meter: &mut Meter,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Outcome<bool>, crate::ValueFundingError<E>> {
    crate::scalar_funding::finish(order(
        operator,
        operands,
        meter,
        &mut crate::value_funding::Funding::new(before),
    ))
}

#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9", "FR-418-AC-11")]
fn order<E>(
    operator: OrderingOperator,
    operands: OrderedOperands<'_>,
    meter: &mut Meter,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<bool, crate::scalar_funding::Failure<E>> {
    let occurrences = LimitKind::ValueOccurrences;
    let ordering = match operands {
        OrderedOperands::Integers(left, right) => {
            let bits = left.magnitude_bits().max(right.magnitude_bits());
            Meter::charge_funded(
                meter,
                Charge::new(ChargePoint::OrderingOperands)
                    .push_units_funded(LimitKind::IntegerBits, bits, funding)?
                    .push_units_funded(occurrences, 2, funding)?,
                funding,
            )?;
            Meter::charge_funded(
                meter,
                Charge::new(ChargePoint::OrderingArithmetic).push_units_funded(
                    LimitKind::IntegerBits,
                    bits,
                    funding,
                )?,
                funding,
            )?;
            left.compare_funded(right, funding)?
        }
        OrderedOperands::Rationals(left, right) => {
            let bits = left.max_part_bits().max(right.max_part_bits());
            Meter::charge_funded(
                meter,
                Charge::new(ChargePoint::OrderingOperands)
                    .push_units_funded(LimitKind::IntegerBits, bits, funding)?
                    .push_units_funded(occurrences, 2, funding)?,
                funding,
            )?;
            Meter::charge_funded(
                meter,
                Charge::new(ChargePoint::OrderingArithmetic).exact_size_funded(
                    LimitKind::IntegerBits,
                    rational_ordering_bits_funded(left, right, funding)?,
                    funding,
                )?,
                funding,
            )?;
            left.compare_funded(right, funding)?
        }
        OrderedOperands::Decimals(left, right) => {
            charge_decimal_order(left, right, meter, funding)?;
            left.compare_funded(right, funding)?
        }
    };
    Meter::charge_funded(
        meter,
        Charge::new(ChargePoint::OrderingResultRetain).results(1),
        funding,
    )?;
    Ok(operator.holds(ordering))
}

#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9", "FR-418-AC-11")]
pub(crate) fn charge_decimal_order<E>(
    left: &Decimal,
    right: &Decimal,
    meter: &mut Meter,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<(), crate::scalar_funding::Failure<E>> {
    let occurrences = LimitKind::ValueOccurrences;
    let (left_repr, right_repr) = (left.representation(), right.representation());
    let (left_coefficient, right_coefficient) = (left_repr.coefficient(), right_repr.coefficient());
    Meter::charge_funded(
        meter,
        Charge::new(ChargePoint::OrderingOperands)
            .push_units_funded(
                LimitKind::IntegerBits,
                left_coefficient
                    .magnitude_bits()
                    .max(right_coefficient.magnitude_bits()),
                funding,
            )?
            .push_units_funded(
                LimitKind::DecimalDigits,
                left_coefficient
                    .decimal_digits_funded(funding)?
                    .max(right_coefficient.decimal_digits_funded(funding)?),
                funding,
            )?
            .push_units_funded(occurrences, 2, funding)?,
        funding,
    )?;
    let (left_scale, right_scale) = (u64::from(left_repr.scale()), u64::from(right_repr.scale()));
    let aligned = left_scale.max(right_scale);
    let (left_shift, right_shift) = (aligned - left_scale, aligned - right_scale);
    Meter::charge_funded(
        meter,
        Charge::new(ChargePoint::OrderingArithmetic)
            .push_units_funded(
                LimitKind::ScaleExpansion,
                left_shift.max(right_shift),
                funding,
            )?
            .exact_size_funded(
                LimitKind::IntegerBits,
                crate::decimal::sbits_funded(left_coefficient, left_shift, funding)?.max(
                    crate::decimal::sbits_funded(right_coefficient, right_shift, funding)?,
                ),
                funding,
            )?
            .exact_size_funded(
                LimitKind::DecimalDigits,
                crate::decimal::sdigits_funded(left_coefficient, left_shift, funding)?.max(
                    crate::decimal::sdigits_funded(right_coefficient, right_shift, funding)?,
                ),
                funding,
            )?,
        funding,
    )?;
    Ok(())
}

// Arithmetic charge amounts: one function per charge point, so an amount rule
// changes in exactly one place. Every amount derives from operand sizes.

/// `bits(n)` as a newly initialized exact amount.
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
fn bits_funded<E>(
    value: &Integer,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<Integer, crate::ValueFundingError<E>> {
    funding.work(1)?;
    funding.integer_units(value.magnitude_bits())
}

/// Move the larger sizing amount, retaining the native max tie choice.
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
fn max_size_funded<E>(
    left: Integer,
    right: Integer,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<Integer, crate::ValueFundingError<E>> {
    Ok(if left.compare_funded(&right, funding)?.is_gt() {
        left
    } else {
        right
    })
}

/// The shared native `max(bits(a)+bits(d), bits(c)+bits(b))` owner.
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
pub(crate) fn rational_ordering_bits_funded<E>(
    left: &Rational,
    right: &Rational,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<Integer, crate::ValueFundingError<E>> {
    let first = cross_bits_funded(left, right, funding)?;
    let second = cross_bits_funded(right, left, funding)?;
    max_size_funded(first, second, funding)
}

/// `bits(a)+bits(d)` for `a/b` and `c/d`.
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
fn cross_bits_funded<E>(
    left: &Rational,
    right: &Rational,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<Integer, crate::ValueFundingError<E>> {
    let numerator = bits_funded(left.numerator(), funding)?;
    let denominator = bits_funded(right.denominator(), funding)?;
    funding.add(&numerator, &denominator)
}

/// The `integer-arithmetic.arithmetic` charge, derived from operand sizes:
/// `bits(a)+bits(b)` for `*`, `max(bits(a),bits(b))+1` for `+` and `-`, and
/// `bits(a)` for unary `-`.
fn integer_arithmetic_charge(operation: IntegerArithmetic<'_>) -> Charge {
    let (left, right) = match operation {
        IntegerArithmetic::Add(left, right) | IntegerArithmetic::Subtract(left, right) => {
            (left.magnitude_bits().max(right.magnitude_bits()), 1)
        }
        IntegerArithmetic::Multiply(left, right) => (left.magnitude_bits(), right.magnitude_bits()),
        IntegerArithmetic::Negate(operand) => (operand.magnitude_bits(), 0),
    };
    integer_bit_sum_charge(left, right)
}

pub(crate) fn integer_arithmetic_size(operation: IntegerArithmetic<'_>) -> Option<u64> {
    match operation {
        IntegerArithmetic::Add(left, right) | IntegerArithmetic::Subtract(left, right) => left
            .magnitude_bits()
            .max(right.magnitude_bits())
            .checked_add(1),
        IntegerArithmetic::Multiply(left, right) => {
            left.magnitude_bits().checked_add(right.magnitude_bits())
        }
        IntegerArithmetic::Negate(operand) => Some(operand.magnitude_bits()),
    }
}

// Two u64 bit counts sum to at most 2^65 - 2, exactly representable in i128.
// Widen before addition; oversized amounts remain exact requests to the Meter.
fn integer_bit_sum_charge(left: u64, right: u64) -> Charge {
    let amount = i128::from(left) + i128::from(right);
    let charge = Charge::new(ChargePoint::IntegerArithmeticArithmetic);
    match u64::try_from(amount) {
        Ok(amount) => charge.size(LimitKind::IntegerBits, amount),
        Err(_) => charge.exact_size(LimitKind::IntegerBits, Integer::from(amount)),
    }
}

/// The `integer_bits` amount of `rational-arithmetic.arithmetic` for `a/b`
/// and `c/d`: `max(N,D)`, with `N` and `D` bounding the unreduced parts, and
/// `max(bits(a),bits(b))` for unary `-`. A caller's
/// `unit.rational-arithmetic` charge can reuse it, sized before the event.
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
pub fn rational_arithmetic_bits(operation: RationalArithmetic<'_>) -> Integer {
    crate::value_funding::permitting(|funding| rational_arithmetic_bits_funded(operation, funding))
}

/// Derive the raw Rational arithmetic size through the original caller.
/// This admits sizing work and initialized numeric temporaries without a Meter
/// or semantic charge, so a unit operation can retain its own charge schedule.
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
pub fn rational_arithmetic_bits_with_funding<E>(
    operation: RationalArithmetic<'_>,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Integer, crate::ValueFundingError<E>> {
    rational_arithmetic_bits_funded(operation, &mut crate::value_funding::Funding::new(before))
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
fn rational_arithmetic_bits_funded<E>(
    operation: RationalArithmetic<'_>,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<Integer, crate::ValueFundingError<E>> {
    funding.work(1)?;
    let (numerator, denominator) = match operation {
        RationalArithmetic::Multiply(left, right) => {
            let a = bits_funded(left.numerator(), funding)?;
            let c = bits_funded(right.numerator(), funding)?;
            let numerator = funding.add(&a, &c)?;
            let b = bits_funded(left.denominator(), funding)?;
            let d = bits_funded(right.denominator(), funding)?;
            (numerator, funding.add(&b, &d)?)
        }
        RationalArithmetic::Divide(left, right) => {
            let numerator = cross_bits_funded(left, right, funding)?;
            let b = bits_funded(left.denominator(), funding)?;
            let c = bits_funded(right.numerator(), funding)?;
            (numerator, funding.add(&b, &c)?)
        }
        RationalArithmetic::Add(left, right) | RationalArithmetic::Subtract(left, right) => {
            let cross = rational_ordering_bits_funded(left, right, funding)?;
            let numerator = funding.add(&cross, &Integer::one())?;
            let b = bits_funded(left.denominator(), funding)?;
            let d = bits_funded(right.denominator(), funding)?;
            (numerator, funding.add(&b, &d)?)
        }
        RationalArithmetic::Negate(operand) => (
            bits_funded(operand.numerator(), funding)?,
            bits_funded(operand.denominator(), funding)?,
        ),
    };
    max_size_funded(numerator, denominator, funding)
}

/// One `Integer` or `Int[..]` arithmetic operation.
#[derive(Clone, Copy, Debug)]
pub enum IntegerArithmetic<'a> {
    /// `a + b`.
    Add(&'a Integer, &'a Integer),
    /// `a - b`.
    Subtract(&'a Integer, &'a Integer),
    /// `a * b`.
    Multiply(&'a Integer, &'a Integer),
    /// `-a`.
    Negate(&'a Integer),
}

/// Failure of the unpublished v2 integer multiply adapter.
#[doc(hidden)]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum IntegerV2Error {
    /// A logical grant, cancellation or cursor-shape failure stopped execution.
    Admission(AdmissionResult),
    /// Pre-route cancellation, shape, or semantic-size checks stopped execution.
    Preflight(PreflightStop),
    /// Cancellation was observed during a bounded physical chunk. The fixed
    /// descriptor remains available through the cursor's pending/evidence API.
    CancellationObserved,
    /// The selected cursor was not positioned at this schedule's expected event.
    CursorMismatch {
        expected: EventKind,
        expected_phase_block: Option<u64>,
        actual: EventKind,
        actual_phase_block: Option<u64>,
    },
    /// The private exact kernel or output-buffer allocation returned its
    /// existing typed physical failure; paid state remains readable from Cursor.
    Kernel(crate::integer::IntegerReserveError),
    /// The checked reference envelope cannot be represented by host counters.
    SizeOverflow,
    /// Physical polling width must be in 1..=256.
    InvalidPhysicalChunkWidth,
    /// This operation does not fit the checked-native path and requires its
    /// size-derived arbitrary-precision schedule.
    NativeFallbackRequired,
    /// The checked-native result is outside the declared result domain.
    DomainRefused,
}

/// Failure while evaluating integer division or remainder through the shared cursor.
#[doc(hidden)]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DivisionV2Error {
    /// A non-committing semantic-size preflight stopped the operation.
    Preflight(PreflightStop),
    /// A logical grant was denied or cancelled.
    Admission(AdmissionResult),
    /// The divisor is zero.
    Undefined(Undefined),
    /// The exposed quotient or remainder violates its checked domain.
    Refused(Refusal),
    /// Bounded physical cancellation was observed inside the exact kernel.
    CancellationObserved,
    /// The reserved exact kernel failed to allocate its requested block.
    PhysicalInteger(crate::integer::IntegerReserveError),
    /// A typed refusal target failed to allocate or represent its capacity.
    PhysicalValue(crate::ValueFundingError<core::convert::Infallible>),
    /// The size-derived reference envelope or a counter amount overflowed.
    SizeOverflow,
}

/// Results issued by an integer arithmetic grant: the `result-retention`
/// event row of the accounting standard.
const ARITHMETIC_RESULTS: u64 = 1;

fn commit_v2_result_retention(
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
    results: u64,
    sizes: Vec<SizeIncrement>,
) -> Result<(), IntegerV2Error> {
    let request = GrantRequest {
        event: cursor.pending().clone(),
        next_pending,
        work: 0,
        results,
        projection: 0,
        sizes,
    };
    let token = match cursor.preflight(request) {
        PreflightOutcome::Ready(token) => token,
        PreflightOutcome::Stopped(stopped) => return Err(IntegerV2Error::Preflight(stopped)),
    };
    match cursor.commit(token) {
        AdmissionResult::Granted(_) => Ok(()),
        stopped => Err(IntegerV2Error::Admission(stopped)),
    }
}

fn preflight_v2_result_retention(
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
    results: u64,
    sizes: Vec<SizeIncrement>,
) -> Result<crate::accounting_v2::PreflightToken, IntegerV2Error> {
    match cursor.preflight(GrantRequest {
        event: cursor.pending().clone(),
        next_pending,
        work: 0,
        results,
        projection: 0,
        sizes,
    }) {
        PreflightOutcome::Ready(token) => Ok(token),
        PreflightOutcome::Stopped(stopped) => Err(IntegerV2Error::Preflight(stopped)),
    }
}

fn v2_successor(
    cursor: &Cursor<'_>,
    kind: EventKind,
    phase_block: Option<u64>,
) -> Result<EventDescriptor, IntegerV2Error> {
    let ordinal = cursor
        .pending()
        .stream_ordinal
        .checked_add(1)
        .ok_or(IntegerV2Error::SizeOverflow)?;
    Ok(EventDescriptor {
        kind,
        stream_ordinal: ordinal,
        phase_block,
        locus: cursor.pending().locus.clone(),
    })
}

fn grant_v2_bulk_block(
    cursor: &mut Cursor<'_>,
    expected: EventKind,
    block: u64,
    next_kind: EventKind,
    next_block: Option<u64>,
    sizes: Vec<SizeIncrement>,
) -> Result<(), IntegerV2Error> {
    let pending = cursor.pending();
    if pending.kind != expected || pending.phase_block != Some(block) {
        return Err(IntegerV2Error::CursorMismatch {
            expected,
            expected_phase_block: Some(block),
            actual: pending.kind,
            actual_phase_block: pending.phase_block,
        });
    }
    let next_pending = v2_successor(cursor, next_kind, next_block)?;
    let token = match cursor.preflight(GrantRequest {
        event: pending.clone(),
        next_pending,
        work: 1,
        results: 0,
        projection: 0,
        sizes,
    }) {
        PreflightOutcome::Ready(token) => token,
        PreflightOutcome::Stopped(stopped) => return Err(IntegerV2Error::Preflight(stopped)),
    };
    match cursor.commit(token) {
        AdmissionResult::Granted(_) => Ok(()),
        stopped => Err(IntegerV2Error::Admission(stopped)),
    }
}

/// The event a division grant is recorded at: the schedule's kind and phase
/// block at the cursor's pending ordinal and locus. The pending event's own
/// kind is not compared; only its ordinal must be the grant's.
fn division_event_at(
    cursor: &Cursor<'_>,
    kind: EventKind,
    phase_block: Option<u64>,
) -> EventDescriptor {
    EventDescriptor {
        kind,
        stream_ordinal: cursor.pending().stream_ordinal,
        phase_block,
        locus: cursor.pending().locus.clone(),
    }
}

fn grant_division_block(
    cursor: &mut Cursor<'_>,
    expected: EventKind,
    block: u64,
    mut next_pending: impl FnMut(u64) -> EventDescriptor,
) -> Result<(), DivisionV2Error> {
    let next_ordinal = cursor
        .pending()
        .stream_ordinal
        .checked_add(1)
        .ok_or(DivisionV2Error::SizeOverflow)?;
    let token = match cursor.preflight(GrantRequest {
        event: division_event_at(cursor, expected, Some(block)),
        next_pending: next_pending(next_ordinal),
        work: 1,
        results: 0,
        projection: 0,
        sizes: Vec::new(),
    }) {
        PreflightOutcome::Ready(token) => token,
        PreflightOutcome::Stopped(stop) => return Err(DivisionV2Error::Preflight(stop)),
    };
    match cursor.commit(token) {
        AdmissionResult::Granted(_) => Ok(()),
        stopped => Err(DivisionV2Error::Admission(stopped)),
    }
}

fn division_sizes_token(
    cursor: &mut Cursor<'_>,
    expected: EventKind,
    sizes: Vec<SizeIncrement>,
    next_pending: EventDescriptor,
) -> Result<crate::accounting_v2::PreflightToken, DivisionV2Error> {
    match cursor.preflight(GrantRequest {
        event: division_event_at(cursor, expected, None),
        next_pending,
        work: 0,
        results: 0,
        projection: 0,
        sizes,
    }) {
        PreflightOutcome::Ready(token) => Ok(token),
        PreflightOutcome::Stopped(stop) => Err(DivisionV2Error::Preflight(stop)),
    }
}

fn division_commit(
    cursor: &mut Cursor<'_>,
    token: crate::accounting_v2::PreflightToken,
) -> Result<(), DivisionV2Error> {
    match cursor.commit(token) {
        AdmissionResult::Granted(_) => Ok(()),
        stopped => Err(DivisionV2Error::Admission(stopped)),
    }
}

/// Evaluate one division member under the caller's shared accounting cursor.
/// Size preflight precedes ordered capacity and compute blocks; the bounded
/// reference kernel runs only after all bulk grants, then domain S and result R
/// are admitted before exposing the selected integer.
#[implements("FR-396-AC-11", "FR-418-AC-2", "FR-418-AC-9")]
#[doc(hidden)]
pub fn evaluate_integer_division_v2(
    profile: DivisionProfile,
    member: DivisionMember,
    dividend: &Integer,
    divisor: &Integer,
    domain: &IntegerDomain,
    cursor: &mut Cursor<'_>,
    mut next_pending: impl FnMut(u64) -> EventDescriptor,
) -> Result<Integer, DivisionV2Error> {
    evaluate_integer_division_member_v2(
        profile,
        member,
        dividend,
        divisor,
        domain,
        false,
        cursor,
        &mut next_pending,
    )
}

/// Evaluate the Euclidean remainder under the caller's shared accounting cursor.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
#[doc(hidden)]
pub fn evaluate_integer_modulo_v2(
    dividend: &Integer,
    divisor: &Integer,
    domain: &IntegerDomain,
    cursor: &mut Cursor<'_>,
    mut next_pending: impl FnMut(u64) -> EventDescriptor,
) -> Result<Integer, DivisionV2Error> {
    evaluate_integer_division_member_v2(
        DivisionProfile::Euclidean,
        DivisionMember::Remainder,
        dividend,
        divisor,
        domain,
        true,
        cursor,
        &mut next_pending,
    )
}

/// The size-derived grants of one integer division: the operand size gate
/// and the capacity and compute blocks, none when the operands are ordinary.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct DivisionPlan {
    pub(crate) bits: u64,
    pub(crate) bulk: bool,
    pub(crate) capacity_blocks: u64,
    pub(crate) compute_blocks: u64,
}

pub(crate) fn division_plan(
    dividend: &Integer,
    divisor: &Integer,
) -> Result<DivisionPlan, DivisionV2Error> {
    if divisor.is_zero() {
        return Err(DivisionV2Error::Undefined(Undefined::DivisionByZero));
    }
    let bits = dividend.magnitude_bits().max(divisor.magnitude_bits());
    let limbs =
        usize::try_from(bits.div_ceil(32).max(1)).map_err(|_| DivisionV2Error::SizeOverflow)?;
    let digits = limbs.div_ceil(2);
    let compute = u64::try_from(digits)
        .map_err(|_| DivisionV2Error::SizeOverflow)?
        .checked_mul(
            u64::try_from(digits)
                .map_err(|_| DivisionV2Error::SizeOverflow)?
                .checked_mul(2)
                .and_then(|value| value.checked_add(4))
                .ok_or(DivisionV2Error::SizeOverflow)?,
        )
        .and_then(|value| value.checked_add(u64::try_from(limbs).ok()?.checked_mul(36)?))
        .and_then(|value| value.checked_add(64))
        .ok_or(DivisionV2Error::SizeOverflow)?;
    let capacity = u64::try_from(digits)
        .map_err(|_| DivisionV2Error::SizeOverflow)?
        .checked_mul(16)
        .and_then(|value| value.checked_add(u64::try_from(limbs).ok()?.checked_mul(8)?))
        .and_then(|value| value.checked_add(24))
        .ok_or(DivisionV2Error::SizeOverflow)?;
    let bulk = compute > 256 || capacity > 512;
    let capacity_blocks = if capacity > 512 {
        capacity.div_ceil(512)
    } else {
        0
    };
    let compute_blocks = compute.div_ceil(256);

    Ok(DivisionPlan {
        bits,
        bulk,
        capacity_blocks,
        compute_blocks,
    })
}

fn evaluate_integer_division_member_v2(
    profile: DivisionProfile,
    member: DivisionMember,
    dividend: &Integer,
    divisor: &Integer,
    domain: &IntegerDomain,
    modulo: bool,
    cursor: &mut Cursor<'_>,
    next_pending: &mut impl FnMut(u64) -> EventDescriptor,
) -> Result<Integer, DivisionV2Error> {
    let exposed = evaluate_integer_division_member_unretained_v2(
        profile,
        member,
        dividend,
        divisor,
        domain,
        modulo,
        cursor,
        next_pending,
        &mut Unlimited,
    )?;
    let result_ordinal = cursor
        .pending()
        .stream_ordinal
        .checked_add(1)
        .ok_or(DivisionV2Error::SizeOverflow)?;
    let result_token = match cursor.preflight(GrantRequest {
        event: division_event_at(cursor, EventKind::ResultRetention, None),
        next_pending: next_pending(result_ordinal),
        work: 0,
        results: 1,
        projection: 0,
        sizes: Vec::new(),
    }) {
        PreflightOutcome::Ready(token) => token,
        PreflightOutcome::Stopped(stop) => return Err(DivisionV2Error::Preflight(stop)),
    };
    division_commit(cursor, result_token)?;
    Ok(exposed)
}

/// Every grant of one division member up to and including its domain S, with
/// no result retention. `next_pending(n)` names the event of stream ordinal
/// `n` after each grant; the last call, for the ordinal after the domain S,
/// names the owner's continuation.
pub(crate) fn evaluate_integer_division_member_unretained_v2(
    profile: DivisionProfile,
    member: DivisionMember,
    dividend: &Integer,
    divisor: &Integer,
    domain: &IntegerDomain,
    modulo: bool,
    cursor: &mut Cursor<'_>,
    next_pending: &mut impl FnMut(u64) -> EventDescriptor,
    reservation: &mut dyn Reservation,
) -> Result<Integer, DivisionV2Error> {
    let (quotient, remainder) = run_integer_division_unretained_v2(
        profile,
        dividend,
        divisor,
        cursor,
        next_pending,
        &mut *reservation,
    )?;
    let exposed = if member == DivisionMember::Quotient {
        quotient
    } else {
        remainder
    };
    admit_division_member_domain(
        member,
        &exposed,
        domain,
        modulo,
        cursor,
        next_pending,
        reservation,
    )?;
    Ok(exposed)
}

/// Every grant of one division exposing both members: the grants of one
/// member's division, then a second domain S for the remainder.
pub(crate) fn evaluate_integer_division_pair_unretained_v2(
    profile: DivisionProfile,
    dividend: &Integer,
    divisor: &Integer,
    domain: &IntegerDomain,
    cursor: &mut Cursor<'_>,
    next_pending: &mut impl FnMut(u64) -> EventDescriptor,
    reservation: &mut dyn Reservation,
) -> Result<(Integer, Integer), DivisionV2Error> {
    let (quotient, remainder) = run_integer_division_unretained_v2(
        profile,
        dividend,
        divisor,
        cursor,
        next_pending,
        &mut *reservation,
    )?;
    for (member, exposed) in [
        (DivisionMember::Quotient, &quotient),
        (DivisionMember::Remainder, &remainder),
    ] {
        admit_division_member_domain(
            member,
            exposed,
            domain,
            false,
            cursor,
            next_pending,
            &mut *reservation,
        )?;
    }
    Ok((quotient, remainder))
}

/// The size gate, the bulk grants and the exact kernel of one division, with
/// the quotient and remainder both produced and no domain check.
fn run_integer_division_unretained_v2(
    profile: DivisionProfile,
    dividend: &Integer,
    divisor: &Integer,
    cursor: &mut Cursor<'_>,
    next_pending: &mut impl FnMut(u64) -> EventDescriptor,
    reservation: &mut dyn Reservation,
) -> Result<(Integer, Integer), DivisionV2Error> {
    let DivisionPlan {
        bits,
        bulk,
        capacity_blocks,
        compute_blocks,
    } = division_plan(dividend, divisor)?;
    let first_next_kind = if bulk && capacity_blocks > 0 {
        EventKind::BulkCapacity(BulkPhase::IntegerDivisionCapacity)
    } else if bulk {
        EventKind::BulkCompute(BulkPhase::IntegerDivision)
    } else {
        EventKind::ScalarSize
    };
    let first_next_block = if bulk { Some(0) } else { None };
    let ordinal = cursor
        .pending()
        .stream_ordinal
        .checked_add(1)
        .ok_or(DivisionV2Error::SizeOverflow)?;
    let input_token = division_sizes_token(
        cursor,
        EventKind::ScalarSize,
        alloc::vec![
            SizeIncrement {
                kind: LimitKind::IntegerBits,
                amount: bits,
            },
            SizeIncrement {
                kind: LimitKind::ValueOccurrences,
                amount: 2,
            },
        ],
        next_pending(ordinal),
    )?;
    division_commit(cursor, input_token)?;

    if bulk {
        for block in 0..capacity_blocks {
            let next = if block + 1 < capacity_blocks {
                (
                    EventKind::BulkCapacity(BulkPhase::IntegerDivisionCapacity),
                    Some(block + 1),
                )
            } else {
                (EventKind::BulkCompute(BulkPhase::IntegerDivision), Some(0))
            };
            grant_division_block(
                cursor,
                EventKind::BulkCapacity(BulkPhase::IntegerDivisionCapacity),
                block,
                |ordinal| {
                    let descriptor = next_pending(ordinal);
                    debug_assert_eq!(descriptor.kind, next.0);
                    debug_assert_eq!(descriptor.phase_block, next.1);
                    descriptor
                },
            )?;
        }
        for block in 0..compute_blocks {
            let next = if block + 1 < compute_blocks {
                (
                    EventKind::BulkCompute(BulkPhase::IntegerDivision),
                    Some(block + 1),
                )
            } else {
                (EventKind::ScalarSize, None)
            };
            grant_division_block(
                cursor,
                EventKind::BulkCompute(BulkPhase::IntegerDivision),
                block,
                |ordinal| {
                    let descriptor = next_pending(ordinal);
                    debug_assert_eq!(descriptor.kind, next.0);
                    debug_assert_eq!(descriptor.phase_block, next.1);
                    descriptor
                },
            )?;
        }
    } else {
        debug_assert_eq!(first_next_kind, EventKind::ScalarSize);
        debug_assert_eq!(first_next_block, None);
    }
    if cursor.observe_cancellation().is_some() {
        return Err(DivisionV2Error::CancellationObserved);
    }

    let nonzero = NonZeroInteger::try_from(divisor)
        .map_err(|_| DivisionV2Error::Undefined(Undefined::DivisionByZero))?;
    let mut reservation = V2PhysicalReservation {
        cursor,
        inner: reservation,
        since_poll: 0,
        cancelled: false,
    };
    let (mut quotient, mut remainder) = dividend
        .div_mod_floor_reserved(nonzero, &mut reservation)
        .map_err(|error| match error {
            crate::integer::IntegerReserveError::Denied if reservation.cancelled => {
                DivisionV2Error::CancellationObserved
            }
            other => DivisionV2Error::PhysicalInteger(other),
        })?;
    reservation
        .mechanical_work(1)
        .map_err(|_| DivisionV2Error::CancellationObserved)?;
    let adjust = match profile {
        DivisionProfile::Floor => false,
        DivisionProfile::Truncating => {
            dividend.is_negative() != divisor.is_negative() && !remainder.is_zero()
        }
        DivisionProfile::Euclidean => remainder.is_negative(),
    };
    if adjust {
        quotient = quotient
            .add_reserved(&Integer::one(), &mut reservation)
            .map_err(|error| match error {
                crate::integer::IntegerReserveError::Denied if reservation.cancelled => {
                    DivisionV2Error::CancellationObserved
                }
                other => DivisionV2Error::PhysicalInteger(other),
            })?;
        remainder =
            remainder
                .sub_reserved(divisor, &mut reservation)
                .map_err(|error| match error {
                    crate::integer::IntegerReserveError::Denied if reservation.cancelled => {
                        DivisionV2Error::CancellationObserved
                    }
                    other => DivisionV2Error::PhysicalInteger(other),
                })?;
    }
    drop(reservation);
    Ok((quotient, remainder))
}

/// Admit the domain S of one exposed member and check it against `domain`.
/// A violation is refused with the grant uncommitted.
fn admit_division_member_domain(
    member: DivisionMember,
    exposed: &Integer,
    domain: &IntegerDomain,
    modulo: bool,
    cursor: &mut Cursor<'_>,
    next_pending: &mut impl FnMut(u64) -> EventDescriptor,
    reservation: &mut dyn Reservation,
) -> Result<(), DivisionV2Error> {
    let domain_ordinal = cursor
        .pending()
        .stream_ordinal
        .checked_add(1)
        .ok_or(DivisionV2Error::SizeOverflow)?;
    let domain_token = division_sizes_token(
        cursor,
        EventKind::ScalarSize,
        alloc::vec![SizeIncrement {
            kind: LimitKind::ValueOccurrences,
            amount: 3,
        }],
        next_pending(domain_ordinal),
    )?;
    if !domain.contains(exposed) {
        let refusal = match domain {
            IntegerDomain::Bounded(interval) => {
                let mut forward = |request| forward_funding_request(&mut *reservation, request);
                let target = interval.refusal_target_with_funding(&mut forward).map_err(
                    |error| match error {
                        crate::identity_copy::IdentityCopyError::Policy(ReservationDenied) => {
                            DivisionV2Error::PhysicalInteger(
                                crate::integer::IntegerReserveError::Denied,
                            )
                        }
                        crate::identity_copy::IdentityCopyError::Allocation { requested } => {
                            DivisionV2Error::PhysicalValue(
                                crate::identity_copy::IdentityCopyError::Allocation { requested },
                            )
                        }
                        crate::identity_copy::IdentityCopyError::Capacity { requested } => {
                            DivisionV2Error::PhysicalValue(
                                crate::identity_copy::IdentityCopyError::Capacity { requested },
                            )
                        }
                    },
                )?;
                if modulo {
                    Refusal::ModuloOutOfDomain { domain: target }
                } else {
                    Refusal::DivisionOutOfDomain {
                        domain: target,
                        member,
                    }
                }
            }
            IntegerDomain::Mathematical => Refusal::CheckedInvariant {
                cause: crate::CheckedInvariantCause::BoundedDivisionExpected,
            },
        };
        return Err(DivisionV2Error::Refused(refusal));
    }
    division_commit(cursor, domain_token)?;
    Ok(())
}

pub(crate) struct V2PhysicalReservation<'a, 'b> {
    pub(crate) cursor: &'a mut Cursor<'b>,
    /// The caller's reservation, shown every request before it takes effect.
    pub(crate) inner: &'a mut dyn Reservation,
    pub(crate) since_poll: u64,
    pub(crate) cancelled: bool,
}

impl V2PhysicalReservation<'_, '_> {
    fn poll(&mut self) -> Result<(), crate::reservation::ReservationDenied> {
        if self.cursor.observe_cancellation().is_some() {
            self.cancelled = true;
            Err(crate::reservation::ReservationDenied)
        } else {
            Ok(())
        }
    }
}

impl crate::reservation::Reservation for V2PhysicalReservation<'_, '_> {
    fn reserve(&mut self, bytes: usize) -> Result<(), crate::reservation::ReservationDenied> {
        self.inner.reserve(bytes)
    }

    fn initialize_integer(
        &mut self,
        previous_limbs32: usize,
        initialized_limbs32: usize,
    ) -> Result<(), crate::reservation::ReservationDenied> {
        self.inner
            .initialize_integer(previous_limbs32, initialized_limbs32)
    }

    fn initialize_payload(
        &mut self,
        retention: crate::ValueRetention,
        initialized_bytes: usize,
    ) -> Result<(), crate::reservation::ReservationDenied> {
        self.inner.initialize_payload(retention, initialized_bytes)
    }

    fn mechanical_work(&mut self, units: u64) -> Result<(), crate::reservation::ReservationDenied> {
        self.inner.mechanical_work(units)?;
        let mut remaining = units;
        while remaining > 0 {
            let until_poll = 256 - self.since_poll;
            let consumed = remaining.min(until_poll);
            self.since_poll += consumed;
            remaining -= consumed;
            if self.since_poll == 256 {
                self.poll()?;
                self.since_poll = 0;
            }
        }
        Ok(())
    }
}

/// Apply a Boolean connective under the session accounting cursor.
/// The enclosing span pays ordinary Boolean work; this commits only result
/// retention and performs no routine W debit.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
#[doc(hidden)]
pub fn evaluate_boolean_v2(
    connective: BooleanConnective,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
) -> Result<bool, IntegerV2Error> {
    let result = match connective {
        BooleanConnective::And(left, right) => left && right,
        BooleanConnective::Or(left, right) => left || right,
        BooleanConnective::Implies(left, right) => !left || right,
        BooleanConnective::Not(operand) => !operand,
    };
    commit_v2_result_retention(cursor, next_pending, 1, Vec::new())?;
    Ok(result)
}

/// Evaluate a checked-native integer operation under the session accounting
/// cursor. The caller supplies the fixed continuation descriptor. Unsupported
/// native widths are handed to the operation's size-derived reference path.
#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
#[doc(hidden)]
pub fn evaluate_integer_arithmetic_native_v2(
    operation: IntegerArithmetic<'_>,
    bound: Option<&IntegerInterval>,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
) -> Result<Integer, IntegerV2Error> {
    let native_inputs = match operation {
        IntegerArithmetic::Add(left, right)
        | IntegerArithmetic::Subtract(left, right)
        | IntegerArithmetic::Multiply(left, right) => left.native().zip(right.native()),
        IntegerArithmetic::Negate(value) => value.native().map(|value| (value, 0)),
    }
    .ok_or(IntegerV2Error::NativeFallbackRequired)?;
    let input_bits = match operation {
        IntegerArithmetic::Add(left, right)
        | IntegerArithmetic::Subtract(left, right)
        | IntegerArithmetic::Multiply(left, right) => {
            left.magnitude_bits().max(right.magnitude_bits())
        }
        IntegerArithmetic::Negate(value) => value.magnitude_bits(),
    };
    let arithmetic_bits = integer_arithmetic_size(operation).ok_or(IntegerV2Error::SizeOverflow)?;
    let token = preflight_v2_result_retention(
        cursor,
        next_pending,
        ARITHMETIC_RESULTS,
        alloc::vec![SizeIncrement {
            kind: LimitKind::IntegerBits,
            amount: input_bits.max(arithmetic_bits),
        }],
    )?;
    let result = match operation {
        IntegerArithmetic::Add(_, _) => native_inputs.0.checked_add(native_inputs.1),
        IntegerArithmetic::Subtract(_, _) => native_inputs.0.checked_sub(native_inputs.1),
        IntegerArithmetic::Multiply(_, _) => native_inputs.0.checked_mul(native_inputs.1),
        IntegerArithmetic::Negate(_) => native_inputs.0.checked_neg(),
    }
    .map(Integer::from)
    .ok_or(IntegerV2Error::NativeFallbackRequired)?;
    if bound.is_some_and(|domain| !domain.contains(&result)) {
        return Err(IntegerV2Error::DomainRefused);
    }
    match cursor.commit(token) {
        AdmissionResult::Granted(_) => {}
        stopped => return Err(IntegerV2Error::Admission(stopped)),
    }
    Ok(result)
}

/// Compare checked-native integer operands under the session accounting
/// cursor. The enclosing span pays ordinary comparison work; this commits
/// input size and result retention without a routine W debit.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
#[doc(hidden)]
pub fn evaluate_integer_ordering_native_v2(
    operator: OrderingOperator,
    left: &Integer,
    right: &Integer,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
) -> Result<bool, IntegerV2Error> {
    let left_native = left
        .native()
        .ok_or(IntegerV2Error::NativeFallbackRequired)?;
    let right_native = right
        .native()
        .ok_or(IntegerV2Error::NativeFallbackRequired)?;
    let token = preflight_v2_result_retention(
        cursor,
        next_pending,
        1,
        alloc::vec![SizeIncrement {
            kind: LimitKind::IntegerBits,
            amount: left.magnitude_bits().max(right.magnitude_bits()),
        }],
    )?;
    let result = operator.holds(left_native.cmp(&right_native));
    match cursor.commit(token) {
        AdmissionResult::Granted(_) => {}
        stopped => return Err(IntegerV2Error::Admission(stopped)),
    }
    Ok(result)
}

/// Add or subtract exact integers through the caller's accounting cursor.
/// Ordinary inputs use the enclosing span only; oversized inputs receive
/// capacity and compute grants from the shared STD-794 schedule before the
/// reserved reference kernel starts.
#[implements("FR-396-AC-2", "FR-396-AC-9", "FR-418-AC-2", "FR-418-AC-9")]
#[doc(hidden)]
pub fn evaluate_integer_add_subtract_v2(
    left: &Integer,
    right: &Integer,
    subtract: bool,
    bound: Option<&IntegerInterval>,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
) -> Result<Integer, IntegerV2Error> {
    let operation = if subtract {
        IntegerArithmetic::Subtract(left, right)
    } else {
        IntegerArithmetic::Add(left, right)
    };
    evaluate_integer_linear_v2(operation, bound, cursor, next_pending)
}

/// Negate an exact integer through the caller's accounting cursor. Ordinary
/// and bulk operands use the add/subtract capacity and compute schedule, since
/// negation is subtraction from zero over the operand's limbs; the semantic
/// size is the operand's own bit count.
#[implements("FR-418-AC-2")]
#[doc(hidden)]
pub fn evaluate_integer_negate_v2(
    operand: &Integer,
    bound: Option<&IntegerInterval>,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
) -> Result<Integer, IntegerV2Error> {
    evaluate_integer_linear_v2(
        IntegerArithmetic::Negate(operand),
        bound,
        cursor,
        next_pending,
    )
}

/// Evaluate one `Add`, `Subtract`, `Multiply` or `Negate` through the cursor.
///
/// Checked-native operands whose result fits take the no-W size-gated path.
/// Otherwise add, subtract and negate follow the shared capacity/compute
/// schedule. Multiply issues no routine W when its envelope is ordinary
/// (at most 256 updates and 512 bytes) and otherwise follows the phased
/// capacity, initialization, cross-product and finish schedule. Every path
/// gates the semantic size before any work, checks `bound` before the one
/// result-retention grant, and ends at `next_pending`. The pending event is
/// the caller's for ordinary operands and the first capacity block of the
/// path's own schedule for bulk operands.
#[implements("FR-418-AC-2", "FR-418-AC-4")]
#[doc(hidden)]
pub fn evaluate_integer_arithmetic_v2(
    operation: IntegerArithmetic<'_>,
    bound: Option<&IntegerInterval>,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
) -> Result<Integer, IntegerV2Error> {
    match evaluate_integer_arithmetic_native_v2(operation, bound, cursor, next_pending.clone()) {
        Err(IntegerV2Error::NativeFallbackRequired) => {}
        decided => return decided,
    }
    match operation {
        IntegerArithmetic::Multiply(left, right) => {
            evaluate_integer_multiply_retained_v2(left, right, bound, cursor, next_pending)
        }
        linear => evaluate_integer_linear_v2(linear, bound, cursor, next_pending),
    }
}

/// Multiply under an enclosing span: the size-derived S gate precedes all
/// work, an ordinary envelope pays no W, a bulk envelope pays the multiply
/// phase blocks, and one result-retention grant ends at `next_pending`.
fn evaluate_integer_multiply_retained_v2(
    left: &Integer,
    right: &Integer,
    bound: Option<&IntegerInterval>,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
) -> Result<Integer, IntegerV2Error> {
    let operation = IntegerArithmetic::Multiply(left, right);
    let arithmetic_bits = integer_arithmetic_size(operation).ok_or(IntegerV2Error::SizeOverflow)?;
    let sizes = alloc::vec![SizeIncrement {
        kind: LimitKind::IntegerBits,
        amount: left
            .magnitude_bits()
            .max(right.magnitude_bits())
            .max(arithmetic_bits),
    }];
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
    let envelope = n
        .checked_mul(m)
        .and_then(|cross| cross.checked_add(digits.checked_mul(2)?))
        .ok_or(IntegerV2Error::SizeOverflow)?;
    let bytes = digits
        .checked_mul(core::mem::size_of::<u32>())
        .ok_or(IntegerV2Error::SizeOverflow)?;
    let bulk = envelope > 256 || bytes > 512;
    let token = if bulk {
        None
    } else {
        Some(preflight_v2_result_retention(
            cursor,
            next_pending.clone(),
            ARITHMETIC_RESULTS,
            sizes.clone(),
        )?)
    };
    let product = multiply_schedule(
        left,
        right,
        cursor,
        &MultiplyEntry::Retained { sizes },
        256,
        || {},
        |digits| {
            let mut output = Vec::new();
            output.try_reserve_exact(digits).map_err(|_| ())?;
            Ok(output)
        },
    )?;
    if bound.is_some_and(|domain| !domain.contains(&product)) {
        return Err(IntegerV2Error::DomainRefused);
    }
    match token {
        Some(token) => match cursor.commit(token) {
            AdmissionResult::Granted(_) => {}
            stopped => return Err(IntegerV2Error::Admission(stopped)),
        },
        None => commit_v2_result_retention(cursor, next_pending, ARITHMETIC_RESULTS, Vec::new())?,
    }
    Ok(product)
}

fn evaluate_integer_linear_v2(
    operation: IntegerArithmetic<'_>,
    bound: Option<&IntegerInterval>,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
) -> Result<Integer, IntegerV2Error> {
    let zero = Integer::zero();
    let (left, right, subtract) = match operation {
        IntegerArithmetic::Add(left, right) => (left, right, false),
        IntegerArithmetic::Subtract(left, right) => (left, right, true),
        IntegerArithmetic::Negate(operand) => (&zero, operand, true),
        IntegerArithmetic::Multiply(..) => return Err(IntegerV2Error::NativeFallbackRequired),
    };
    let bits = left.magnitude_bits().max(right.magnitude_bits());
    let size = integer_arithmetic_size(operation).ok_or(IntegerV2Error::SizeOverflow)?;
    let limbs = usize::try_from(bits)
        .map_err(|_| IntegerV2Error::SizeOverflow)?
        .div_ceil(32)
        .max(1);
    let capacity_limbs = limbs.checked_add(1).ok_or(IntegerV2Error::SizeOverflow)?;
    let capacity_bytes = capacity_limbs
        .checked_mul(core::mem::size_of::<u32>())
        .ok_or(IntegerV2Error::SizeOverflow)?;
    let envelope = u64::try_from(limbs)
        .ok()
        .and_then(|limbs| limbs.checked_mul(5))
        .and_then(|work| work.checked_add(6))
        .ok_or(IntegerV2Error::SizeOverflow)?;
    let bulk = envelope > 256 || capacity_bytes > 512;

    let sizes = alloc::vec![SizeIncrement {
        kind: LimitKind::IntegerBits,
        amount: size,
    }];
    let result_token = if bulk {
        let capacity_blocks = u64::try_from(capacity_bytes)
            .map_err(|_| IntegerV2Error::SizeOverflow)?
            .div_ceil(512);
        let compute_blocks = envelope.div_ceil(256);
        for block in 0..capacity_blocks {
            let (next_kind, next_block) = if block + 1 < capacity_blocks {
                (
                    EventKind::BulkCapacity(BulkPhase::IntegerArithmeticCapacity),
                    Some(block + 1),
                )
            } else {
                (
                    EventKind::BulkCompute(BulkPhase::IntegerArithmeticCompute),
                    Some(0),
                )
            };
            grant_v2_bulk_block(
                cursor,
                EventKind::BulkCapacity(BulkPhase::IntegerArithmeticCapacity),
                block,
                next_kind,
                next_block,
                if block == 0 {
                    sizes.clone()
                } else {
                    Vec::new()
                },
            )?;
        }
        for block in 0..compute_blocks {
            let (next_kind, next_block) = if block + 1 < compute_blocks {
                (
                    EventKind::BulkCompute(BulkPhase::IntegerArithmeticCompute),
                    Some(block + 1),
                )
            } else {
                (EventKind::ResultRetention, None)
            };
            grant_v2_bulk_block(
                cursor,
                EventKind::BulkCompute(BulkPhase::IntegerArithmeticCompute),
                block,
                next_kind,
                next_block,
                Vec::new(),
            )?;
        }
        None
    } else {
        Some(preflight_v2_result_retention(
            cursor,
            next_pending.clone(),
            ARITHMETIC_RESULTS,
            sizes,
        )?)
    };

    if cursor.observe_cancellation().is_some() {
        return Err(IntegerV2Error::CancellationObserved);
    }
    let mut reservation = V2PhysicalReservation {
        cursor,
        inner: &mut Unlimited,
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
    let result = result.map_err(IntegerV2Error::Kernel)?;
    if bound.is_some_and(|domain| !domain.contains(&result)) {
        return Err(IntegerV2Error::DomainRefused);
    }
    if let Some(token) = result_token {
        match reservation.cursor.commit(token) {
            AdmissionResult::Granted(_) => {}
            stopped => return Err(IntegerV2Error::Admission(stopped)),
        }
    } else {
        commit_v2_result_retention(
            reservation.cursor,
            next_pending,
            ARITHMETIC_RESULTS,
            Vec::new(),
        )?;
    }
    Ok(result)
}

/// Compare arbitrary exact integers through the caller's accounting cursor.
/// The enclosing span pays ordinary work; operands above the reference
/// threshold receive ordered comparison blocks before traversal.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
#[doc(hidden)]
pub fn evaluate_integer_ordering_v2(
    operator: OrderingOperator,
    left: &Integer,
    right: &Integer,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
) -> Result<bool, IntegerV2Error> {
    let bits = left.magnitude_bits().max(right.magnitude_bits());
    let limbs = usize::try_from(bits)
        .map_err(|_| IntegerV2Error::SizeOverflow)?
        .div_ceil(32)
        .max(1);
    let updates = u64::try_from(limbs)
        .ok()
        .and_then(|limbs| limbs.checked_add(1))
        .ok_or(IntegerV2Error::SizeOverflow)?;
    let bulk = updates > 256;
    let sizes = alloc::vec![SizeIncrement {
        kind: LimitKind::IntegerBits,
        amount: bits,
    }];
    if bulk {
        let blocks = updates.div_ceil(256);
        for block in 0..blocks {
            let next = if block + 1 < blocks {
                (
                    EventKind::BulkCompute(BulkPhase::IntegerComparison),
                    Some(block + 1),
                )
            } else {
                (EventKind::ResultRetention, None)
            };
            grant_v2_bulk_block(
                cursor,
                EventKind::BulkCompute(BulkPhase::IntegerComparison),
                block,
                next.0,
                next.1,
                if block == 0 {
                    sizes.clone()
                } else {
                    Vec::new()
                },
            )?;
        }
        if cursor.observe_cancellation().is_some() {
            return Err(IntegerV2Error::CancellationObserved);
        }
        let mut observed = 0_u64;
        let mut cancelled = false;
        let mut before = |request| match request {
            crate::ValueFundingRequest::Work { units } => {
                let mut remaining = units;
                while remaining > 0 {
                    let take = remaining.min(256 - observed);
                    observed += take;
                    remaining -= take;
                    if observed == 256 {
                        if cursor.observe_cancellation().is_some() {
                            cancelled = true;
                            return Err(());
                        }
                        observed = 0;
                    }
                }
                Ok(())
            }
            _ => Ok(()),
        };
        let ordering = left.compare_with_funding(right, &mut before);
        drop(before);
        if cancelled {
            return Err(IntegerV2Error::CancellationObserved);
        }
        let ordering = ordering.map_err(|_| IntegerV2Error::CancellationObserved)?;
        commit_v2_result_retention(cursor, next_pending, 1, Vec::new())?;
        Ok(operator.holds(ordering))
    } else {
        let token = preflight_v2_result_retention(cursor, next_pending, 1, sizes)?;
        let ordering = left.cmp(right);
        match cursor.commit(token) {
            AdmissionResult::Granted(_) => Ok(operator.holds(ordering)),
            stopped => Err(IntegerV2Error::Admission(stopped)),
        }
    }
}

/// Evaluate an integer product through the caller's accounting cursor.
///
/// The caller provides the shared cursor and checked operator location. The
/// Meter entrypoint remains temporarily available to unmigrated consumers.
#[doc(hidden)]
pub fn evaluate_integer_multiply_v2(
    left: &Integer,
    right: &Integer,
    cursor: &mut Cursor<'_>,
    location: &Location,
) -> Result<Integer, IntegerV2Error> {
    evaluate_integer_multiply_v2_with_chunk_width(left, right, cursor, location, 256)
}

fn evaluate_integer_multiply_v2_with_chunk_width(
    left: &Integer,
    right: &Integer,
    cursor: &mut Cursor<'_>,
    location: &Location,
    physical_chunk_width: usize,
) -> Result<Integer, IntegerV2Error> {
    evaluate_integer_multiply_v2_with_allocator(
        left,
        right,
        cursor,
        location,
        physical_chunk_width,
        || {},
        |digits| {
            let mut output = Vec::new();
            output.try_reserve_exact(digits).map_err(|_| ())?;
            Ok(output)
        },
    )
}

fn evaluate_integer_multiply_v2_with_allocator(
    left: &Integer,
    right: &Integer,
    cursor: &mut Cursor<'_>,
    location: &Location,
    physical_chunk_width: usize,
    after_capacity_grants: impl FnOnce(),
    allocate: impl FnOnce(usize) -> Result<Vec<u32>, ()>,
) -> Result<Integer, IntegerV2Error> {
    multiply_schedule(
        left,
        right,
        cursor,
        &MultiplyEntry::Span(location),
        physical_chunk_width,
        after_capacity_grants,
        allocate,
    )
}

/// How a multiply schedule enters and leaves the cursor.
enum MultiplyEntry<'a> {
    /// The pinned operator schedule: one W-paying span grant at the checked
    /// location, bulk phases after it, ending at the settlement span.
    Span(&'a Location),
    /// An ordinary operation under an enclosing span. Bulk phases start at the
    /// pending capacity block, carry `sizes` on that first grant and end at a
    /// result-retention event; ordinary sizes issue no grant here.
    Retained { sizes: Vec<SizeIncrement> },
}

impl MultiplyEntry<'_> {
    fn tail(&self) -> EventKind {
        match self {
            Self::Span(_) => EventKind::Span,
            Self::Retained { .. } => EventKind::ResultRetention,
        }
    }
}

fn multiply_step(
    cursor: &mut Cursor<'_>,
    entry: &MultiplyEntry<'_>,
    kind: EventKind,
    phase_block: Option<usize>,
    next_kind: EventKind,
    next_phase_block: Option<usize>,
    settlement: bool,
) -> Result<(), IntegerV2Error> {
    match entry {
        MultiplyEntry::Span(location) => grant_v2_multiply_event(
            cursor,
            location,
            kind,
            phase_block,
            next_kind,
            next_phase_block,
            settlement,
        ),
        MultiplyEntry::Retained { sizes } => {
            let block = phase_block.map_or(0, |block| block as u64);
            let first = kind == EventKind::BulkCapacity(BulkPhase::MultiplyCapacity) && block == 0;
            grant_v2_bulk_block(
                cursor,
                kind,
                block,
                next_kind,
                next_phase_block.map(|block| block as u64),
                if first { sizes.clone() } else { Vec::new() },
            )
        }
    }
}

fn multiply_schedule(
    left: &Integer,
    right: &Integer,
    cursor: &mut Cursor<'_>,
    entry: &MultiplyEntry<'_>,
    physical_chunk_width: usize,
    after_capacity_grants: impl FnOnce(),
    allocate: impl FnOnce(usize) -> Result<Vec<u32>, ()>,
) -> Result<Integer, IntegerV2Error> {
    let tail = entry.tail();
    macro_rules! grant_or_return {
        ($grant:expr) => {
            match $grant {
                Ok(()) => {}
                Err(error) => return Err(error),
            }
        };
    }

    if !(1..=256).contains(&physical_chunk_width) {
        return Err(IntegerV2Error::InvalidPhysicalChunkWidth);
    }

    // Zero has one canonical u32 digit for the reference schedule.
    let left_bits =
        usize::try_from(left.magnitude_bits()).map_err(|_| IntegerV2Error::SizeOverflow)?;
    let right_bits =
        usize::try_from(right.magnitude_bits()).map_err(|_| IntegerV2Error::SizeOverflow)?;
    let n = left_bits.div_ceil(32).max(1);
    let m = right_bits.div_ceil(32).max(1);
    let a = n
        .checked_add(m)
        .and_then(|sum| sum.checked_add(1))
        .ok_or(IntegerV2Error::SizeOverflow)?;
    let cross_updates = n.checked_mul(m).ok_or(IntegerV2Error::SizeOverflow)?;
    let envelope = a
        .checked_mul(2)
        .and_then(|ends| ends.checked_add(cross_updates))
        .ok_or(IntegerV2Error::SizeOverflow)?;
    let capacity_bytes = a
        .checked_mul(core::mem::size_of::<u32>())
        .ok_or(IntegerV2Error::SizeOverflow)?;
    let bulk = envelope > 256 || capacity_bytes > 512;
    let capacity_blocks = capacity_bytes.div_ceil(512);
    let init_blocks = a.div_ceil(256);
    let cross_blocks = cross_updates.div_ceil(256);
    let finish_blocks = a.div_ceil(256);

    if matches!(entry, MultiplyEntry::Span(_)) {
        grant_or_return!(multiply_step(
            cursor,
            entry,
            EventKind::Span,
            None,
            if bulk && capacity_blocks > 0 {
                EventKind::BulkCapacity(BulkPhase::MultiplyCapacity)
            } else if bulk {
                EventKind::BulkCompute(BulkPhase::MultiplyInitialization)
            } else {
                EventKind::Span
            },
            bulk.then_some(0),
            !bulk,
        ));
    }

    if bulk {
        for block in 0..capacity_blocks {
            let next = if block + 1 < capacity_blocks {
                EventKind::BulkCapacity(BulkPhase::MultiplyCapacity)
            } else {
                EventKind::BulkCompute(BulkPhase::MultiplyInitialization)
            };
            let next_block = (block + 1 < capacity_blocks)
                .then_some(block + 1)
                .or(Some(0));
            grant_or_return!(multiply_step(
                cursor,
                entry,
                EventKind::BulkCapacity(BulkPhase::MultiplyCapacity),
                Some(block),
                next,
                next_block,
                false,
            ));
        }
    }

    // Capacity is fully paid, but the value buffer has not been requested yet.
    // If cancellation arrived during the capacity sequence, publish the fixed
    // next descriptor without performing physical allocation.
    after_capacity_grants();
    grant_or_return!(observe_v2_multiply_cancellation(cursor));

    let mut output = allocate(a).map_err(|_| {
        IntegerV2Error::Kernel(crate::integer::IntegerReserveError::Allocation {
            requested: capacity_bytes,
        })
    })?;

    for block in 0..init_blocks {
        if bulk {
            let next = if block + 1 < init_blocks {
                (
                    EventKind::BulkCompute(BulkPhase::MultiplyInitialization),
                    Some(block + 1),
                )
            } else if cross_blocks > 0 {
                (
                    EventKind::BulkCompute(BulkPhase::MultiplyCrossProduct),
                    Some(0),
                )
            } else if finish_blocks > 0 {
                (EventKind::BulkCompute(BulkPhase::MultiplyFinish), Some(0))
            } else {
                (tail, None)
            };
            multiply_step(
                cursor,
                entry,
                EventKind::BulkCompute(BulkPhase::MultiplyInitialization),
                Some(block),
                next.0,
                next.1,
                false,
            )?;
        }
        let start = block * 256;
        let end = (start + 256).min(a);
        for chunk_start in (start..end).step_by(physical_chunk_width) {
            let chunk_end = (chunk_start + physical_chunk_width).min(end);
            output.extend(core::iter::repeat_n(0, chunk_end - chunk_start));
            grant_or_return!(observe_v2_multiply_cancellation(cursor));
        }
    }

    let mut carry = 0_u64;
    for block in 0..cross_blocks {
        let next = if block + 1 < cross_blocks {
            (
                EventKind::BulkCompute(BulkPhase::MultiplyCrossProduct),
                Some(block + 1),
            )
        } else if finish_blocks > 0 {
            (EventKind::BulkCompute(BulkPhase::MultiplyFinish), Some(0))
        } else {
            (tail, None)
        };
        if bulk {
            grant_or_return!(multiply_step(
                cursor,
                entry,
                EventKind::BulkCompute(BulkPhase::MultiplyCrossProduct),
                Some(block),
                next.0,
                next.1,
                false,
            ));
        }
        let start = block * 256;
        let end = (start + 256).min(cross_updates);
        for chunk_start in (start..end).step_by(physical_chunk_width) {
            let chunk_end = (chunk_start + physical_chunk_width).min(end);
            carry = Integer::multiply_row_major_block(
                left,
                right,
                &mut output,
                chunk_start,
                chunk_end,
                carry,
            );
            grant_or_return!(observe_v2_multiply_cancellation(cursor));
        }
    }

    let mut normalized_len = 0;
    for block in 0..finish_blocks {
        let next = if block + 1 < finish_blocks {
            (
                EventKind::BulkCompute(BulkPhase::MultiplyFinish),
                Some(block + 1),
            )
        } else {
            (tail, None)
        };
        if bulk {
            grant_or_return!(multiply_step(
                cursor,
                entry,
                EventKind::BulkCompute(BulkPhase::MultiplyFinish),
                Some(block),
                next.0,
                next.1,
                block + 1 == finish_blocks,
            ));
        }
        let start = block * 256;
        let end = (start + 256).min(a);
        for chunk_start in (start..end).step_by(physical_chunk_width) {
            let chunk_end = (chunk_start + physical_chunk_width).min(end);
            normalized_len = Integer::normalized_multiply_len_block(
                &output,
                chunk_start,
                chunk_end,
                normalized_len,
            );
            grant_or_return!(observe_v2_multiply_cancellation(cursor));
        }
    }

    output.truncate(normalized_len);
    Integer::from_scheduled_multiply(left.is_negative() ^ right.is_negative(), output)
        .map_err(IntegerV2Error::Kernel)
}

fn grant_v2_multiply_event(
    cursor: &mut Cursor<'_>,
    location: &Location,
    kind: EventKind,
    phase_block: Option<usize>,
    next_kind: EventKind,
    next_phase_block: Option<usize>,
    settlement: bool,
) -> Result<(), IntegerV2Error> {
    let pending = cursor.pending();
    if pending.kind != kind || pending.phase_block != phase_block.map(|block| block as u64) {
        return Err(IntegerV2Error::CursorMismatch {
            expected: kind,
            expected_phase_block: phase_block.map(|block| block as u64),
            actual: pending.kind,
            actual_phase_block: pending.phase_block,
        });
    }
    let ordinal = pending.stream_ordinal;
    let next_ordinal = ordinal.checked_add(1).ok_or(IntegerV2Error::SizeOverflow)?;
    let descriptor = |kind: EventKind,
                      stream_ordinal: u64,
                      phase_block: Option<usize>,
                      settlement: bool| EventDescriptor {
        kind,
        stream_ordinal,
        phase_block: phase_block.map(|block| block as u64),
        locus: if settlement {
            EventLocus::Settlement(location.clone())
        } else {
            EventLocus::Checked(location.clone())
        },
    };
    let event = descriptor(kind, ordinal, phase_block, false);
    let next_pending = descriptor(next_kind, next_ordinal, next_phase_block, settlement);
    let request = GrantRequest {
        event,
        next_pending,
        work: 1,
        results: 0,
        projection: 0,
        sizes: Vec::new(),
    };
    let token = match cursor.preflight(request) {
        PreflightOutcome::Ready(token) => token,
        PreflightOutcome::Stopped(stopped) => return Err(IntegerV2Error::Preflight(stopped)),
    };
    match cursor.commit(token) {
        AdmissionResult::Granted(_) => Ok(()),
        stopped => Err(IntegerV2Error::Admission(stopped)),
    }
}

fn observe_v2_multiply_cancellation(cursor: &mut Cursor<'_>) -> Result<(), IntegerV2Error> {
    if let Some(cancelled) = cursor.observe_cancellation() {
        let _ = cancelled;
        Err(IntegerV2Error::CancellationObserved)
    } else {
        Ok(())
    }
}

/// Evaluate integer arithmetic: `integer-arithmetic.operands`,
/// `integer-arithmetic.arithmetic`, the uncharged membership of an optional
/// result bound, then `integer-arithmetic.result-retain`.
#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
pub fn evaluate_integer_arithmetic(
    operation: IntegerArithmetic<'_>,
    bound: Option<&IntegerInterval>,
    meter: &mut Meter,
) -> Outcome<Integer> {
    crate::value_funding::permitting(|funding| {
        crate::scalar_funding::finish(integer_arithmetic(operation, bound, meter, funding))
    })
}

/// Evaluate native integer arithmetic with the original semantic Meter and
/// caller funding for actual work, output and refusal storage.
#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
pub fn evaluate_integer_arithmetic_with_funding<E>(
    operation: IntegerArithmetic<'_>,
    bound: Option<&IntegerInterval>,
    meter: &mut Meter,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Outcome<Integer>, crate::ValueFundingError<E>> {
    crate::scalar_funding::finish(integer_arithmetic(
        operation,
        bound,
        meter,
        &mut crate::value_funding::Funding::new(before),
    ))
}

#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
fn integer_arithmetic<E>(
    operation: IntegerArithmetic<'_>,
    bound: Option<&IntegerInterval>,
    meter: &mut Meter,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<Integer, crate::scalar_funding::Failure<E>> {
    admit_integer_arithmetic(operation, meter, funding)?;
    let result = compute_integer_arithmetic(operation, bound, funding)?;
    Meter::charge_funded(
        meter,
        Charge::new(ChargePoint::IntegerArithmeticResultRetain).results(1),
        funding,
    )?;
    Ok(result)
}

/// Admit the complete Meter-based semantic prefix for one integer operation.
///
/// This adapter remains while cohort consumers move to cursor-based admission;
/// the exact value kernel is shared with the cursor entrypoints.
#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
fn admit_integer_arithmetic<E>(
    operation: IntegerArithmetic<'_>,
    meter: &mut Meter,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<(), crate::scalar_funding::Failure<E>> {
    let (bits, count) = match operation {
        IntegerArithmetic::Add(left, right)
        | IntegerArithmetic::Subtract(left, right)
        | IntegerArithmetic::Multiply(left, right) => {
            (left.magnitude_bits().max(right.magnitude_bits()), 2)
        }
        IntegerArithmetic::Negate(operand) => (operand.magnitude_bits(), 1),
    };
    Meter::charge_funded(
        meter,
        Charge::new(ChargePoint::IntegerArithmeticOperands)
            .push_units_funded(LimitKind::IntegerBits, bits, funding)?
            .push_units_funded(LimitKind::ValueOccurrences, count, funding)?,
        funding,
    )?;
    Meter::charge_funded(meter, integer_arithmetic_charge(operation), funding)?;
    Ok(())
}

/// Run the exact integer kernel after its caller has admitted the Meter prefix.
#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
fn compute_integer_arithmetic<E>(
    operation: IntegerArithmetic<'_>,
    bound: Option<&IntegerInterval>,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<Integer, crate::scalar_funding::Failure<E>> {
    let result = match operation {
        IntegerArithmetic::Add(left, right) => funding.add(left, right)?,
        IntegerArithmetic::Subtract(left, right) => funding.subtract(left, right)?,
        IntegerArithmetic::Negate(operand) => funding.subtract(&Integer::zero(), operand)?,
        IntegerArithmetic::Multiply(left, right) => funding.multiply(left, right)?,
    };
    if let Some(bound) = bound {
        if !bound.contains_funded(&result, funding)? {
            let target = bound.copy_funded(funding)?;
            let target = funding.boxed(target)?;
            return Err(Stop::Refused(Refusal::IntegerOutOfDomain { target }).into());
        }
    }
    Ok(result)
}

/// One `Rational[..]` arithmetic operation. An `Integer` or `Int[..]` `/`
/// producing `Rational[..]` takes each operand `n` as `n/1`.
#[derive(Clone, Copy, Debug)]
pub enum RationalArithmetic<'a> {
    /// `a/b + c/d`.
    Add(&'a Rational, &'a Rational),
    /// `a/b - c/d`.
    Subtract(&'a Rational, &'a Rational),
    /// `a/b * c/d`.
    Multiply(&'a Rational, &'a Rational),
    /// `(a/b) / (c/d)`.
    Divide(&'a Rational, &'a Rational),
    /// `-(a/b)`.
    Negate(&'a Rational),
}

/// Evaluate rational arithmetic: `rational-arithmetic.operands`, a zero
/// divisor as undefined, `rational-arithmetic.arithmetic` from the operands,
/// `rational-arithmetic.normalize` on the unreduced intermediate, the
/// uncharged membership of
/// an optional result domain, then `rational-arithmetic.result-retain`.
#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
pub fn evaluate_rational_arithmetic(
    operation: RationalArithmetic<'_>,
    domain: Option<&RationalDomain>,
    meter: &mut Meter,
) -> Outcome<Rational> {
    crate::value_funding::permitting(|funding| {
        crate::scalar_funding::finish(rational_arithmetic(operation, domain, meter, funding))
    })
}

/// Evaluate rational arithmetic through the original scalar Meter and caller
/// funding, retaining semantic outcomes separately from funding failure.
#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
pub fn evaluate_rational_arithmetic_with_funding<E>(
    operation: RationalArithmetic<'_>,
    domain: Option<&RationalDomain>,
    meter: &mut Meter,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Outcome<Rational>, crate::ValueFundingError<E>> {
    crate::scalar_funding::finish(rational_arithmetic(
        operation,
        domain,
        meter,
        &mut crate::value_funding::Funding::new(before),
    ))
}

#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9", "FR-418-AC-11")]
fn rational_arithmetic<E>(
    operation: RationalArithmetic<'_>,
    domain: Option<&RationalDomain>,
    meter: &mut Meter,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<Rational, crate::scalar_funding::Failure<E>> {
    let (bits, count) = match operation {
        RationalArithmetic::Add(left, right)
        | RationalArithmetic::Subtract(left, right)
        | RationalArithmetic::Multiply(left, right)
        | RationalArithmetic::Divide(left, right) => {
            (left.max_part_bits().max(right.max_part_bits()), 2)
        }
        RationalArithmetic::Negate(operand) => (operand.max_part_bits(), 1),
    };
    Meter::charge_funded(
        meter,
        Charge::new(ChargePoint::RationalArithmeticOperands)
            .push_units_funded(LimitKind::IntegerBits, bits, funding)?
            .push_units_funded(LimitKind::ValueOccurrences, count, funding)?,
        funding,
    )?;
    if let RationalArithmetic::Divide(_, divisor) = operation {
        if divisor.is_zero() {
            return Err(Stop::Undefined(Undefined::DivisionByZero).into());
        }
    }
    Meter::charge_funded(
        meter,
        Charge::new(ChargePoint::RationalArithmeticArithmetic).exact_size_funded(
            LimitKind::IntegerBits,
            rational_arithmetic_bits_funded(operation, funding)?,
            funding,
        )?,
        funding,
    )?;
    let (numerator, denominator) = Rational::arithmetic_parts_funded(operation, funding)?;
    finish_rational_funded(&numerator, &denominator, domain, meter, funding)
}

/// Finish already checked machine parts after operand and arithmetic charges.
/// The caller supplies the unreduced pair. This charges normalization, tests
/// the reduced value against the domain, then charges retention on success.
/// A zero denominator is undefined. Caller denials stay on the funding channel.
#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
pub fn finish_rational_arithmetic_with_funding<E>(
    numerator: i128,
    denominator: i128,
    domain: Option<&RationalDomain>,
    meter: &mut Meter,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Outcome<Rational>, crate::ValueFundingError<E>> {
    crate::scalar_funding::finish(finish_rational_funded(
        &Integer::from(numerator),
        &Integer::from(denominator),
        domain,
        meter,
        &mut crate::value_funding::Funding::new(before),
    ))
}

#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9", "FR-418-AC-11")]
fn finish_rational_funded<E>(
    numerator: &Integer,
    denominator: &Integer,
    domain: Option<&RationalDomain>,
    meter: &mut Meter,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<Rational, crate::scalar_funding::Failure<E>> {
    Meter::charge_funded(
        meter,
        Charge::new(ChargePoint::RationalArithmeticNormalize).push_units_funded(
            LimitKind::IntegerBits,
            numerator.magnitude_bits().max(denominator.magnitude_bits()),
            funding,
        )?,
        funding,
    )?;
    let result = Rational::normalize_funded(numerator, denominator, funding)?
        .map_err(|_| Stop::Undefined(Undefined::DivisionByZero))?;
    if let Some(domain) = domain {
        if !domain.contains_funded(&result, funding)? {
            let target = domain.copy_funded(funding)?;
            let target = funding.boxed(target)?;
            return Err(Stop::Refused(Refusal::RationalOutOfDomain { target }).into());
        }
    }
    Meter::charge_funded(
        meter,
        Charge::new(ChargePoint::RationalArithmeticResultRetain).results(1),
        funding,
    )?;
    Ok(result)
}

/// One Boolean connective over decided operands.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum BooleanConnective {
    /// `a and b`.
    And(bool, bool),
    /// `a or b`.
    Or(bool, bool),
    /// `a implies b`.
    Implies(bool, bool),
    /// `not a`.
    Not(bool),
}

/// Decide a connective, then charge `boolean.result-retain`.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub fn evaluate_boolean(connective: BooleanConnective, meter: &mut Meter) -> Outcome<bool> {
    crate::value_funding::permitting(|funding| {
        crate::scalar_funding::finish(evaluate_boolean_funded(connective, meter, funding))
    })
}

/// Decide the connective and admit actual result-retention metadata through
/// the original caller, keeping the existing Boolean semantic charge.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub fn evaluate_boolean_with_funding<E>(
    connective: BooleanConnective,
    meter: &mut Meter,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Outcome<bool>, crate::ValueFundingError<E>> {
    crate::scalar_funding::finish(evaluate_boolean_funded(
        connective,
        meter,
        &mut crate::value_funding::Funding::new(before),
    ))
}
#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn evaluate_boolean_funded<E>(
    connective: BooleanConnective,
    meter: &mut Meter,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<bool, crate::scalar_funding::Failure<E>> {
    funding.work(1)?;
    let result = match connective {
        BooleanConnective::And(left, right) => left && right,
        BooleanConnective::Or(left, right) => left || right,
        BooleanConnective::Implies(left, right) => !left || right,
        BooleanConnective::Not(operand) => !operand,
    };
    retain_boolean_funded(result, meter, funding)
}

/// Charge `boolean.result-retain` for a decided connective result.
///
/// `pub`, not `pub(crate)`: a caller's own `and`/`or` short-circuit
/// evaluation, which
/// cannot call the full [`evaluate_boolean`] dispatch because it may not
/// have evaluated its second operand, retains its already-decided `bool`
/// through this function directly -- the same `OrderingOperator::holds`/
/// `TextProfile::length` reasoning already applied: a pure
/// metering charge over an already-decided value, so widening it exposes no
/// unmetered computation.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub fn retain_boolean(
    result: bool,
    meter: &mut Meter,
) -> Result<bool, crate::accounting::Incomplete> {
    meter.charge_units(UnitsCharge::new(ChargePoint::BooleanResultRetain).results(1))?;
    Ok(result)
}

/// Retain an already-decided Boolean, admitting native Meter capture storage.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub fn retain_boolean_with_funding<E>(
    result: bool,
    meter: &mut Meter,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Result<bool, crate::accounting::Incomplete>, crate::ValueFundingError<E>> {
    crate::scalar_funding::incomplete(retain_boolean_funded(
        result,
        meter,
        &mut crate::value_funding::Funding::new(before),
    ))
}
#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn retain_boolean_funded<E>(
    result: bool,
    meter: &mut Meter,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<bool, crate::scalar_funding::Failure<E>> {
    Meter::charge_funded(
        meter,
        Charge::new(ChargePoint::BooleanResultRetain).results(1),
        funding,
    )?;
    Ok(result)
}

#[cfg(test)]
mod tests {

    use ix_trace_rs::trace;

    use super::*;
    use crate::accounting::ScalarLimits;
    use crate::accounting_v2::SelectedAccount;
    use crate::location::{Origin, Role};
    use crate::node::NodeKey;

    fn generous_meter() -> Meter {
        Meter::new(ScalarLimits {
            integer_bits: u64::MAX,
            decimal_digits: u64::MAX,
            scale_expansion: u64::MAX,
            text_input_bytes: u64::MAX,
            text_scalars: u64::MAX,
            normalized_scalars: u64::MAX,
            unit_edges: u64::MAX,
            value_occurrences: u64::MAX,
            work_units: u64::MAX,
            result_units: u64::MAX,
            projection_bytes: u64::MAX,
        })
    }

    fn v2_limits(work: u64) -> ScalarLimits {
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

    fn v2_location() -> Location {
        Location::new(
            NodeKey::fixture(1),
            Origin::new(Role::from("expression"), 0),
        )
    }

    fn v2_multiply_cursor(work: u64) -> (SelectedAccount, Location) {
        let location = v2_location();
        let account = SelectedAccount::new(
            v2_limits(work),
            EventDescriptor {
                kind: EventKind::Span,
                stream_ordinal: 0,
                phase_block: None,
                locus: EventLocus::Checked(location.clone()),
            },
        )
        .unwrap();
        (account, location)
    }

    fn v2_result_cursor(work: u64, results: u64) -> SelectedAccount {
        let mut limits = v2_limits(work);
        limits.result_units = results;
        SelectedAccount::new(
            limits,
            EventDescriptor {
                kind: EventKind::ResultRetention,
                stream_ordinal: 0,
                phase_block: None,
                locus: EventLocus::Checked(v2_location()),
            },
        )
        .expect("valid result-retention event")
    }

    fn v2_next_result_event() -> EventDescriptor {
        EventDescriptor {
            kind: EventKind::Span,
            stream_ordinal: 1,
            phase_block: None,
            locus: EventLocus::Checked(v2_location()),
        }
    }

    fn v2_add_bulk_cursor(work: u64) -> SelectedAccount {
        let mut limits = v2_limits(work);
        limits.result_units = 1;
        SelectedAccount::new(
            limits,
            EventDescriptor {
                kind: EventKind::BulkCapacity(BulkPhase::IntegerArithmeticCapacity),
                stream_ordinal: 0,
                phase_block: Some(0),
                locus: EventLocus::Checked(v2_location()),
            },
        )
        .expect("valid integer capacity event")
    }

    fn v2_compare_bulk_cursor(work: u64) -> SelectedAccount {
        let mut limits = v2_limits(work);
        limits.result_units = 1;
        SelectedAccount::new(
            limits,
            EventDescriptor {
                kind: EventKind::BulkCompute(BulkPhase::IntegerComparison),
                stream_ordinal: 0,
                phase_block: Some(0),
                locus: EventLocus::Checked(v2_location()),
            },
        )
        .expect("valid comparison event")
    }

    fn v2_division_cursor(work: u64, value_occurrences: u64) -> SelectedAccount {
        let mut limits = v2_limits(work);
        limits.value_occurrences = value_occurrences;
        limits.result_units = 1;
        SelectedAccount::new(
            limits,
            EventDescriptor {
                kind: EventKind::ScalarSize,
                stream_ordinal: 0,
                phase_block: None,
                locus: EventLocus::Checked(v2_location()),
            },
        )
        .expect("valid division size event")
    }

    fn v2_division_next(ordinal: u64, bulk: bool) -> EventDescriptor {
        let (kind, phase_block) = if bulk && ordinal <= 2 {
            (
                EventKind::BulkCompute(BulkPhase::IntegerDivision),
                Some(ordinal - 1),
            )
        } else if bulk && ordinal == 3 || !bulk && ordinal == 1 {
            (EventKind::ScalarSize, None)
        } else if bulk && ordinal == 4 || !bulk && ordinal == 2 {
            (EventKind::ResultRetention, None)
        } else {
            (EventKind::Span, None)
        };
        EventDescriptor {
            kind,
            stream_ordinal: ordinal,
            phase_block,
            locus: if bulk && ordinal >= 5 || !bulk && ordinal >= 3 {
                EventLocus::Settlement(v2_location())
            } else {
                EventLocus::Checked(v2_location())
            },
        }
    }

    fn limb_sized_integer(limbs: usize) -> (Integer, num_bigint::BigInt) {
        use num_traits::One;

        let value = (num_bigint::BigInt::one() << (limbs * 32)) - 1_u32;
        (Integer::from_big(value.clone()), value)
    }

    #[test]
    #[trace("FR-418-AC-2", "FR-418-AC-9")]
    fn checked_native_integer_v2_uses_size_preflight_and_no_work_debit() {
        let left = Integer::from(2_i64);
        let right = Integer::from(3_i64);
        let mut account = v2_result_cursor(0, 1);
        let mut cursor = account.cursor();

        let result = evaluate_integer_arithmetic_native_v2(
            IntegerArithmetic::Add(&left, &right),
            None,
            &mut cursor,
            v2_next_result_event(),
        )
        .expect("native add admitted");

        assert_eq!(result, Integer::from(5_i64));
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(1));
        assert_eq!(cursor.snapshot().consumed(LimitKind::IntegerBits), Some(3));
    }

    #[test]
    #[trace("FR-418-AC-2", "FR-418-AC-9")]
    fn boolean_v2_retains_result_without_work_debit() {
        let mut account = v2_result_cursor(0, 1);
        let mut cursor = account.cursor();

        let result = evaluate_boolean_v2(
            BooleanConnective::Implies(true, false),
            &mut cursor,
            v2_next_result_event(),
        )
        .expect("Boolean result retained");

        assert!(!result);
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(1));
    }

    #[test]
    #[trace("FR-418-AC-2", "FR-418-AC-9")]
    fn checked_native_integer_ordering_v2_uses_size_gate_and_no_work_debit() {
        let left = Integer::from(2_i64);
        let right = Integer::from(3_i64);
        let mut account = v2_result_cursor(0, 1);
        let mut cursor = account.cursor();

        let result = evaluate_integer_ordering_native_v2(
            OrderingOperator::Less,
            &left,
            &right,
            &mut cursor,
            v2_next_result_event(),
        )
        .expect("native comparison admitted");

        assert!(result);
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(1));
        assert_eq!(cursor.snapshot().consumed(LimitKind::IntegerBits), Some(2));
    }

    #[test]
    #[trace("FR-396-AC-2", "FR-396-AC-9", "FR-418-AC-9")]
    fn integer_add_v2_bulk_boundary_and_one_short_grant() {
        let (left, left_big) = limb_sized_integer(51);
        let right = Integer::from(1_i64);
        let expected = Integer::from_big(left_big + 1_u8);
        let mut account = v2_add_bulk_cursor(3);
        let mut cursor = account.cursor();

        let result = evaluate_integer_add_subtract_v2(
            &left,
            &right,
            false,
            None,
            &mut cursor,
            EventDescriptor {
                kind: EventKind::Span,
                stream_ordinal: 4,
                phase_block: None,
                locus: EventLocus::Settlement(v2_location()),
            },
        )
        .expect("all capacity and compute blocks admitted");
        assert_eq!(result, expected);
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(3));
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(1));

        let mut account = v2_add_bulk_cursor(2);
        let mut cursor = account.cursor();
        assert!(matches!(
            evaluate_integer_add_subtract_v2(
                &left,
                &right,
                false,
                None,
                &mut cursor,
                EventDescriptor {
                    kind: EventKind::Span,
                    stream_ordinal: 4,
                    phase_block: None,
                    locus: EventLocus::Settlement(v2_location()),
                },
            ),
            Err(IntegerV2Error::Admission(AdmissionResult::Denied(_)))
        ));
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(2));
        assert_eq!(cursor.pending().phase_block, Some(1));

        let (ordinary_left, ordinary_big) = limb_sized_integer(50);
        let ordinary_right = Integer::from(1_i64);
        let mut account = v2_result_cursor(0, 1);
        let mut cursor = account.cursor();
        let ordinary = evaluate_integer_add_subtract_v2(
            &ordinary_left,
            &ordinary_right,
            false,
            None,
            &mut cursor,
            v2_next_result_event(),
        )
        .expect("last ordinary size is covered by the span");
        assert_eq!(ordinary, Integer::from_big(ordinary_big + 1_u8));
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));
    }

    #[test]
    #[trace("FR-418-AC-2", "FR-418-AC-9")]
    fn checked_native_integer_v2_denies_one_short_size_before_commit() {
        let mut limits = v2_limits(0);
        limits.integer_bits = 2;
        limits.result_units = 1;
        let mut account = SelectedAccount::new(
            limits,
            EventDescriptor {
                kind: EventKind::ResultRetention,
                stream_ordinal: 0,
                phase_block: None,
                locus: EventLocus::Checked(v2_location()),
            },
        )
        .expect("valid result event");
        let mut cursor = account.cursor();
        let left = Integer::from(2_i64);
        let right = Integer::from(3_i64);

        assert!(matches!(
            evaluate_integer_arithmetic_native_v2(
                IntegerArithmetic::Add(&left, &right),
                None,
                &mut cursor,
                v2_next_result_event(),
            ),
            Err(IntegerV2Error::Preflight(PreflightStop::Denied(_)))
        ));
        assert_eq!(cursor.snapshot().consumed(LimitKind::IntegerBits), Some(0));
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
    }

    #[test]
    #[trace("FR-418-AC-2", "FR-418-AC-9")]
    fn integer_compare_v2_uses_ordinary_and_bulk_boundaries() {
        let (ordinary_left, ordinary_big) = limb_sized_integer(255);
        let ordinary_right = Integer::from_big(ordinary_big - 1_u8);
        let mut account = v2_result_cursor(0, 1);
        let mut cursor = account.cursor();
        assert!(evaluate_integer_ordering_v2(
            OrderingOperator::Greater,
            &ordinary_left,
            &ordinary_right,
            &mut cursor,
            v2_next_result_event(),
        )
        .expect("256 updates is ordinary"));
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));

        let (bulk_left, bulk_big) = limb_sized_integer(256);
        let bulk_right = Integer::from_big(bulk_big - 1_u8);
        let mut account = v2_compare_bulk_cursor(2);
        let mut cursor = account.cursor();
        assert!(evaluate_integer_ordering_v2(
            OrderingOperator::Greater,
            &bulk_left,
            &bulk_right,
            &mut cursor,
            EventDescriptor {
                kind: EventKind::Span,
                stream_ordinal: 3,
                phase_block: None,
                locus: EventLocus::Settlement(v2_location()),
            },
        )
        .expect("257 updates take two blocks"));
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(2));

        let mut account = v2_compare_bulk_cursor(1);
        let mut cursor = account.cursor();
        assert!(matches!(
            evaluate_integer_ordering_v2(
                OrderingOperator::Greater,
                &bulk_left,
                &bulk_right,
                &mut cursor,
                EventDescriptor {
                    kind: EventKind::Span,
                    stream_ordinal: 3,
                    phase_block: None,
                    locus: EventLocus::Settlement(v2_location()),
                },
            ),
            Err(IntegerV2Error::Admission(AdmissionResult::Denied(_)))
        ));
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(1));
        assert_eq!(cursor.pending().phase_block, Some(1));
    }

    #[test]
    #[trace("FR-396-AC-11", "FR-418-AC-2", "FR-418-AC-9")]
    fn integer_division_v2_has_ordinary_and_first_bulk_schedules() {
        let left = Integer::from(-17_i64);
        let divisor = Integer::from(5_i64);
        let domain = IntegerDomain::Mathematical;
        let mut account = v2_division_cursor(0, 3);
        let mut cursor = account.cursor();
        let quotient = evaluate_integer_division_v2(
            DivisionProfile::Truncating,
            DivisionMember::Quotient,
            &left,
            &divisor,
            &domain,
            &mut cursor,
            |ordinal| v2_division_next(ordinal, false),
        )
        .expect("small division uses the enclosing span");
        assert_eq!(quotient, Integer::from(-3_i64));
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));
        assert_eq!(cursor.snapshot().consumed(LimitKind::IntegerBits), Some(5));
        assert_eq!(
            cursor.snapshot().consumed(LimitKind::ValueOccurrences),
            Some(3)
        );
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(1));

        let mut account = v2_division_cursor(0, 3);
        let mut cursor = account.cursor();
        let remainder =
            evaluate_integer_modulo_v2(&left, &divisor, &domain, &mut cursor, |ordinal| {
                v2_division_next(ordinal, false)
            })
            .expect("modulo always uses the Euclidean profile");
        assert_eq!(remainder, Integer::from(3_i64));
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));

        let (dividend, dividend_big) = limb_sized_integer(5);
        let (large_divisor, divisor_big) = limb_sized_integer(3);
        let dividend = dividend.neg();
        let dividend_big = -dividend_big;
        let expected = Integer::from_big(dividend_big.clone() / divisor_big.clone());
        let mut account = v2_division_cursor(2, 3);
        let mut cursor = account.cursor();
        let quotient = evaluate_integer_division_v2(
            DivisionProfile::Truncating,
            DivisionMember::Quotient,
            &dividend,
            &large_divisor,
            &domain,
            &mut cursor,
            |ordinal| v2_division_next(ordinal, true),
        )
        .expect("first bulk division grants both compute blocks");
        assert_eq!(quotient, expected);
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(2));
    }

    #[test]
    #[trace("FR-396-AC-11", "FR-418-AC-2", "FR-418-AC-9")]
    fn integer_division_v2_denies_the_second_bulk_block_atomically() {
        let (dividend, _) = limb_sized_integer(5);
        let (divisor, _) = limb_sized_integer(3);
        let mut account = v2_division_cursor(1, 3);
        let mut cursor = account.cursor();
        let failure = evaluate_integer_division_v2(
            DivisionProfile::Floor,
            DivisionMember::Quotient,
            &dividend,
            &divisor,
            &IntegerDomain::Mathematical,
            &mut cursor,
            |ordinal| v2_division_next(ordinal, true),
        )
        .unwrap_err();
        let DivisionV2Error::Admission(AdmissionResult::Denied(denial)) = failure else {
            panic!("one-short division grant must deny before entering the kernel");
        };
        assert_eq!(denial.event.phase_block, Some(1));
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(1));
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
    }

    #[test]
    #[trace("FR-396-AC-11", "FR-418-AC-2", "FR-418-AC-9")]
    fn integer_division_v2_grants_capacity_before_compute() {
        let (dividend, dividend_big) = limb_sized_integer(33);
        let (divisor, divisor_big) = limb_sized_integer(30);
        let expected = Integer::from_big(dividend_big / divisor_big);
        let mut account = v2_division_cursor(10, 3);
        let mut cursor = account.cursor();
        let quotient = evaluate_integer_division_v2(
            DivisionProfile::Floor,
            DivisionMember::Quotient,
            &dividend,
            &divisor,
            &IntegerDomain::Mathematical,
            &mut cursor,
            |ordinal| {
                let (kind, phase_block) = match ordinal {
                    1 | 2 => (
                        EventKind::BulkCapacity(BulkPhase::IntegerDivisionCapacity),
                        Some(ordinal - 1),
                    ),
                    3..=10 => (
                        EventKind::BulkCompute(BulkPhase::IntegerDivision),
                        Some(ordinal - 3),
                    ),
                    11 => (EventKind::ScalarSize, None),
                    12 => (EventKind::ResultRetention, None),
                    _ => (EventKind::Span, None),
                };
                EventDescriptor {
                    kind,
                    stream_ordinal: ordinal,
                    phase_block,
                    locus: if ordinal >= 13 {
                        EventLocus::Settlement(v2_location())
                    } else {
                        EventLocus::Checked(v2_location())
                    },
                }
            },
        )
        .expect("capacity blocks precede all eight compute blocks");
        assert_eq!(quotient, expected);
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(10));
    }

    #[test]
    #[trace("FR-371-AC-1")]
    fn v2_multiply_ordinary_exact_and_one_short_grants_are_atomic() {
        let left = Integer::from(7_i64);
        let right = Integer::from(-9_i64);
        let mut exact_account = v2_multiply_cursor(1).0;
        let mut exact_cursor = exact_account.cursor();
        let exact = evaluate_integer_multiply_v2(&left, &right, &mut exact_cursor, &v2_location())
            .expect("one ordinary span grant admits the entire bounded envelope");
        assert_eq!(exact, Integer::from(-63_i64));
        assert_eq!(
            exact_cursor.snapshot().consumed(LimitKind::WorkUnits),
            Some(1)
        );
        assert_eq!(exact_cursor.pending().kind, EventKind::Span);
        assert_eq!(exact_cursor.pending().stream_ordinal, 1);

        let mut short_account = v2_multiply_cursor(0).0;
        let mut short_cursor = short_account.cursor();
        let failure =
            evaluate_integer_multiply_v2(&left, &right, &mut short_cursor, &v2_location())
                .unwrap_err();
        let IntegerV2Error::Admission(AdmissionResult::Denied(denial)) = failure else {
            panic!("one-short ordinary grant must deny before returning a value");
        };
        assert_eq!(denial.denied.limit, 0);
        assert_eq!(denial.denied.consumed, 0);
        assert_eq!(denial.event.kind, EventKind::Span);
        assert_eq!(short_cursor.pending().stream_ordinal, 0);
    }

    #[test]
    #[trace("FR-371-AC-1")]
    fn v2_multiply_bulk_exact_and_one_short_capacity_grants_are_atomic() {
        // A=30, n*m=208, envelope=268 and capacity=120 bytes: one span,
        // one capacity, one initialization, one cross-product, one finish.
        let (left, _) = limb_sized_integer(13);
        let (right, _) = limb_sized_integer(16);
        let mut exact_account = v2_multiply_cursor(5).0;
        let mut exact_cursor = exact_account.cursor();
        let product =
            evaluate_integer_multiply_v2(&left, &right, &mut exact_cursor, &v2_location())
                .expect("exact schedule grant count admits the full product");
        assert_eq!(product.as_big(), &(left.as_big() * right.as_big()));
        assert_eq!(
            exact_cursor.snapshot().consumed(LimitKind::WorkUnits),
            Some(5)
        );
        assert_eq!(exact_cursor.pending().kind, EventKind::Span);
        assert_eq!(exact_cursor.pending().stream_ordinal, 5);

        let mut short_capacity = v2_multiply_cursor(1).0;
        let mut short_cursor = short_capacity.cursor();
        let failure =
            evaluate_integer_multiply_v2(&left, &right, &mut short_cursor, &v2_location())
                .unwrap_err();
        let IntegerV2Error::Admission(AdmissionResult::Denied(denial)) = failure else {
            panic!("capacity grant must be denied before output allocation");
        };
        assert_eq!(
            denial.event.kind,
            EventKind::BulkCapacity(BulkPhase::MultiplyCapacity)
        );
        assert_eq!(denial.event.phase_block, Some(0));
        assert_eq!(denial.denied.consumed, 1);
        assert_eq!(
            short_cursor.snapshot().consumed(LimitKind::WorkUnits),
            Some(1)
        );
        assert_eq!(short_cursor.pending().phase_block, Some(0));
    }

    #[test]
    #[trace("FR-371-AC-1")]
    fn v2_multiply_schedule_is_invariant_to_physical_chunk_width() {
        let (left, left_big) = limb_sized_integer(13);
        let (right, right_big) = limb_sized_integer(16);
        let (mut narrow_account, location) = v2_multiply_cursor(5);
        let mut narrow_cursor = narrow_account.cursor();
        let narrow = evaluate_integer_multiply_v2_with_chunk_width(
            &left,
            &right,
            &mut narrow_cursor,
            &location,
            1,
        )
        .unwrap();
        let (mut wide_account, location) = v2_multiply_cursor(5);
        let mut wide_cursor = wide_account.cursor();
        let wide = evaluate_integer_multiply_v2_with_chunk_width(
            &left,
            &right,
            &mut wide_cursor,
            &location,
            256,
        )
        .unwrap();
        assert_eq!(narrow.as_big(), &(left_big * right_big));
        assert_eq!(wide, narrow);
        assert_eq!(
            narrow_cursor.snapshot().consumed(LimitKind::WorkUnits),
            wide_cursor.snapshot().consumed(LimitKind::WorkUnits)
        );
        assert_eq!(narrow_cursor.pending(), wide_cursor.pending());
    }

    #[test]
    #[trace("FR-371-AC-1")]
    fn v2_multiply_allocation_failure_keeps_only_the_paid_capacity_prefix() {
        let (left, _) = limb_sized_integer(13);
        let (right, _) = limb_sized_integer(16);
        let (mut account, location) = v2_multiply_cursor(5);
        let mut cursor = account.cursor();
        let failure = evaluate_integer_multiply_v2_with_allocator(
            &left,
            &right,
            &mut cursor,
            &location,
            256,
            || {},
            |_| Err(()),
        )
        .unwrap_err();
        assert!(matches!(
            failure,
            IntegerV2Error::Kernel(crate::integer::IntegerReserveError::Allocation {
                requested: 120
            })
        ));
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(2));
        assert_eq!(
            cursor.pending().kind,
            EventKind::BulkCompute(BulkPhase::MultiplyInitialization)
        );
        assert_eq!(cursor.pending().phase_block, Some(0));
    }

    #[test]
    #[trace("FR-371-AC-1")]
    fn v2_multiply_cancellation_after_capacity_grant_reports_next_init_block() {
        use crate::{Cancel, CancelCause};

        let (left, _) = limb_sized_integer(13);
        let (right, _) = limb_sized_integer(16);
        let cancel = Cancel::new();
        let (account, location) = v2_multiply_cursor(5);
        let mut account = account.with_cancel(cancel.clone());
        let mut cursor = account.cursor();
        let failure = evaluate_integer_multiply_v2_with_allocator(
            &left,
            &right,
            &mut cursor,
            &location,
            256,
            || cancel.cancel(CancelCause::Requested),
            |_| panic!("allocation must not run after cancellation is observed"),
        )
        .unwrap_err();
        let IntegerV2Error::CancellationObserved = failure else {
            panic!("cancellation must stop at the next ungranted phase block");
        };
        let evidence = cursor.observe_cancellation().unwrap();
        assert_eq!(evidence.cause, CancelCause::Requested);
        assert_eq!(evidence.paid.consumed(LimitKind::WorkUnits), Some(2));
        assert_eq!(
            evidence.pending.kind,
            EventKind::BulkCompute(BulkPhase::MultiplyInitialization)
        );
        assert_eq!(evidence.pending.phase_block, Some(0));
    }

    #[test]
    #[trace("FR-371-AC-1")]
    fn v2_multiply_1000_by_1000_exact_and_one_short_finish_grants() {
        let (left, left_big) = limb_sized_integer(1000);
        let (right, right_big) = limb_sized_integer(1000);
        let location = v2_location();

        // One span, 16 capacity, 8 initialization, 3,907 cross-product, and
        // 8 finish grants make the exact schedule 3,940 W.
        let (mut exact_account, _) = v2_multiply_cursor(3940);
        let mut exact_cursor = exact_account.cursor();
        let exact = evaluate_integer_multiply_v2(&left, &right, &mut exact_cursor, &location)
            .expect("the exact 3,940-event grant admits the full product");
        assert_eq!(exact.as_big(), &(left_big * right_big));
        assert_eq!(
            exact_cursor.snapshot().consumed(LimitKind::WorkUnits),
            Some(3940)
        );
        assert_eq!(exact_cursor.pending().kind, EventKind::Span);
        assert_eq!(exact_cursor.pending().phase_block, None);
        assert_eq!(
            exact_cursor.pending().locus,
            EventLocus::Settlement(location.clone())
        );

        let (mut short_account, _) = v2_multiply_cursor(3939);
        let mut short_cursor = short_account.cursor();
        let failure =
            evaluate_integer_multiply_v2(&left, &right, &mut short_cursor, &location).unwrap_err();
        let IntegerV2Error::Admission(AdmissionResult::Denied(denial)) = failure else {
            panic!("one-short 1000x1000 grant must deny the final finish event");
        };
        assert_eq!(
            denial.event.kind,
            EventKind::BulkCompute(BulkPhase::MultiplyFinish)
        );
        assert_eq!(denial.event.phase_block, Some(7));
        assert_eq!(denial.denied.limit, 3939);
        assert_eq!(denial.denied.consumed, 3939);
        assert_eq!(
            short_cursor.snapshot().consumed(LimitKind::WorkUnits),
            Some(3939)
        );
        assert_eq!(short_cursor.pending().kind, denial.event.kind);
        assert_eq!(short_cursor.pending().phase_block, Some(7));
    }

    #[test]
    #[trace("FR-371-AC-3")]
    fn integer_bit_counts_preserve_exact_amounts_above_the_meter_limit() {
        use core::str::FromStr;

        use num_bigint::BigInt;

        // Counts exercise the production charge builder without inventing
        // giant public operands. Decimal and BigInt oracles detect truncation.
        for (left, right, expected) in [
            (0, 0, "0"),
            (4, 1, "5"),
            (u64::MAX, 0, "18446744073709551615"),
            (u64::MAX - 1, 1, "18446744073709551615"),
            (u64::MAX, 1, "18446744073709551616"),
            (1, u64::MAX, "18446744073709551616"),
            (u64::MAX, u64::MAX, "36893488147419103230"),
        ] {
            let oracle = BigInt::from_str(expected).unwrap();
            assert_eq!(oracle, BigInt::from(left) + BigInt::from(right));
            let mut meter = generous_meter();
            admit_integer_operand_prefix(&mut meter);
            let result = meter.charge(integer_bit_sum_charge(left, right));
            match u64::from_str(expected) {
                Ok(amount) => {
                    assert_eq!(result, Ok(()));
                    assert_integer_charge_prefix(&meter, amount.max(3), 2);
                    #[cfg(feature = "test-support")]
                    assert_eq!(meter.admitted_charges()[1].integer_bits, Some(amount));
                    if amount > 3 {
                        let mut limits = *generous_meter().limits();
                        limits.integer_bits = amount - 1;
                        let mut short = Meter::new(limits);
                        admit_integer_operand_prefix(&mut short);
                        let refusal = short
                            .charge(integer_bit_sum_charge(left, right))
                            .unwrap_err();
                        assert_eq!(
                            refusal,
                            crate::accounting::Incomplete {
                                charge_point: ChargePoint::IntegerArithmeticArithmetic,
                                limit_kind: LimitKind::IntegerBits,
                                limit: amount - 1,
                                consumed: 3,
                                next_charge: Integer::from_big(oracle.clone()),
                            }
                        );
                        assert_integer_charge_prefix(&short, 3, 1);
                    }
                }
                Err(_) => {
                    assert_eq!(
                        result.unwrap_err(),
                        crate::accounting::Incomplete {
                            charge_point: ChargePoint::IntegerArithmeticArithmetic,
                            limit_kind: LimitKind::IntegerBits,
                            limit: u64::MAX,
                            consumed: 3,
                            next_charge: Integer::from_big(oracle),
                        }
                    );
                    assert_integer_charge_prefix(&meter, 3, 1);
                }
            }
        }
    }

    fn admit_integer_operand_prefix(meter: &mut Meter) {
        meter
            .charge(
                Charge::new(ChargePoint::IntegerArithmeticOperands)
                    .size(LimitKind::IntegerBits, 3)
                    .size(LimitKind::ValueOccurrences, 2),
            )
            .unwrap();
    }

    fn assert_integer_charge_prefix(meter: &Meter, bits: u64, work: u64) {
        for kind in LimitKind::ALL {
            let expected = match kind {
                LimitKind::IntegerBits => bits,
                LimitKind::ValueOccurrences => 2,
                LimitKind::WorkUnits => work,
                _ => 0,
            };
            assert_eq!(meter.consumed(kind), expected, "{kind:?}");
        }
        assert_eq!(meter.admission_count(), work);
        #[cfg(feature = "test-support")]
        {
            let expected = [
                ChargePoint::IntegerArithmeticOperands,
                ChargePoint::IntegerArithmeticArithmetic,
            ];
            assert_eq!(
                meter
                    .admitted_charges()
                    .iter()
                    .map(|charge| charge.point)
                    .collect::<alloc::vec::Vec<_>>(),
                expected[..work as usize]
            );
        }
    }

    #[test]
    #[trace("FR-371-AC-3")]
    fn arithmetic_metadata_keeps_oversized_requests_behind_cancellation_and_injection() {
        use core::num::NonZeroU64;

        use crate::{Cancel, CancelCause, InjectedDenial};

        for cancel_first in [false, true] {
            let cancel = Cancel::new();
            let mut meter = generous_meter().with_cancel(cancel.clone());
            admit_integer_operand_prefix(&mut meter);
            if cancel_first {
                cancel.cancel(CancelCause::Requested);
            } else {
                meter = meter.with_injected_denial(InjectedDenial {
                    point: ChargePoint::IntegerArithmeticArithmetic,
                    occurrence: NonZeroU64::new(1).unwrap(),
                });
            }
            let refusal = meter
                .charge(integer_bit_sum_charge(u64::MAX, 1))
                .unwrap_err();
            assert_eq!(
                refusal,
                crate::accounting::Incomplete {
                    charge_point: ChargePoint::IntegerArithmeticArithmetic,
                    limit_kind: LimitKind::WorkUnits,
                    limit: 1,
                    consumed: 1,
                    next_charge: Integer::one(),
                }
            );
            assert_integer_charge_prefix(&meter, 3, 1);
        }
    }

    /// `2 + 3` completes to `5` and charges the metered result.
    #[test]
    fn integer_addition_completes() {
        let mut meter = generous_meter();
        let (two, three) = (Integer::from(2_u64), Integer::from(3_u64));
        let outcome =
            evaluate_integer_arithmetic(IntegerArithmetic::Add(&two, &three), None, &mut meter);
        assert_eq!(outcome.completed(), Some(Integer::from(5_u64)));
        assert_eq!(meter.admission_count(), 3);
        assert_eq!(meter.consumed(LimitKind::WorkUnits), 3);
        assert_eq!(meter.consumed(LimitKind::ResultUnits), 1);
    }

    /// `a implies b` is false only when `a` is true and `b` is
    /// false, matching its logical definition exactly.
    #[test]
    fn implies_is_false_only_for_true_and_false() {
        let mut meter = generous_meter();
        let outcome = evaluate_boolean(BooleanConnective::Implies(true, false), &mut meter);
        assert_eq!(outcome.completed(), Some(false));
        let outcome = evaluate_boolean(BooleanConnective::Implies(false, false), &mut meter);
        assert_eq!(outcome.completed(), Some(true));
    }
}

#[cfg(test)]
#[path = "numeric/multiply_seam_tests.rs"]
mod multiply_seam_tests;

#[cfg(test)]
#[path = "numeric/integer_cursor_tests.rs"]
mod integer_cursor_tests;
