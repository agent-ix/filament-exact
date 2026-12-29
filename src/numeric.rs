// SPDX-License-Identifier: AGPL-3.0-or-later
//! Bounded exact integer, rational and decimal arithmetic and numeric ordering.
//!
//! Each operation checks operands and its actual result independently of raw
//! intermediate workspace; scale alignment uses checked expansion and storage.
//! Boolean operations admit their single occurrence without allocation.

use core::cmp::Ordering;
use ix_trace_rs::implements;
#[cfg(verus_keep_ghost)]
use vstd::prelude::verus_spec;

use crate::bounds::{Bounds, LimitKind, SizeChecks};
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

/// Order exact numbers after operand and workspace admission.
#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
pub fn order_numbers(
    operator: OrderingOperator,
    operands: OrderedOperands<'_>,
    bounds: &Bounds,
) -> Outcome<bool> {
    crate::value_traversal::scalar(bounds, |traversal| {
        crate::operation_result::finish(order(operator, operands, bounds, traversal))
    })
}

#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
fn order<E>(
    operator: OrderingOperator,
    operands: OrderedOperands<'_>,
    bounds: &Bounds,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<bool, crate::operation_result::Failure<E>> {
    let occurrences = LimitKind::ValueOccurrences;
    let ordering = match operands {
        OrderedOperands::Integers(left, right) => {
            let bits = left.magnitude_bits().max(right.magnitude_bits());
            Bounds::admit_with_traversal(
                bounds,
                SizeChecks::new()
                    .size(LimitKind::IntegerBits, bits)
                    .size(occurrences, 1),
                traversal,
            )?;
            left.compare_with_traversal(right, traversal)?
        }
        OrderedOperands::Rationals(left, right) => {
            let bits = left.max_part_bits().max(right.max_part_bits());
            Bounds::admit_with_traversal(
                bounds,
                SizeChecks::new()
                    .size(LimitKind::IntegerBits, bits)
                    .size(occurrences, 1),
                traversal,
            )?;
            left.compare_with_traversal(right, traversal)?
        }
        OrderedOperands::Decimals(left, right) => {
            admit_decimal_order(left, right, bounds, traversal)?;
            left.compare_with_traversal(right, traversal)?
        }
    };
    Ok(operator.holds(ordering))
}

#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
pub(crate) fn admit_decimal_order<E>(
    left: &Decimal,
    right: &Decimal,
    bounds: &Bounds,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<(), crate::operation_result::Failure<E>> {
    traversal.observe(bounds.cancel().clone());
    let occurrences = LimitKind::ValueOccurrences;
    let (left_repr, right_repr) = (left.representation(), right.representation());
    let (left_coefficient, right_coefficient) = (left_repr.coefficient(), right_repr.coefficient());
    bounds.check(
        LimitKind::IntegerBits,
        left_coefficient
            .magnitude_bits()
            .max(right_coefficient.magnitude_bits()),
    )?;
    Bounds::admit_with_traversal(
        bounds,
        SizeChecks::new()
            .size(
                LimitKind::IntegerBits,
                left_coefficient
                    .magnitude_bits()
                    .max(right_coefficient.magnitude_bits()),
            )
            .size(
                LimitKind::DecimalDigits,
                left_coefficient
                    .decimal_digits_with_traversal(traversal)?
                    .max(right_coefficient.decimal_digits_with_traversal(traversal)?),
            )
            .size(occurrences, 1),
        traversal,
    )?;
    let (left_scale, right_scale) = (u64::from(left_repr.scale()), u64::from(right_repr.scale()));
    let aligned = left_scale.max(right_scale);
    let (left_shift, right_shift) = (aligned - left_scale, aligned - right_scale);
    bounds.check(LimitKind::ScaleExpansion, left_shift.max(right_shift))?;
    Ok(())
}

// Arithmetic admission amounts: one function per admission point, so an amount rule
// changes in exactly one place. Every amount derives from operand sizes.

/// `bits(n)` as a newly initialized exact amount.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn bits_with_traversal<E>(
    value: &Integer,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<Integer, crate::OperationError<E>> {
    traversal.integer_units(value.magnitude_bits())
}

/// Move the larger sizing amount, retaining the native max tie choice.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn max_size_with_traversal<E>(
    left: Integer,
    right: Integer,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<Integer, crate::OperationError<E>> {
    Ok(if left.compare_with_traversal(&right, traversal)?.is_gt() {
        left
    } else {
        right
    })
}

/// The shared native `max(bits(a)+bits(d), bits(c)+bits(b))` owner.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub(crate) fn rational_ordering_bits_with_traversal<E>(
    left: &Rational,
    right: &Rational,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<Integer, crate::OperationError<E>> {
    let first = cross_bits_with_traversal(left, right, traversal)?;
    let second = cross_bits_with_traversal(right, left, traversal)?;
    max_size_with_traversal(first, second, traversal)
}

/// `bits(a)+bits(d)` for `a/b` and `c/d`.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn cross_bits_with_traversal<E>(
    left: &Rational,
    right: &Rational,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<Integer, crate::OperationError<E>> {
    let numerator = bits_with_traversal(left.numerator(), traversal)?;
    let denominator = bits_with_traversal(right.denominator(), traversal)?;
    traversal.add(&numerator, &denominator)
}

/// The `integer_bits` amount of `rational-arithmetic.arithmetic` for `a/b`
/// and `c/d`: `max(N,D)`, with `N` and `D` bounding the unreduced parts, and
/// `max(bits(a),bits(b))` for unary `-`. A caller's
/// `unit.rational-arithmetic` admission can reuse it, sized before the event.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub(crate) fn rational_arithmetic_bits(operation: RationalArithmetic<'_>) -> Integer {
    crate::value_traversal::permitting(|traversal| {
        rational_arithmetic_bits_with_traversal(operation, traversal)
    })
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn rational_arithmetic_bits_with_traversal<E>(
    operation: RationalArithmetic<'_>,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<Integer, crate::OperationError<E>> {
    let (numerator, denominator) = match operation {
        RationalArithmetic::Multiply(left, right) => {
            let a = bits_with_traversal(left.numerator(), traversal)?;
            let c = bits_with_traversal(right.numerator(), traversal)?;
            let numerator = traversal.add(&a, &c)?;
            let b = bits_with_traversal(left.denominator(), traversal)?;
            let d = bits_with_traversal(right.denominator(), traversal)?;
            (numerator, traversal.add(&b, &d)?)
        }
        RationalArithmetic::Divide(left, right) => {
            let numerator = cross_bits_with_traversal(left, right, traversal)?;
            let b = bits_with_traversal(left.denominator(), traversal)?;
            let c = bits_with_traversal(right.numerator(), traversal)?;
            (numerator, traversal.add(&b, &c)?)
        }
        RationalArithmetic::Add(left, right) | RationalArithmetic::Subtract(left, right) => {
            let cross = rational_ordering_bits_with_traversal(left, right, traversal)?;
            let numerator = traversal.add(&cross, &Integer::one())?;
            let b = bits_with_traversal(left.denominator(), traversal)?;
            let d = bits_with_traversal(right.denominator(), traversal)?;
            (numerator, traversal.add(&b, &d)?)
        }
        RationalArithmetic::Negate(operand) => (
            bits_with_traversal(operand.numerator(), traversal)?,
            bits_with_traversal(operand.denominator(), traversal)?,
        ),
    };
    max_size_with_traversal(numerator, denominator, traversal)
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

/// Evaluate integer arithmetic using operand admission, raw workspace, actual result bits and declared-domain failure precedence.
#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
pub fn evaluate_integer_arithmetic(
    operation: IntegerArithmetic<'_>,
    bound: Option<&IntegerInterval>,
    bounds: &Bounds,
) -> Outcome<Integer> {
    evaluate_integer_arithmetic_with(
        operation,
        bound,
        bounds,
        crate::native_integer::widened_i64_product,
    )
}

pub(crate) fn evaluate_integer_arithmetic_with(
    operation: IntegerArithmetic<'_>,
    bound: Option<&IntegerInterval>,
    bounds: &Bounds,
    multiply: impl FnOnce(i64, i64) -> i128,
) -> Outcome<Integer> {
    crate::value_traversal::scalar(bounds, |traversal| {
        crate::operation_result::finish(integer_arithmetic_with(
            operation, bound, bounds, traversal, multiply,
        ))
    })
}

#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9", "FR-418-AC-17")]
pub(crate) fn integer_arithmetic<E>(
    operation: IntegerArithmetic<'_>,
    bound: Option<&IntegerInterval>,
    bounds: &Bounds,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<Integer, crate::operation_result::Failure<E>> {
    integer_arithmetic_with(
        operation,
        bound,
        bounds,
        traversal,
        crate::native_integer::widened_i64_product,
    )
}

#[implements("FR-397-AC-9")]
pub(crate) fn integer_arithmetic_with<E>(
    operation: IntegerArithmetic<'_>,
    bound: Option<&IntegerInterval>,
    bounds: &Bounds,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
    multiply: impl FnOnce(i64, i64) -> i128,
) -> Result<Integer, crate::operation_result::Failure<E>> {
    let bits = match operation {
        IntegerArithmetic::Add(left, right)
        | IntegerArithmetic::Subtract(left, right)
        | IntegerArithmetic::Multiply(left, right) => {
            left.magnitude_bits().max(right.magnitude_bits())
        }
        IntegerArithmetic::Negate(operand) => operand.magnitude_bits(),
    };
    Bounds::admit_with_traversal(
        bounds,
        SizeChecks::new()
            .size(LimitKind::IntegerBits, bits)
            .size(LimitKind::ValueOccurrences, 1),
        traversal,
    )?;
    if let IntegerArithmetic::Multiply(left, right) = operation {
        if !left.is_zero() && !right.is_zero() {
            let lower = u128::from(left.magnitude_bits()) + u128::from(right.magnitude_bits()) - 1;
            bounds.check_needed(
                LimitKind::IntegerBits,
                u64::try_from(lower).map_or(crate::Needed::Unrepresentable, crate::Needed::AtLeast),
            )?;
        }
    }
    let result = match operation {
        IntegerArithmetic::Add(left, right) => traversal.add(left, right)?,
        IntegerArithmetic::Subtract(left, right) => traversal.subtract(left, right)?,
        IntegerArithmetic::Negate(operand) => traversal.subtract(&Integer::zero(), operand)?,
        IntegerArithmetic::Multiply(left, right) => {
            traversal.multiply_with(left, right, multiply)?
        }
    };
    bounds.check(LimitKind::IntegerBits, result.magnitude_bits())?;
    if let Some(bound) = bound {
        let inside = if matches!(operation, IntegerArithmetic::Multiply(..)) {
            match (
                result.native(),
                bound.lower().native(),
                bound.upper().native(),
            ) {
                (Some(value), Some(lower), Some(upper)) => {
                    crate::native_integer::i128_interval_contains(value, lower, upper)
                }
                _ => bound.contains_with_traversal(&result, traversal)?,
            }
        } else {
            bound.contains_with_traversal(&result, traversal)?
        };
        if !inside {
            let target = bound.copy_with_traversal(traversal)?;
            let target = traversal.boxed(target)?;
            return Err(Stop::Semantic(crate::SemanticStop::Refused(
                Refusal::IntegerOutOfDomain { target },
            ))
            .into());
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

/// Evaluate rational arithmetic with operand admission, zero-divisor checks, raw and reduction workspace, actual result and declared-domain failure precedence.
#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
pub fn evaluate_rational_arithmetic(
    operation: RationalArithmetic<'_>,
    domain: Option<&RationalDomain>,
    bounds: &Bounds,
) -> Outcome<Rational> {
    crate::value_traversal::scalar(bounds, |traversal| {
        crate::operation_result::finish(rational_arithmetic(operation, domain, bounds, traversal))
    })
}

/// Return `prefix + left × right` under the caller's bounds.
///
/// The reduced product must fit even when adding it to the prefix would
/// cancel it. A caller can therefore admit each term in source order.
#[implements("FR-418-AC-36")]
pub fn evaluate_rational_product_prefix(
    prefix: &Rational,
    left: &Rational,
    right: &Rational,
    bounds: &Bounds,
) -> Outcome<Rational> {
    crate::value_traversal::scalar(bounds, |traversal| {
        crate::operation_result::finish((|| {
            for bits in [
                prefix.max_part_bits(),
                left.max_part_bits().max(right.max_part_bits()),
            ] {
                Bounds::admit_with_traversal(
                    bounds,
                    SizeChecks::new()
                        .size(LimitKind::IntegerBits, bits)
                        .size(LimitKind::ValueOccurrences, 1),
                    traversal,
                )?;
            }
            let product = left.certificate_product_with_traversal(right, traversal)?;
            bounds.check(LimitKind::IntegerBits, product.max_part_bits())?;
            let sum = if prefix.is_zero() {
                product
            } else if product.is_zero() {
                traversal.copy_rational(prefix)?
            } else if prefix.equal_with_traversal(&product, traversal)? {
                prefix.certificate_double_with_traversal(traversal)?
            } else {
                rational_arithmetic(
                    RationalArithmetic::Add(prefix, &product),
                    None,
                    bounds,
                    traversal,
                )?
            };
            bounds.check(LimitKind::IntegerBits, sum.max_part_bits())?;
            Ok(sum)
        })())
    })
}

/// Verify that the supplied value equals the exact sum of the supplied products.
///
/// Checks the supplied value, every factor, each reduced product and each
/// reduced prefix against the caller's bounds. An unequal value yields
/// `Completed(false)`. Cancellation during traversal is returned as a stop.
#[implements("FR-418-AC-35")]
pub fn verify_rational_sum_of_products(
    terms: &[(&Rational, &Rational)],
    expected: &Rational,
    bounds: &Bounds,
) -> Outcome<bool> {
    crate::value_traversal::scalar(bounds, |traversal| {
        crate::operation_result::finish((|| {
            Bounds::admit_with_traversal(
                bounds,
                SizeChecks::new()
                    .size(LimitKind::IntegerBits, expected.max_part_bits())
                    .size(LimitKind::ValueOccurrences, 1),
                traversal,
            )?;
            let mut sum: Option<Rational> = None;
            for (index, &(left, right)) in terms.iter().enumerate() {
                if index != 0 && index % 256 == 0 {
                    traversal.poll()?;
                }
                Bounds::admit_with_traversal(
                    bounds,
                    SizeChecks::new()
                        .size(
                            LimitKind::IntegerBits,
                            left.max_part_bits().max(right.max_part_bits()),
                        )
                        .size(LimitKind::ValueOccurrences, 1),
                    traversal,
                )?;
                let product = left.certificate_product_with_traversal(right, traversal)?;
                bounds.check(LimitKind::IntegerBits, product.max_part_bits())?;
                if product.is_zero() {
                    continue;
                }
                sum = Some(match sum {
                    None => product,
                    Some(previous) if previous.is_zero() => product,
                    Some(previous) => {
                        if previous.equal_with_traversal(&product, traversal)? {
                            previous.certificate_double_with_traversal(traversal)?
                        } else {
                            rational_arithmetic(
                                RationalArithmetic::Add(&previous, &product),
                                None,
                                bounds,
                                traversal,
                            )?
                        }
                    }
                });
                if let Some(prefix) = &sum {
                    bounds.check(LimitKind::IntegerBits, prefix.max_part_bits())?;
                }
            }
            let equal = match sum {
                None => expected.is_zero(),
                Some(sum) => sum.equal_with_traversal(expected, traversal)?,
            };
            Ok(equal)
        })())
    })
}

#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9", "FR-418-AC-17")]
fn rational_arithmetic<E>(
    operation: RationalArithmetic<'_>,
    domain: Option<&RationalDomain>,
    bounds: &Bounds,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<Rational, crate::operation_result::Failure<E>> {
    let bits = match operation {
        RationalArithmetic::Add(left, right)
        | RationalArithmetic::Subtract(left, right)
        | RationalArithmetic::Multiply(left, right)
        | RationalArithmetic::Divide(left, right) => {
            left.max_part_bits().max(right.max_part_bits())
        }
        RationalArithmetic::Negate(operand) => operand.max_part_bits(),
    };
    Bounds::admit_with_traversal(
        bounds,
        SizeChecks::new()
            .size(LimitKind::IntegerBits, bits)
            .size(LimitKind::ValueOccurrences, 1),
        traversal,
    )?;
    if let RationalArithmetic::Divide(_, divisor) = operation {
        if divisor.is_zero() {
            return Err(
                Stop::Semantic(crate::SemanticStop::Undefined(Undefined::DivisionByZero)).into(),
            );
        }
    }
    let (numerator, denominator) = Rational::arithmetic_parts_with_traversal(operation, traversal)?;
    finish_rational_with_traversal(&numerator, &denominator, domain, bounds, traversal)
}

/// Reduce admitted machine parts under the supplied bounds and workspace; check the canonical result and declared target before publication.
#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
pub fn finish_rational_arithmetic(
    numerator: i128,
    denominator: i128,
    domain: Option<&RationalDomain>,
    bounds: &Bounds,
) -> Outcome<Rational> {
    crate::value_traversal::scalar(bounds, |traversal| {
        crate::operation_result::finish(finish_rational_with_traversal(
            &Integer::from(numerator),
            &Integer::from(denominator),
            domain,
            bounds,
            traversal,
        ))
    })
}

#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
fn finish_rational_with_traversal<E>(
    numerator: &Integer,
    denominator: &Integer,
    domain: Option<&RationalDomain>,
    bounds: &Bounds,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<Rational, crate::operation_result::Failure<E>> {
    traversal.observe(bounds.cancel().clone());
    let result = Rational::normalize_with_traversal(numerator, denominator, traversal)?
        .map_err(|_| Stop::Semantic(crate::SemanticStop::Undefined(Undefined::DivisionByZero)))?;
    bounds.check(LimitKind::IntegerBits, result.max_part_bits())?;
    if let Some(domain) = domain {
        if !domain.contains_with_traversal(&result, traversal)? {
            let target = domain.copy_with_traversal(traversal)?;
            let target = traversal.boxed(target)?;
            return Err(Stop::Semantic(crate::SemanticStop::Refused(
                Refusal::RationalOutOfDomain { target },
            ))
            .into());
        }
    }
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

/// Check one Boolean occurrence and decide the connective.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub fn evaluate_boolean(connective: BooleanConnective, bounds: &Bounds) -> Outcome<bool> {
    Outcome::from_stop(
        bounds
            .admit(SizeChecks::one(LimitKind::ValueOccurrences, 1))
            .map(|()| match connective {
                BooleanConnective::And(left, right) => left && right,
                BooleanConnective::Or(left, right) => left || right,
                BooleanConnective::Implies(left, right) => !left || right,
                BooleanConnective::Not(operand) => !operand,
            }),
    )
}

#[cfg(test)]
mod tests {

    use ix_trace_rs::trace;

    use super::*;
    use crate::ValueLimits;

    fn generous_meter() -> Bounds {
        Bounds::new(
            ValueLimits {
                integer_bits: u64::MAX,
                decimal_digits: u64::MAX,
                scale_expansion: u64::MAX,
                text_input_bytes: u64::MAX,
                text_scalars: u64::MAX,
                normalized_scalars: u64::MAX,
                unit_edges: u64::MAX,
                value_occurrences: u64::MAX,
            },
            crate::Cancel::new(),
        )
    }

    fn certificate_fraction(numerator: i64, denominator: i64) -> Rational {
        Rational::new(numerator.into(), denominator.into()).unwrap()
    }

    fn certificate_wide_factors() -> (Rational, Rational, Rational) {
        use num_bigint::BigInt;

        let left = certificate_fraction(-3, 5);
        let numerator = BigInt::from(5).pow(100);
        let denominator = BigInt::from(1) << 256;
        let right = Rational::new(
            Integer::from_big(&numerator * 5),
            Integer::from_big(&denominator * 3),
        )
        .unwrap();
        let product = Rational::new(
            Integer::from_big(-numerator),
            Integer::from_big(denominator),
        )
        .unwrap();
        (left, right, product)
    }

    #[trace("FR-418-AC-36")]
    #[test]
    fn rational_certificate_prefix_matches_ordered_arithmetic() {
        use crate::integer::limbs::phase_probe::{self, Phase};

        let (left, right, product) = certificate_wide_factors();
        let zero = certificate_fraction(0, 1);
        let third = certificate_fraction(1, 3);
        let bounds = generous_meter();
        let storage = crate::StorageBudget::new(crate::StorageClass::Workspace, 4096);
        for (prefix, a, b) in [
            (&zero, &left, &right),
            (&product, &right, &left),
            (&product, &zero, &right),
            (&third, &left, &third),
            (&third, &third, &certificate_fraction(1, 1)),
        ] {
            let expected = prefix.add(&a.mul(b));
            phase_probe::reset();
            assert_eq!(
                evaluate_rational_product_prefix(prefix, a, b, &bounds),
                Outcome::Completed(expected),
            );
            assert_eq!(phase_probe::count(Phase::Gcd), 0);
            assert_eq!(storage.live(), 0);
        }
    }

    #[trace("FR-418-AC-36")]
    #[test]
    fn rational_certificate_prefix_funds_wide_unequal_addition() {
        let (_, _, prefix) = certificate_wide_factors();
        let one = certificate_fraction(1, 1);
        let bounds = generous_meter();
        let storage = crate::StorageBudget::new(crate::StorageClass::Workspace, 4096);
        assert_eq!(
            evaluate_rational_product_prefix(&prefix, &one, &one, &bounds),
            Outcome::Completed(prefix.add(&one)),
        );
        assert_eq!(storage.live(), 0);

        // The inline product succeeds without storage. Only adding the wide
        // prefix needs a limb block under this caller's owner.
        let empty = crate::StorageBudget::new(crate::StorageClass::Workspace, 0);
        let zero = certificate_fraction(0, 1);
        assert_eq!(
            evaluate_rational_product_prefix(&zero, &one, &one, &bounds),
            Outcome::Completed(certificate_fraction(1, 1)),
        );
        assert!(matches!(
            evaluate_rational_product_prefix(&prefix, &one, &one, &bounds),
            Outcome::Stopped(Stop::Physical(crate::PhysicalStop::WorkspaceLimit {
                class: crate::StorageClass::Workspace,
                bound: 0,
                requested: crate::Needed::Exact(1..),
            }))
        ));
        assert_eq!(empty.live(), 0);
    }

    #[trace("FR-418-AC-36")]
    #[test]
    fn rational_certificate_prefix_preserves_stops_and_releases_storage() {
        let zero = certificate_fraction(0, 1);
        let one = certificate_fraction(1, 1);
        let four = certificate_fraction(4, 1);
        let seven = certificate_fraction(7, 1);
        let offset = certificate_fraction(-20, 1);
        let storage = crate::StorageBudget::new(crate::StorageClass::Workspace, 4096);
        for (prefix, a, b, bound, needed) in [
            (&four, &zero, &zero, 2, 3),
            (&zero, &zero, &four, 2, 3),
            // The final result 29 fits in five bits, but the product 49 does not.
            (&offset, &seven, &seven, 5, 6),
            (&four, &four, &one, 3, 4),
        ] {
            let bounds = Bounds::new(
                ValueLimits {
                    integer_bits: bound,
                    ..*generous_meter().limits()
                },
                crate::Cancel::new(),
            );
            assert_eq!(
                evaluate_rational_product_prefix(prefix, a, b, &bounds),
                Outcome::Stopped(Stop::ValueLimit {
                    limit: LimitKind::IntegerBits,
                    bound,
                    needed: crate::Needed::Exact(needed),
                }),
            );
            assert_eq!(storage.live(), 0);
        }
        let (left, right, product) = certificate_wide_factors();
        let bounds = generous_meter();
        let limited = crate::StorageBudget::new(crate::StorageClass::Workspace, 40);
        assert!(matches!(
            evaluate_rational_product_prefix(&zero, &left, &right, &bounds),
            Outcome::Stopped(Stop::Physical(crate::PhysicalStop::WorkspaceLimit {
                bound: 40,
                requested: crate::Needed::Exact(72),
                ..
            }))
        ));
        assert_eq!(limited.live(), 0);
        bounds.cancel().cancel(crate::CancelCause::Deadline);
        assert_eq!(
            evaluate_rational_product_prefix(&product, &zero, &right, &bounds),
            Outcome::Stopped(Stop::Cancelled {
                cause: crate::CancelCause::Deadline
            }),
        );
        assert_eq!(storage.live(), 0);
    }

    #[trace("FR-418-AC-35")]
    #[test]
    fn rational_certificate_matches_signed_wide_products_and_doubles() {
        use crate::integer::limbs::phase_probe::{self, Phase};

        let (left, right, product) = certificate_wide_factors();
        use num_bigint::BigInt;
        let wide_numerator = Integer::from_big(BigInt::from(1_u8) << 256usize | BigInt::from(1_u8));
        let wide_denominator =
            Integer::from_big(BigInt::from(1_u8) << 257usize | BigInt::from(1_u8));
        let wide = Rational::new(wide_numerator.clone(), wide_denominator.clone()).unwrap();
        let reciprocal = Rational::new(wide_denominator, wide_numerator).unwrap();
        let one = certificate_fraction(1, 1);
        let bounds = generous_meter();
        let storage = crate::StorageBudget::new(crate::StorageClass::Workspace, 4096);
        assert_eq!(
            verify_rational_sum_of_products(&[(&wide, &reciprocal)], &one, &bounds),
            Outcome::Completed(true),
        );
        assert_eq!(storage.live(), 0);
        let zero = certificate_fraction(0, 1);
        let doubled = product.add(&product);
        let bounds = generous_meter();
        let storage = crate::StorageBudget::new(crate::StorageClass::Workspace, 4096);
        for (expected, matched) in [(&doubled, true), (&product, false)] {
            phase_probe::reset();
            let terms = [(&zero, &right), (&left, &right), (&right, &left)];
            assert_eq!(
                verify_rational_sum_of_products(&terms, expected, &bounds),
                Outcome::Completed(matched),
            );
            assert_eq!(phase_probe::count(Phase::Gcd), 0);
            assert_eq!(storage.live(), 0);
        }
    }

    #[trace("FR-418-AC-35")]
    #[test]
    fn rational_certificate_handles_empty_and_general_sums() {
        let bounds = generous_meter();
        let storage = crate::StorageBudget::new(crate::StorageClass::Workspace, 64);
        let zero = certificate_fraction(0, 1);
        let one = certificate_fraction(1, 1);
        let half = certificate_fraction(1, 2);
        let third = certificate_fraction(1, 3);
        let sixths = certificate_fraction(5, 6);
        let two_thirds = certificate_fraction(2, 3);
        let negative_half = certificate_fraction(-1, 2);
        for (terms, expected) in [
            (&[][..], &zero),
            (&[(&half, &one), (&third, &one)][..], &sixths),
            (&[(&third, &one), (&third, &one)][..], &two_thirds),
            (&[(&half, &one), (&negative_half, &one)][..], &zero),
        ] {
            assert_eq!(
                verify_rational_sum_of_products(terms, expected, &bounds),
                Outcome::Completed(true),
            );
        }
    }

    #[trace("FR-418-AC-35")]
    #[test]
    fn rational_certificate_checks_operand_product_and_prefix_bounds() {
        let bounds_at = |integer_bits| {
            Bounds::new(
                ValueLimits {
                    integer_bits,
                    ..*generous_meter().limits()
                },
                crate::Cancel::new(),
            )
        };
        let storage = crate::StorageBudget::new(crate::StorageClass::Workspace, 64);
        let zero = certificate_fraction(0, 1);
        let one = certificate_fraction(1, 1);
        let four = certificate_fraction(4, 1);
        let negative_four = certificate_fraction(-4, 1);
        let seven = certificate_fraction(7, 1);
        let bound_stop = |bound, needed| {
            Outcome::Stopped(Stop::ValueLimit {
                limit: LimitKind::IntegerBits,
                bound,
                needed: crate::Needed::Exact(needed),
            })
        };
        assert_eq!(
            verify_rational_sum_of_products(&[(&zero, &four)], &zero, &bounds_at(2)),
            bound_stop(2, 3),
        );
        assert_eq!(
            verify_rational_sum_of_products(&[(&seven, &seven)], &zero, &bounds_at(5)),
            bound_stop(5, 6),
        );
        let terms = [(&four, &one), (&four, &one), (&negative_four, &one)];
        assert_eq!(
            verify_rational_sum_of_products(&terms, &four, &bounds_at(3)),
            bound_stop(3, 4),
        );
        assert_eq!(
            verify_rational_sum_of_products(&terms, &four, &bounds_at(4)),
            Outcome::Completed(true),
        );
    }

    #[trace("FR-418-AC-35")]
    #[test]
    fn rational_certificate_releases_workspace_on_stop() {
        let (left, right, product) = certificate_wide_factors();
        let terms = [(&left, &right)];
        let bounds = generous_meter();
        let storage = crate::StorageBudget::new(crate::StorageClass::Workspace, 40);
        assert!(matches!(
            verify_rational_sum_of_products(&terms, &product, &bounds),
            Outcome::Stopped(Stop::Physical(crate::PhysicalStop::WorkspaceLimit {
                class: crate::StorageClass::Workspace,
                bound: 40,
                requested: crate::Needed::Exact(72),
            }))
        ));
        assert_eq!(storage.live(), 0);
        bounds.cancel().cancel(crate::CancelCause::Deadline);
        assert_eq!(
            verify_rational_sum_of_products(&terms, &product, &bounds),
            Outcome::Stopped(Stop::Cancelled {
                cause: crate::CancelCause::Deadline,
            }),
        );
        assert_eq!(storage.live(), 0);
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
