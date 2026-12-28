// SPDX-License-Identifier: AGPL-3.0-or-later
//! Agreement with the decisions of the arbitrary-precision Decimal evaluator.
//! Funding permits the decision. No budget or physical storage claim.
use super::*;
use crate::value_funding::permitting;
use core::mem::ManuallyDrop;

/// Read the inline result in the signed machine carrier.
pub fn coefficient(value: &Integer) -> Option<i128> {
    value.native()
}

pub fn add(a: &Integer, b: &Integer) -> Integer {
    permitting(|f| add_coefficients(a, b, f))
}

pub fn subtract(a: &Integer, b: &Integer) -> Integer {
    permitting(|f| subtract_coefficients(a, b, f))
}

pub fn negate(a: &Integer) -> Integer {
    permitting(|f| negate_coefficient(a, f))
}

pub fn compare(a: &Integer, b: &Integer) -> Ordering {
    permitting(|f| coefficient_order(a, b, f))
}

pub fn in_range(c: &Integer, lo: &Integer, hi: &Integer) -> bool {
    permitting(|f| fixed_range(c, lo, hi, f))
}

/// The production equality decision for two admitted inline Decimal coefficients at one scale.
pub fn same_scale_equality(left: i128, right: i128, scale: u32) -> bool {
    let left = ManuallyDrop::new(DecimalRepresentation::new(left.into(), scale));
    let right = ManuallyDrop::new(DecimalRepresentation::new(right.into(), scale));
    left.same_scale_inline_equality(&right)
        .expect("both coefficients are inline and have the same scale")
}

#[kani::proof]
fn add_decision() {
    let a: i64 = kani::any();
    let b: i64 = kani::any();
    let sum = add(&a.into(), &b.into());
    assert!(sum.native() == Some(i128::from(a) + i128::from(b)));
    kani::cover!(a == i64::MAX && b == i64::MAX);
    kani::cover!(a == i64::MIN && b == i64::MIN);
}

#[kani::proof]
fn subtract_decision() {
    let a: i64 = kani::any();
    let b: i64 = kani::any();
    let difference = subtract(&a.into(), &b.into());
    assert!(difference.native() == Some(i128::from(a) - i128::from(b)));
    kani::cover!(a == i64::MIN && b == i64::MAX);
    kani::cover!(a == i64::MAX && b == i64::MIN);
}

#[kani::proof]
fn negate_decision() {
    let a: i64 = kani::any();
    assert!(negate(&a.into()).native() == Some(-i128::from(a)));
    kani::cover!(a == i64::MIN);
    kani::cover!(a == 0);
}

#[kani::proof]
fn compare_decision() {
    let a: i64 = kani::any();
    let b: i64 = kani::any();
    assert!(compare(&a.into(), &b.into()) == a.cmp(&b));
    kani::cover!(a < b);
    kani::cover!(a == b);
    kani::cover!(a > b);
}

// Equal retained scales denote the same denominator, so the reference uses
// signed coefficient order without generating a power of ten.
#[kani::proof]
fn same_scale_decimal_equality_decision() {
    let a: i128 = kani::any();
    let b: i128 = kani::any();
    let scale: u32 = kani::any();
    assert!(same_scale_equality(a, b, scale) == a.cmp(&b).is_eq());
    kani::cover!(a == i128::MIN && b == i128::MIN);
    kani::cover!(a == i128::MAX && b == i128::MAX);
    kani::cover!(a == i128::MIN && b == i128::MAX);
    kani::cover!(a == 0 && b == 0);
    kani::cover!(a == -120 && b == -120 && scale == u32::MAX);
}

// Show that the literal pairs supplied to the equality dispatch proof are
// exactly the pairs returned by the bounded Decimal owner constructor.
#[kani::proof]
#[kani::unwind(6)]
fn planned_decimal_equality_literal_normalization() {
    let one: bool = kani::any();
    let coefficient = i128::from(one);
    let value = ManuallyDrop::new(Decimal::from_coefficient(
        (coefficient * 10).into(),
        1,
        &meter(),
        &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
    ));
    let Ok(value) = &*value else {
        panic!("the bounded literal must be admitted");
    };
    assert!(value.representation().coefficient().native() == Some(coefficient * 10));
    assert!(value.representation().scale() == 1);
    assert!(value.normalized().coefficient().native() == Some(coefficient));
    assert!(value.normalized().scale() == 0);
    kani::cover!(one);
    kani::cover!(!one);
}

fn planned_decimal_equal(left: Decimal, right: Decimal) -> bool {
    let left = ManuallyDrop::new(crate::Value::Decimal(left));
    let right = ManuallyDrop::new(crate::Value::Decimal(right));
    let result = ManuallyDrop::new(crate::planned_equality(
        &left,
        &right,
        &meter(),
        &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
    ));
    match &*result {
        Outcome::Completed(equal) => *equal,
        Outcome::Stopped(_) => panic!("the bounded Decimal comparison must complete"),
    }
}

// Exercise the same public route as the interpreter and the Program. An
// admitted scale-zero pair is already normalized for every signed coefficient.
#[kani::proof]
#[kani::unwind(6)]
fn planned_decimal_equality_dispatch() {
    let left: i128 = kani::any();
    let right: i128 = kani::any();
    let scale: u32 = kani::any();
    // The same-scale decision must only use the retained coefficients. Let
    // the inline normalized fields vary to check that independently of how
    // an admitted Decimal's canonical pair was produced.
    let retained = |coefficient: i128, normalized: i128, normalized_scale: u32| Decimal {
        representation: DecimalRepresentation::new(coefficient.into(), scale),
        normalized: DecimalRepresentation::new(normalized.into(), normalized_scale),
    };
    let left_value = retained(left, kani::any(), kani::any());
    let right_value = retained(right, kani::any(), kani::any());
    assert!(planned_decimal_equal(left_value, right_value) == (left == right));
    kani::cover!(left == i128::MIN && right == i128::MIN);
    kani::cover!(left == i128::MAX && right == i128::MIN);
    kani::cover!(left == -120 && right == -120 && scale == u32::MAX);
    kani::cover!(left == 0 && right == 0 && scale == 0);
}

// The checked Program emits the actual normalized coefficient borrowed from
// an admitted literal when it compares that literal with a scale-zero draw.
// Prove agreement for that field without rebuilding the literal at proof time.
#[kani::proof]
#[kani::unwind(6)]
fn planned_decimal_equality_normalized_literal_dispatch() {
    let input: i128 = kani::any();
    let retained_coefficient: i128 = kani::any();
    let retained_scale: u32 = kani::any();
    kani::assume(retained_scale != 0);
    let coefficient: i128 = kani::any();
    let whole = |coefficient: i128| Decimal {
        representation: DecimalRepresentation::new(coefficient.into(), 0),
        normalized: DecimalRepresentation::new(coefficient.into(), 0),
    };
    let literal = Decimal {
        representation: DecimalRepresentation::new(retained_coefficient.into(), retained_scale),
        normalized: DecimalRepresentation::new(coefficient.into(), 0),
    };
    let reverse: bool = kani::any();
    let (left, right) = if reverse {
        (literal, whole(input))
    } else {
        (whole(input), literal)
    };
    assert!(planned_decimal_equal(left, right) == (input == coefficient));
    kani::cover!(input == 0 && coefficient == 0 && retained_coefficient == 0);
    kani::cover!(input == 1 && coefficient == 1 && retained_coefficient == 10);
    kani::cover!(reverse && input == 0 && coefficient == 1 && retained_coefficient == 10);
}

#[kani::proof]
fn range_decision() {
    let c: i128 = kani::any();
    let lo: i64 = kani::any();
    let hi: i64 = kani::any();
    kani::assume(lo <= hi);
    let admitted = in_range(&c.into(), &lo.into(), &hi.into());
    assert!(admitted == (i128::from(lo) <= c && c <= i128::from(hi)));
    kani::cover!(admitted);
    kani::cover!(c < i128::from(lo));
    kani::cover!(c > i128::from(hi));
}

#[kani::proof]
fn retention_decision() {
    let c: i128 = kani::any();
    let scale: u32 = kani::any();
    let placed = Coefficient::exact(c.into(), scale);
    let retained = permitting(|funding| placed.unshifted_representation(funding));
    assert!(retained.coefficient().native() == Some(c));
    assert!(retained.scale() == scale);
    assert!(placed.loss.is_none());
    kani::cover!(scale == 0);
    kani::cover!(scale == u32::MAX);
}

fn meter() -> Bounds {
    Bounds::new(
        crate::ValueLimits {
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

// At scale zero the authored and normalized pairs coincide, including zero.
fn whole(c: i64) -> Decimal {
    Decimal {
        representation: DecimalRepresentation::new(c.into(), 0),
        normalized: DecimalRepresentation::new(c.into(), 0),
    }
}

fn dispatch(operation: DecimalOperation<'_>, expected: i64) {
    let admit: bool = kani::any();
    let upper = if admit { expected } else { expected - 1 };
    // Both targets are well-formed. Keep the scale independent of the
    // symbolic upper endpoint throughout the public evaluator call.
    let target = DecimalType {
        lower: (-10i64).into(),
        upper: upper.into(),
        min_scale: 0,
        max_scale: 0,
        rounding: RoundingMode::Exact,
    };
    let actual = ManuallyDrop::new(evaluate_decimal(
        operation,
        &target,
        &mut meter(),
        &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 20),
    ));
    match &*actual {
        Outcome::Completed(result) => {
            assert!(admit);
            assert!(result.loss().is_none());
            let retained = result.value().representation();
            assert!(retained.scale() == 0);
            assert!(retained.coefficient().native() == Some(i128::from(expected)));
        }
        Outcome::Stopped(crate::Stop::Semantic(crate::SemanticStop::Refused(
            Refusal::DecimalOutOfDomain { target },
        ))) => {
            assert!(!admit);
            assert!(target.lower().native() == Some(-10));
            assert!(target.upper().native() == Some(i128::from(upper)));
            assert!(target.min_scale() == 0 && target.max_scale() == 0);
            assert!(target.rounding() == RoundingMode::Exact);
        }
        _ => panic!("unexpected Decimal outcome"),
    }
    kani::cover!(admit);
    kani::cover!(!admit);
}

#[kani::proof]
#[kani::stub(crate::decimal::place_rounded, unexpected_rounding)]
#[kani::stub(crate::integer::reserved::limb_block, unexpected_limbs)]
#[kani::stub(crate::integer::Integer::clone_large, unexpected_large_copy)]
#[kani::stub(crate::decimal::DecimalType::contains_funded, unexpected_interval)]
#[kani::stub(crate::decimal::reduce_scale_funded, unexpected_reduction)]
#[kani::stub(
    crate::value_funding::Funding::divide_floor,
    crate::value_funding::Funding::unexpected_division
)]
#[kani::stub(
    crate::value_funding::Funding::power,
    crate::value_funding::Funding::unexpected_power
)]
fn add_dispatch() {
    let a = whole(2);
    let b = whole(3);
    dispatch(DecimalOperation::Add(&a, &b), 5);
}

#[kani::proof]
#[kani::stub(crate::decimal::place_rounded, unexpected_rounding)]
#[kani::stub(crate::integer::reserved::limb_block, unexpected_limbs)]
#[kani::stub(crate::integer::Integer::clone_large, unexpected_large_copy)]
#[kani::stub(crate::decimal::DecimalType::contains_funded, unexpected_interval)]
#[kani::stub(crate::decimal::reduce_scale_funded, unexpected_reduction)]
#[kani::stub(
    crate::value_funding::Funding::divide_floor,
    crate::value_funding::Funding::unexpected_division
)]
#[kani::stub(
    crate::value_funding::Funding::power,
    crate::value_funding::Funding::unexpected_power
)]
fn subtract_dispatch() {
    let a = whole(2);
    let b = whole(3);
    dispatch(DecimalOperation::Subtract(&a, &b), -1);
}

#[kani::proof]
#[kani::stub(crate::decimal::place_rounded, unexpected_rounding)]
#[kani::stub(crate::integer::reserved::limb_block, unexpected_limbs)]
#[kani::stub(crate::integer::Integer::clone_large, unexpected_large_copy)]
#[kani::stub(crate::decimal::DecimalType::contains_funded, unexpected_interval)]
#[kani::stub(crate::decimal::reduce_scale_funded, unexpected_reduction)]
#[kani::stub(
    crate::value_funding::Funding::divide_floor,
    crate::value_funding::Funding::unexpected_division
)]
#[kani::stub(
    crate::value_funding::Funding::power,
    crate::value_funding::Funding::unexpected_power
)]
fn negate_dispatch() {
    let a = whole(2);
    dispatch(DecimalOperation::Negate(&a), -2);
}

#[kani::proof]
#[kani::stub(
    crate::decimal_membership::compare_shifted_funded,
    unexpected_alignment
)]
fn compare_dispatch() {
    let reverse = kani::any::<bool>();
    let a = Decimal::new(Integer::from(if reverse { 4i64 } else { 2i64 }), 0);
    let b = Decimal::new(3i64.into(), 0);
    let result = ManuallyDrop::new(crate::order_numbers(
        crate::OrderingOperator::Less,
        crate::OrderedOperands::Decimals(&a, &b),
        &mut meter(),
        &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
    ));
    assert!(matches!(&*result, Outcome::Completed(value) if *value != reverse));
    kani::cover!(reverse);
    kani::cover!(!reverse);
}

// The dispatch obligations are conditional on successful accounting. The
// sizes returned by charge_plan are consumed only by the rounding charge.

// Reaching any of these branches is a proof failure.
fn unexpected_rounding<E>(
    _: Rational,
    _: &Intermediate,
    _: &DecimalType,
    _: &mut Funding<'_, E>,
) -> Result<Coefficient, crate::scalar_funding::Failure<E>> {
    panic!("unexpected rounding")
}
fn unexpected_reduction<E>(
    _: &Integer,
    _: u64,
    _: u32,
    _: &mut Funding<'_, E>,
) -> Result<TargetUnits, crate::OperationError<E>> {
    panic!("unexpected scale reduction")
}
impl<'a, E> Funding<'a, E> {
    fn unexpected_division(
        &mut self,
        _: &Integer,
        _: crate::NonZeroInteger<'_>,
    ) -> Result<(Integer, Integer), crate::OperationError<E>> {
        panic!("unexpected division")
    }
    fn unexpected_power(
        &mut self,
        _: &Integer,
        _: u64,
    ) -> Result<Integer, crate::OperationError<E>> {
        panic!("unexpected Decimal scale expansion")
    }
}

fn unexpected_limbs(
    _: usize,
    _: &mut (impl crate::reservation::Reservation + ?Sized),
) -> Result<crate::integer::reserved::LimbBlock, crate::IntegerReserveError> {
    panic!("unexpected limb allocation")
}

fn unexpected_interval<E>(
    _: &DecimalType,
    _: &Decimal,
    _: &mut Funding<'_, E>,
) -> Result<bool, crate::OperationError<E>> {
    panic!("unexpected scale interval membership")
}

fn unexpected_large_copy(
    _: num_bigint::Sign,
    _: &[u32],
    _: &mut impl FnMut(usize) -> Result<(), crate::integer::IntegerCopyError>,
) -> Result<Integer, crate::integer::IntegerCopyError> {
    panic!("unexpected large integer copy")
}

// Equal retained scales must select the coefficient decision even when
// aligning the normalized values would produce the same ordering.
fn unexpected_alignment<E>(
    _: &Integer,
    _: u64,
    _: &Integer,
    _: &mut Funding<'_, E>,
) -> Result<Ordering, crate::OperationError<E>> {
    panic!("unexpected aligned Decimal comparison")
}

mod money;
