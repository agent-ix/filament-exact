// SPDX-License-Identifier: AGPL-3.0-or-later
//! Metered exact numeric kernels: `Integer`/`Int[..]` arithmetic,
//! `Rational[..]` arithmetic, numeric ordering and Boolean connectives, in the
//! `filament.value.accounting/v1` admission order.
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

use core::cmp::Ordering;
use ix_trace_rs::implements;
#[cfg(verus_keep_ghost)]
use vstd::prelude::verus_spec;

use crate::bounds::{SizeChecks, LimitKind, Bounds};
use crate::decimal::Decimal;
use crate::integer::{Integer, IntegerInterval};
use crate::outcome::{Outcome, Refusal, Stop, Undefined};
use crate::rational::{Rational, RationalDomain};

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
    bounds: &Bounds,
) -> Outcome<bool> {
    crate::value_funding::permitting(|funding| {
        crate::scalar_funding::finish(order(operator, operands, bounds, funding))
    })
}

/// Order exact numbers using the original Bounds and caller-funded native work
/// and storage, including decimal size measurement and rational products.
#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
pub fn order_numbers_with_funding<E>(
    operator: OrderingOperator,
    operands: OrderedOperands<'_>,
    bounds: &Bounds,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Outcome<bool>, crate::ValueFundingError<E>> {
    crate::scalar_funding::finish(order(
        operator,
        operands,
        bounds,
        &mut crate::value_funding::Funding::new(before),
    ))
}

#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9", "FR-418-AC-11")]
fn order<E>(
    operator: OrderingOperator,
    operands: OrderedOperands<'_>,
    bounds: &Bounds,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<bool, crate::scalar_funding::Failure<E>> {
    let occurrences = LimitKind::ValueOccurrences;
    let ordering = match operands {
        OrderedOperands::Integers(left, right) => {
            let bits = left.magnitude_bits().max(right.magnitude_bits());
            Bounds::admit_funded(
                bounds,
                SizeChecks::new()
                    .size(LimitKind::IntegerBits, bits)
                    .size(occurrences, 2),
                funding,
            )?;
            Bounds::admit_funded(
                bounds,
                SizeChecks::new().size(LimitKind::IntegerBits, bits),
                funding,
            )?;
            left.compare_funded(right, funding)?
        }
        OrderedOperands::Rationals(left, right) => {
            let bits = left.max_part_bits().max(right.max_part_bits());
            Bounds::admit_funded(
                bounds,
                SizeChecks::new()
                    .size(LimitKind::IntegerBits, bits)
                    .size(occurrences, 2),
                funding,
            )?;
            Bounds::admit_funded(
                bounds,
                SizeChecks::new().exact_size(LimitKind::IntegerBits, rational_ordering_bits_funded(left, right, funding)?),
                funding,
            )?;
            left.compare_funded(right, funding)?
        }
        OrderedOperands::Decimals(left, right) => {
            admit_decimal_order(left, right, bounds, funding)?;
            left.compare_funded(right, funding)?
        }
    };
    Bounds::admit_funded(
        bounds,
        SizeChecks::new(),
        funding,
    )?;
    Ok(operator.holds(ordering))
}

#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9", "FR-418-AC-11")]
pub(crate) fn admit_decimal_order<E>(
    left: &Decimal,
    right: &Decimal,
    bounds: &Bounds,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<(), crate::scalar_funding::Failure<E>> {
    let occurrences = LimitKind::ValueOccurrences;
    let (left_repr, right_repr) = (left.representation(), right.representation());
    let (left_coefficient, right_coefficient) = (left_repr.coefficient(), right_repr.coefficient());
    Bounds::admit_funded(
        bounds,
        SizeChecks::new()
            .size(LimitKind::IntegerBits, left_coefficient
                    .magnitude_bits()
                    .max(right_coefficient.magnitude_bits()))
            .size(LimitKind::DecimalDigits, left_coefficient
                    .decimal_digits_funded(funding)?
                    .max(right_coefficient.decimal_digits_funded(funding)?))
            .size(occurrences, 2),
        funding,
    )?;
    let (left_scale, right_scale) = (u64::from(left_repr.scale()), u64::from(right_repr.scale()));
    let aligned = left_scale.max(right_scale);
    let (left_shift, right_shift) = (aligned - left_scale, aligned - right_scale);
    Bounds::admit_funded(
        bounds,
        SizeChecks::new()
            .size(LimitKind::ScaleExpansion, left_shift.max(right_shift))
            .exact_size(LimitKind::IntegerBits, crate::decimal::sbits_funded(left_coefficient, left_shift, funding)?.max(
                    crate::decimal::sbits_funded(right_coefficient, right_shift, funding)?,
                ))
            .exact_size(LimitKind::DecimalDigits, crate::decimal::sdigits_funded(left_coefficient, left_shift, funding)?.max(
                    crate::decimal::sdigits_funded(right_coefficient, right_shift, funding)?,
                )),
        funding,
    )?;
    Ok(())
}

// Arithmetic admission amounts: one function per admission point, so an amount rule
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

/// The `integer-arithmetic.arithmetic` admission, derived from operand sizes:
/// `bits(a)+bits(b)` for `*`, `max(bits(a),bits(b))+1` for `+` and `-`, and
/// `bits(a)` for unary `-`.
fn integer_arithmetic_admission(operation: IntegerArithmetic<'_>) -> SizeChecks {
    let (left, right) = match operation {
        IntegerArithmetic::Add(left, right) | IntegerArithmetic::Subtract(left, right) => {
            (left.magnitude_bits().max(right.magnitude_bits()), 1)
        }
        IntegerArithmetic::Multiply(left, right) => (left.magnitude_bits(), right.magnitude_bits()),
        IntegerArithmetic::Negate(operand) => (operand.magnitude_bits(), 0),
    };
    integer_bit_sum_admission(left, right)
}

// Two u64 bit counts sum to at most 2^65 - 2, exactly representable in i128.
// Widen before addition; oversized amounts remain exact requests to the Bounds.
fn integer_bit_sum_admission(left: u64, right: u64) -> SizeChecks {
    let amount = i128::from(left) + i128::from(right);
    let admission = SizeChecks::new();
    match u64::try_from(amount) {
        Ok(amount) => admission.size(LimitKind::IntegerBits, amount),
        Err(_) => admission.exact_size(LimitKind::IntegerBits, Integer::from(amount)),
    }
}

/// The `integer_bits` amount of `rational-arithmetic.arithmetic` for `a/b`
/// and `c/d`: `max(N,D)`, with `N` and `D` bounding the unreduced parts, and
/// `max(bits(a),bits(b))` for unary `-`. A caller's
/// `unit.rational-arithmetic` admission can reuse it, sized before the event.
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
pub fn rational_arithmetic_bits(operation: RationalArithmetic<'_>) -> Integer {
    crate::value_funding::permitting(|funding| rational_arithmetic_bits_funded(operation, funding))
}

/// Derive the raw Rational arithmetic size through the original caller.
/// This admits sizing work and initialized numeric temporaries without a Bounds
/// or semantic admission, so a unit operation can retain its own admission schedule.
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

/// Evaluate integer arithmetic: `integer-arithmetic.operands`,
/// `integer-arithmetic.arithmetic`, the uncharged membership of an optional
/// result bound, then `integer-arithmetic.result-retain`.
#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
pub fn evaluate_integer_arithmetic(
    operation: IntegerArithmetic<'_>,
    bound: Option<&IntegerInterval>,
    bounds: &Bounds,
) -> Outcome<Integer> {
    crate::value_funding::permitting(|funding| {
        crate::scalar_funding::finish(integer_arithmetic(operation, bound, bounds, funding))
    })
}

/// Evaluate native integer arithmetic with the original semantic Bounds and
/// caller funding for actual work, output and refusal storage.
#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
pub fn evaluate_integer_arithmetic_with_funding<E>(
    operation: IntegerArithmetic<'_>,
    bound: Option<&IntegerInterval>,
    bounds: &Bounds,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Outcome<Integer>, crate::ValueFundingError<E>> {
    crate::scalar_funding::finish(integer_arithmetic(
        operation,
        bound,
        bounds,
        &mut crate::value_funding::Funding::new(before),
    ))
}

#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
fn integer_arithmetic<E>(
    operation: IntegerArithmetic<'_>,
    bound: Option<&IntegerInterval>,
    bounds: &Bounds,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<Integer, crate::scalar_funding::Failure<E>> {
    let (bits, count) = match operation {
        IntegerArithmetic::Add(left, right)
        | IntegerArithmetic::Subtract(left, right)
        | IntegerArithmetic::Multiply(left, right) => {
            (left.magnitude_bits().max(right.magnitude_bits()), 2)
        }
        IntegerArithmetic::Negate(operand) => (operand.magnitude_bits(), 1),
    };
    Bounds::admit_funded(
        bounds,
        SizeChecks::new()
            .size(LimitKind::IntegerBits, bits)
            .size(LimitKind::ValueOccurrences, count),
        funding,
    )?;
    Bounds::admit_funded(bounds, integer_arithmetic_admission(operation), funding)?;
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
            return Err(Stop::Semantic(crate::SemanticStop::Refused(Refusal::IntegerOutOfDomain { target })).into());
        }
    }
    Bounds::admit_funded(
        bounds,
        SizeChecks::new(),
        funding,
    )?;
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
    bounds: &Bounds,
) -> Outcome<Rational> {
    crate::value_funding::permitting(|funding| {
        crate::scalar_funding::finish(rational_arithmetic(operation, domain, bounds, funding))
    })
}

/// Evaluate rational arithmetic through the original scalar Bounds and caller
/// funding, retaining semantic outcomes separately from funding failure.
#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
pub fn evaluate_rational_arithmetic_with_funding<E>(
    operation: RationalArithmetic<'_>,
    domain: Option<&RationalDomain>,
    bounds: &Bounds,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Outcome<Rational>, crate::ValueFundingError<E>> {
    crate::scalar_funding::finish(rational_arithmetic(
        operation,
        domain,
        bounds,
        &mut crate::value_funding::Funding::new(before),
    ))
}

#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9", "FR-418-AC-11")]
fn rational_arithmetic<E>(
    operation: RationalArithmetic<'_>,
    domain: Option<&RationalDomain>,
    bounds: &Bounds,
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
    Bounds::admit_funded(
        bounds,
        SizeChecks::new()
            .size(LimitKind::IntegerBits, bits)
            .size(LimitKind::ValueOccurrences, count),
        funding,
    )?;
    if let RationalArithmetic::Divide(_, divisor) = operation {
        if divisor.is_zero() {
            return Err(Stop::Semantic(crate::SemanticStop::Undefined(Undefined::DivisionByZero)).into());
        }
    }
    Bounds::admit_funded(
        bounds,
        SizeChecks::new().exact_size(LimitKind::IntegerBits, rational_arithmetic_bits_funded(operation, funding)?),
        funding,
    )?;
    let (numerator, denominator) = Rational::arithmetic_parts_funded(operation, funding)?;
    finish_rational_funded(&numerator, &denominator, domain, bounds, funding)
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
    bounds: &Bounds,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Outcome<Rational>, crate::ValueFundingError<E>> {
    crate::scalar_funding::finish(finish_rational_funded(
        &Integer::from(numerator),
        &Integer::from(denominator),
        domain,
        bounds,
        &mut crate::value_funding::Funding::new(before),
    ))
}

#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9", "FR-418-AC-11")]
fn finish_rational_funded<E>(
    numerator: &Integer,
    denominator: &Integer,
    domain: Option<&RationalDomain>,
    bounds: &Bounds,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<Rational, crate::scalar_funding::Failure<E>> {
    Bounds::admit_funded(
        bounds,
        SizeChecks::new().size(LimitKind::IntegerBits, numerator.magnitude_bits().max(denominator.magnitude_bits())),
        funding,
    )?;
    let result = Rational::normalize_funded(numerator, denominator, funding)?
        .map_err(|_| Stop::Semantic(crate::SemanticStop::Undefined(Undefined::DivisionByZero)))?;
    if let Some(domain) = domain {
        if !domain.contains_funded(&result, funding)? {
            let target = domain.copy_funded(funding)?;
            let target = funding.boxed(target)?;
            return Err(Stop::Semantic(crate::SemanticStop::Refused(Refusal::RationalOutOfDomain { target })).into());
        }
    }
    Bounds::admit_funded(
        bounds,
        SizeChecks::new(),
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

/// Decide a connective, then admission `boolean.result-retain`.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub fn evaluate_boolean(connective: BooleanConnective, bounds: &Bounds) -> Outcome<bool> {
    crate::value_funding::permitting(|funding| {
        crate::scalar_funding::finish(evaluate_boolean_funded(connective, bounds, funding))
    })
}

/// Decide the connective and admit actual result-retention metadata through
/// the original caller, keeping the existing Boolean semantic admission.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub fn evaluate_boolean_with_funding<E>(
    connective: BooleanConnective,
    bounds: &Bounds,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Outcome<bool>, crate::ValueFundingError<E>> {
    crate::scalar_funding::finish(evaluate_boolean_funded(
        connective,
        bounds,
        &mut crate::value_funding::Funding::new(before),
    ))
}
#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn evaluate_boolean_funded<E>(
    connective: BooleanConnective,
    bounds: &Bounds,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<bool, crate::scalar_funding::Failure<E>> {
    funding.work(1)?;
    let result = match connective {
        BooleanConnective::And(left, right) => left && right,
        BooleanConnective::Or(left, right) => left || right,
        BooleanConnective::Implies(left, right) => !left || right,
        BooleanConnective::Not(operand) => !operand,
    };
    retain_boolean_funded(result, bounds, funding)
}

/// SizeChecks `boolean.result-retain` for a decided connective result.
///
/// `pub`, not `pub(crate)`: a caller's own `and`/`or` short-circuit
/// evaluation, which
/// cannot call the full [`evaluate_boolean`] dispatch because it may not
/// have evaluated its second operand, retains its already-decided `bool`
/// through this function directly -- the same `OrderingOperator::holds`/
/// `TextProfile::length` reasoning already applied: a pure
/// metering admission over an already-decided value, so widening it exposes no
/// unmetered computation.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub fn retain_boolean(
    result: bool,
    bounds: &Bounds,
) -> Result<bool, Stop> {
    bounds.admit(SizeChecks::new())?;
    Ok(result)
}

/// Retain an already-decided Boolean, admitting native Bounds capture storage.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub fn retain_boolean_with_funding<E>(
    result: bool,
    bounds: &Bounds,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Result<bool, Stop>, crate::ValueFundingError<E>> {
    crate::scalar_funding::stopped(retain_boolean_funded(
        result,
        bounds,
        &mut crate::value_funding::Funding::new(before),
    ))
}
#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn retain_boolean_funded<E>(
    result: bool,
    bounds: &Bounds,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<bool, crate::scalar_funding::Failure<E>> {
    Bounds::admit_funded(
        bounds,
        SizeChecks::new(),
        funding,
    )?;
    Ok(result)
}

#[cfg(test)]
mod tests {

    use ix_trace_rs::trace;

    use super::*;
    use crate::accounting::ScalarLimits;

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
