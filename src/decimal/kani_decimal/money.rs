// SPDX-License-Identifier: AGPL-3.0-or-later
//! Scale-two dispatch with trailing zeros in both the inputs and results.
use super::*;

// These fixed pairs avoid charging for construction of the input fixtures.
fn money(c: i64, normalized: i64, scale: u32) -> Decimal {
    Decimal {
        representation: DecimalRepresentation::new(c.into(), 2),
        normalized: DecimalRepresentation::new(normalized.into(), scale),
    }
}

fn arithmetic(operation: DecimalOperation<'_>, expected: i64) {
    let admit: bool = kani::any();
    let upper = if admit { expected } else { expected - 1 };
    let target = DecimalType {
        lower: (-1000i64).into(),
        upper: upper.into(),
        min_scale: 2,
        max_scale: 2,
        rounding: RoundingMode::Exact,
    };
    let actual = ManuallyDrop::new(evaluate_decimal(operation, &target, &mut meter()));
    match &*actual {
        Outcome::Completed(result) => {
            assert!(admit);
            assert!(result.loss().is_none());
            let retained = result.value().representation();
            assert!(retained.scale() == 2);
            assert!(coefficient(retained.coefficient()) == Some(i128::from(expected)));
            let normalized = result.value().normalized();
            assert!(normalized.scale() == 0);
            assert!(coefficient(normalized.coefficient()) == Some(i128::from(expected / 100)));
        }
        Outcome::Refused(Refusal::DecimalOutOfDomain { target }) => {
            assert!(!admit);
            assert!(coefficient(target.lower()) == Some(-1000));
            assert!(coefficient(target.upper()) == Some(i128::from(upper)));
            assert!(target.min_scale() == 2 && target.max_scale() == 2);
            assert!(target.rounding() == RoundingMode::Exact);
        }
        _ => panic!("unexpected Decimal outcome"),
    }
    kani::cover!(admit);
    kani::cover!(!admit);
}

macro_rules! dispatch {
    ($name:ident, $body:block) => {
        #[kani::proof]
        #[kani::stub(crate::decimal::charge_operands, super::permit_operands)]
        #[kani::stub(crate::decimal::charge_plan, super::permit_plan)]
        #[kani::stub(crate::decimal::charge_retention, super::permit_retention)]
        #[kani::stub(crate::decimal::place_rounded, super::unexpected_rounding)]
        #[kani::stub(crate::integer::reserved::compare_magnitudes_reserved, unexpected_large_comparison)]
        #[kani::stub(crate::integer::reserved::limb_block, super::unexpected_limbs)]
        #[kani::stub(crate::integer::Integer::clone_large, super::unexpected_large_copy)]
        #[kani::stub(crate::decimal::DecimalType::contains_funded, super::unexpected_interval)]
        #[kani::stub(crate::decimal::reduce_scale_funded, super::unexpected_reduction)]
        #[kani::stub(
            crate::value_funding::Funding::power,
            crate::value_funding::Funding::unexpected_power
        )]
        fn $name() $body
    };
}

dispatch!(add, {
    let a = money(150, 15, 1);
    let b = money(150, 15, 1);
    arithmetic(DecimalOperation::Add(&a, &b), 300);
});

dispatch!(subtract, {
    let a = money(150, 15, 1);
    let b = money(350, 35, 1);
    arithmetic(DecimalOperation::Subtract(&a, &b), -200);
});

dispatch!(negate, {
    let a = money(200, 2, 0);
    arithmetic(DecimalOperation::Negate(&a), -200);
});

#[kani::proof]
#[kani::stub(crate::numeric::charge_decimal_order, super::permit_order)]
#[kani::stub(
    crate::decimal_membership::compare_shifted_funded,
    super::unexpected_alignment
)]
fn compare() {
    let less: bool = kani::any();
    let a = money(if less { 200 } else { 300 }, if less { 2 } else { 3 }, 0);
    let b = money(250, 25, 1);
    let actual = ManuallyDrop::new(crate::order_numbers(
        crate::OrderingOperator::Less,
        crate::OrderedOperands::Decimals(&a, &b),
        &mut meter(),
        &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
    ));
    assert!(matches!(&*actual, Outcome::Completed(value) if *value == less));
    kani::cover!(less);
    kani::cover!(!less);
}

// Retention builds a second, normalized pair. Check the arbitrary-precision
// production constructor independently of arithmetic and range admission.
#[kani::proof]
#[kani::stub(
    crate::integer::reserved::compare_magnitudes_reserved,
    unexpected_large_comparison
)]
#[kani::stub(crate::integer::reserved::limb_block, super::unexpected_limbs)]
#[kani::stub(crate::integer::Integer::clone_large, super::unexpected_large_copy)]
fn normalize_two() {
    // Exactly [-2^64, 2^64 - 1], including both extremes of the
    // union of all i64 addition, subtraction and negation results.
    let low = i128::from(kani::any::<u64>());
    let c = if kani::any() {
        low - (1i128 << 64)
    } else {
        low
    };
    let value = Decimal::new(c.into(), 2);
    assert!(value.representation().scale() == 2);
    assert!(coefficient(value.representation().coefficient()) == Some(c));
    let tens = c.div_euclid(10);
    let (digits, scale) = if c.rem_euclid(10) != 0 {
        (c, 2)
    } else if tens.rem_euclid(10) != 0 {
        (tens, 1)
    } else {
        (tens.div_euclid(10), 0)
    };
    assert!(value.normalized().scale() == scale);
    assert!(coefficient(value.normalized().coefficient()) == Some(digits));
    kani::cover!(c == 0);
    kani::cover!(c == -(1i128 << 64));
    kani::cover!(c == i128::from(u64::MAX));
    kani::cover!(scale == 0 && c < 0);
    kani::cover!(scale == 1);
    kani::cover!(scale == 2);
}

// The reserved integer kernels only enter this comparison after their
// checked inline arithmetic has fallen through to the limb implementation.
fn unexpected_large_comparison(
    _: &[u32],
    _: &[u32],
    _: &mut (impl crate::reservation::Reservation + ?Sized),
) -> Result<Ordering, crate::IntegerReserveError> {
    panic!("unexpected limb comparison")
}
