// SPDX-License-Identifier: AGPL-3.0-or-later
//! Borrowed owner boundaries, including an independent native-block oracle.

use filament_exact::{
    compare_bytes_with_funding, EffectiveId, Integer, IntegerInterval, NodeKey, ObjectId,
    ObjectReference, OriginalDeclarationKey, PathSegment, Rational, RationalDomain, UnionMember,
    UnitId, UniverseId, ValueFundingError, ValueFundingRequest, VariantId,
};
use ix_trace_rs::trace;
use std::cmp::Ordering;

fn node(name: &str) -> NodeKey {
    NodeKey::new("p", vec![PathSegment::Text(name.into())], 0).unwrap()
}
fn effective(name: &str) -> EffectiveId {
    EffectiveId::new(None, OriginalDeclarationKey::new("p", name))
}
fn reference(name: &str) -> ObjectReference {
    ObjectReference::new(
        UniverseId::new(node("universe")),
        effective("type"),
        ObjectId::new(name).unwrap(),
    )
}
fn permit(_: ValueFundingRequest) -> Result<(), usize> {
    Ok(())
}

#[trace("FR-418-AC-6")]
#[test]
fn borrowed_identity_owners_preserve_independent_expected_relations() {
    assert_eq!(
        node("a").compare_with_funding(&node("a"), &mut permit),
        Ok(Ordering::Equal)
    );
    assert_eq!(
        node("a").compare_with_funding(&node("b"), &mut permit),
        Ok(Ordering::Less)
    );
    // Effective identity orders owner depth before component bytes.
    let nested = EffectiveId::new(Some(effective("a")), OriginalDeclarationKey::new("p", "a"));
    assert_eq!(
        effective("z").compare_with_funding(&nested, &mut permit),
        Ok(Ordering::Less)
    );
    assert_eq!(
        effective("a").compare_with_funding(&effective("b"), &mut permit),
        Ok(Ordering::Less)
    );
    assert_eq!(
        reference("a").compare_with_funding(&reference("b"), &mut permit),
        Ok(Ordering::Less)
    );
    let a = VariantId::new(node("owner"), "a").unwrap();
    let b = VariantId::new(node("owner"), "b").unwrap();
    assert_eq!(a.compare_with_funding(&b, &mut permit), Ok(Ordering::Less));
    assert_eq!(
        compare_bytes_with_funding(b"a", b"aa", &mut permit),
        Ok(Ordering::Less)
    );
    assert_eq!(
        compare_bytes_with_funding(b"z", b"a", &mut permit),
        Ok(Ordering::Greater)
    );
    let compound = || UnitId::compound(vec![(node("unit"), Integer::from(2_i64))]);
    assert_eq!(
        compound().same_with_funding(&compound(), &mut permit),
        Ok(true)
    );
    assert_eq!(
        compound().same_with_funding(&UnitId::declared(node("unit")), &mut permit),
        Ok(false)
    );
    let member = |name| UnionMember::from_admitted(node("union"), name).unwrap();
    assert_eq!(
        member("a").same_with_funding(&member("a"), &mut permit),
        Ok(true)
    );
    assert_eq!(
        member("a").same_with_funding(&member("b"), &mut permit),
        Ok(false)
    );
}

#[trace("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-6")]
#[test]
fn reference_copy_has_one_prior_permission_for_every_real_native_block() {
    let source = reference("an authored object");
    let mut reservations = 0;
    let mut bytes = 0;
    let mut result = None;
    let allocation = allocation_counter::measure(|| {
        result = Some(source.try_clone_with_funding(&mut |request| {
            if let ValueFundingRequest::Reserve { bytes: requested } = request {
                if requested != 0 {
                    reservations += 1;
                    bytes += requested;
                }
            }
            Ok::<_, usize>(())
        }));
    });
    let copied = result.unwrap().unwrap();
    assert_eq!(allocation.count_total, reservations);
    assert_eq!(allocation.bytes_total, u64::try_from(bytes).unwrap());
    assert_eq!(
        reservations, 5,
        "universe box, effective chain, its two strings, object string"
    );
    assert_eq!(copied, source);
    assert_eq!(copied.object().as_str(), "an authored object");
    assert_eq!(copied.universe().root_type(), source.universe().root_type());
}

#[trace("FR-418-AC-2", "FR-418-AC-6")]
#[test]
fn borrowed_operations_stop_at_each_original_sentinel_without_later_events() {
    let source = reference("object");
    let other = reference("object");
    for copying in [false, true] {
        let mut events = 0;
        let mut all = |_| {
            events += 1;
            Ok::<_, usize>(())
        };
        if copying {
            source.try_clone_with_funding(&mut all).unwrap();
        } else {
            source.compare_with_funding(&other, &mut all).unwrap();
        }
        for denied in 0..events {
            let mut seen = 0;
            let mut before = |_| {
                let at = seen;
                seen += 1;
                if at == denied {
                    Err(at)
                } else {
                    Ok(())
                }
            };
            let result = if copying {
                source.try_clone_with_funding(&mut before).map(|_| ())
            } else {
                source.compare_with_funding(&other, &mut before).map(|_| ())
            };
            assert_eq!(result, Err(ValueFundingError::Policy(denied)));
            assert_eq!(seen, denied + 1);
        }
    }
}

#[trace("FR-418-AC-7")]
#[test]
fn borrowed_scalar_domains_preserve_independent_boundary_answers() {
    let interval = IntegerInterval::new(Integer::from(-2_i64), Integer::from(3_i64)).unwrap();
    for value in -3_i64..=4 {
        assert_eq!(
            interval.contains_with_funding(&Integer::from(value), &mut permit),
            Ok((-2..=3).contains(&value))
        );
        assert_eq!(
            interval.contains(&Integer::from(value)),
            (-2..=3).contains(&value)
        );
    }
    let domain = RationalDomain::new(
        interval,
        IntegerInterval::new(Integer::one(), Integer::from(3_i64)).unwrap(),
    )
    .unwrap();
    for (numerator, denominator, expected) in [
        (-2_i64, 3_i64, true),
        (3, 2, true),
        (4, 3, false),
        (1, 4, false),
    ] {
        let value = Rational::new(Integer::from(numerator), Integer::from(denominator)).unwrap();
        assert_eq!(
            domain.contains_with_funding(&value, &mut permit),
            Ok(expected)
        );
        assert_eq!(domain.contains(&value), expected);
    }
}

#[trace("FR-418-AC-8")]
#[test]
fn fresh_decimal_funding_preserves_both_original_pairs() {
    use filament_exact::Decimal;
    for (coefficient, scale, normalized, normalized_scale) in [
        (0_i64, 9, 0_i64, 0),
        (1200, 4, 12, 2),
        (-1200, 4, -12, 2),
        (123, 4, 123, 4),
    ] {
        let actual =
            Decimal::new_with_funding(Integer::from(coefficient), scale, &mut permit).unwrap();
        assert_eq!(
            actual.representation().coefficient(),
            &Integer::from(coefficient)
        );
        assert_eq!(actual.representation().scale(), scale);
        assert_eq!(
            actual.normalized().coefficient(),
            &Integer::from(normalized)
        );
        assert_eq!(actual.normalized().scale(), normalized_scale);
    }
    let wide = Integer::one().shifted_left(160);
    let authored = wide.mul(&Integer::from(100_i64));
    let result = Decimal::new_with_funding(authored.clone(), 4, &mut permit).unwrap();
    assert_eq!(result.representation().coefficient(), &authored);
    assert_eq!(result.normalized().coefficient(), &wide);
    assert_eq!(result.normalized().scale(), 2);
    let legacy = Decimal::new(authored, 4);
    assert_eq!(legacy.representation(), result.representation());
    assert_eq!(legacy.normalized(), result.normalized());
}

#[trace("FR-418-AC-2", "FR-418-AC-8")]
#[test]
fn fresh_decimal_normalization_stops_at_every_original_sentinel() {
    use filament_exact::Decimal;
    let coefficient = Integer::one()
        .shifted_left(160)
        .mul(&Integer::from(100_i64));
    let mut events = 0;
    Decimal::new_with_funding(coefficient.clone(), 4, &mut |_| {
        events += 1;
        Ok::<_, usize>(())
    })
    .unwrap();
    for denied in 0..events {
        let mut seen = 0;
        let result = Decimal::new_with_funding(coefficient.clone(), 4, &mut |_| {
            let at = seen;
            seen += 1;
            if at == denied {
                Err(at)
            } else {
                Ok(())
            }
        });
        assert!(matches!(result, Err(ValueFundingError::Policy(at)) if at == denied));
        assert_eq!(seen, denied + 1);
    }
}

#[trace("FR-418-AC-7")]
#[test]
fn strict_rational_grid_membership_uses_domain_not_production_rounding() {
    use filament_exact::{DecimalType, RoundingMode};
    for mode in RoundingMode::ALL {
        let target =
            DecimalType::new(Integer::from(-100_i64), Integer::from(100_i64), 0, 2, mode).unwrap();
        for (n, d, expected) in [
            (0_i64, 1_i64, true),
            (-1, 4, true),
            (1, 2, true),
            (1, 3, false),
            (1, 1000, false),
            (101, 1, false),
            (-101, 1, false),
        ] {
            let value = Rational::new(Integer::from(n), Integer::from(d)).unwrap();
            assert_eq!(
                target.contains_rational_exact_with_funding(&value, &mut permit),
                Ok(expected),
                "{n}/{d} under {mode:?}"
            );
        }
    }
}

#[trace("FR-418-AC-2", "FR-418-AC-7")]
#[test]
fn strict_grid_membership_stops_at_each_actual_event() {
    use filament_exact::{DecimalType, RoundingMode};
    let target = DecimalType::new(
        Integer::from(-100_i64),
        Integer::from(100_i64),
        0,
        2,
        RoundingMode::NearestEven,
    )
    .unwrap();
    let value = Rational::new(Integer::one(), Integer::from(4_i64)).unwrap();
    let mut events = 0;
    assert!(target
        .contains_rational_exact_with_funding(&value, &mut |_| {
            events += 1;
            Ok::<_, usize>(())
        })
        .unwrap());
    for denied in 0..events {
        let mut seen = 0;
        let result = target.contains_rational_exact_with_funding(&value, &mut |_| {
            let at = seen;
            seen += 1;
            if at == denied {
                Err(at)
            } else {
                Ok(())
            }
        });
        assert_eq!(result, Err(ValueFundingError::Policy(denied)));
        assert_eq!(seen, denied + 1);
    }
}

fn scalar_limits() -> filament_exact::ScalarLimits {
    filament_exact::ScalarLimits {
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
    }
}

#[trace("FR-418-AC-9")]
#[test]
fn funded_native_integer_arithmetic_preserves_values_and_domain_refusal() {
    use filament_exact::{
        evaluate_integer_arithmetic_with_funding, IntegerArithmetic, Meter, Outcome,
    };
    let a = Integer::one().shifted_left(160);
    let b = Integer::from(3_i64);
    for (operation, expected) in [
        (IntegerArithmetic::Add(&a, &b), a.add(&b)),
        (IntegerArithmetic::Subtract(&a, &b), a.sub(&b)),
        (IntegerArithmetic::Multiply(&a, &b), a.mul(&b)),
        (IntegerArithmetic::Negate(&a), a.neg()),
    ] {
        let actual = evaluate_integer_arithmetic_with_funding(
            operation,
            None,
            &mut Meter::new(scalar_limits()),
            &mut permit,
        )
        .unwrap()
        .completed()
        .unwrap();
        assert_eq!(actual, expected);
    }
    let bound = IntegerInterval::new(Integer::zero(), Integer::one()).unwrap();
    let refused = evaluate_integer_arithmetic_with_funding(
        IntegerArithmetic::Add(&a, &b),
        Some(&bound),
        &mut Meter::new(scalar_limits()),
        &mut permit,
    )
    .unwrap();
    assert!(matches!(refused, Outcome::Refused(_)));
}

#[cfg(feature = "test-support")]
#[trace("FR-418-AC-9")]
#[test]
fn funded_native_integer_arithmetic_keeps_ordered_original_meter_charges() {
    use filament_exact::{
        evaluate_integer_arithmetic, evaluate_integer_arithmetic_with_funding, IntegerArithmetic,
        Meter,
    };
    let a = Integer::one().shifted_left(160);
    let b = Integer::from(3_i64);
    for operation in [
        IntegerArithmetic::Add(&a, &b),
        IntegerArithmetic::Negate(&a),
        IntegerArithmetic::Multiply(&a, &b),
    ] {
        let mut legacy = Meter::new(scalar_limits());
        let mut funded = Meter::new(scalar_limits());
        let old = evaluate_integer_arithmetic(operation, None, &mut legacy)
            .completed()
            .unwrap();
        let new =
            evaluate_integer_arithmetic_with_funding(operation, None, &mut funded, &mut permit)
                .unwrap()
                .completed()
                .unwrap();
        assert_eq!(old, new);
        assert_eq!(legacy.admitted_charges(), funded.admitted_charges());
    }
}

#[trace("FR-418-AC-2", "FR-418-AC-9")]
#[test]
fn native_integer_arithmetic_stops_at_each_actual_action_and_refusal_copy() {
    use filament_exact::{evaluate_integer_arithmetic_with_funding, IntegerArithmetic, Meter};
    let a = Integer::one().shifted_left(160);
    let b = Integer::from(3_i64);
    let bound = IntegerInterval::new(Integer::zero(), Integer::one()).unwrap();
    let mut events = 0;
    let _ = evaluate_integer_arithmetic_with_funding(
        IntegerArithmetic::Add(&a, &b),
        Some(&bound),
        &mut Meter::new(scalar_limits()),
        &mut |_| {
            events += 1;
            Ok::<_, usize>(())
        },
    )
    .unwrap();
    for denied in 0..events {
        let mut seen = 0;
        let result = evaluate_integer_arithmetic_with_funding(
            IntegerArithmetic::Add(&a, &b),
            Some(&bound),
            &mut Meter::new(scalar_limits()),
            &mut |_| {
                let at = seen;
                seen += 1;
                if at == denied {
                    Err(at)
                } else {
                    Ok(())
                }
            },
        );
        assert!(matches!(result, Err(ValueFundingError::Policy(at)) if at == denied));
        assert_eq!(seen, denied + 1);
    }
}

#[trace("FR-418-AC-9")]
#[test]
fn native_rational_operations_keep_independent_reduced_answers_and_zero_division() {
    use filament_exact::{
        evaluate_rational_arithmetic_with_funding, Meter, Outcome, RationalArithmetic,
    };
    let a = Rational::new(Integer::one(), Integer::from(2_i64)).unwrap();
    let b = Rational::new(Integer::one(), Integer::from(3_i64)).unwrap();
    for (operation, n, d) in [
        (RationalArithmetic::Add(&a, &b), 5_i64, 6_i64),
        (RationalArithmetic::Subtract(&a, &b), 1, 6),
        (RationalArithmetic::Multiply(&a, &b), 1, 6),
        (RationalArithmetic::Divide(&a, &b), 3, 2),
        (RationalArithmetic::Negate(&a), -1, 2),
    ] {
        let actual = evaluate_rational_arithmetic_with_funding(
            operation,
            None,
            &mut Meter::new(scalar_limits()),
            &mut permit,
        )
        .unwrap()
        .completed()
        .unwrap();
        assert_eq!(actual.numerator(), &Integer::from(n));
        assert_eq!(actual.denominator(), &Integer::from(d));
    }
    let zero = Rational::from_integer(Integer::zero());
    let result = evaluate_rational_arithmetic_with_funding(
        RationalArithmetic::Divide(&a, &zero),
        None,
        &mut Meter::new(scalar_limits()),
        &mut |_| Err(99_usize),
    )
    .unwrap();
    assert!(
        matches!(result, Outcome::Undefined(_)),
        "semantic zero division precedes unreached arithmetic funding"
    );
}

#[trace("FR-418-AC-2", "FR-418-AC-9")]
#[test]
fn native_rational_normalization_stops_at_each_original_funding_event() {
    use filament_exact::{evaluate_rational_arithmetic_with_funding, Meter, RationalArithmetic};
    let a = Rational::new(
        Integer::one().shifted_left(160).add(&Integer::one()),
        Integer::from(3_i64),
    )
    .unwrap();
    let b = Rational::new(Integer::from(5_i64), Integer::from(7_i64)).unwrap();
    let mut events = 0;
    let _ = evaluate_rational_arithmetic_with_funding(
        RationalArithmetic::Add(&a, &b),
        None,
        &mut Meter::new(scalar_limits()),
        &mut |_| {
            events += 1;
            Ok::<_, usize>(())
        },
    )
    .unwrap();
    for denied in 0..events {
        let mut seen = 0;
        let result = evaluate_rational_arithmetic_with_funding(
            RationalArithmetic::Add(&a, &b),
            None,
            &mut Meter::new(scalar_limits()),
            &mut |_| {
                let at = seen;
                seen += 1;
                if at == denied {
                    Err(at)
                } else {
                    Ok(())
                }
            },
        );
        assert!(matches!(result, Err(ValueFundingError::Policy(at)) if at == denied));
        assert_eq!(seen, denied + 1);
    }
}

#[trace("FR-418-AC-9")]
#[test]
fn funded_numeric_ordering_preserves_independent_integer_rational_decimal_relations() {
    use filament_exact::{
        order_numbers_with_funding, Decimal, Meter, OrderedOperands, OrderingOperator,
    };
    let a = Integer::from(-2_i64);
    let b = Integer::from(3_i64);
    let x = Rational::new(Integer::one(), Integer::from(3_i64)).unwrap();
    let y = Rational::new(Integer::one(), Integer::from(2_i64)).unwrap();
    let m = Decimal::new(Integer::from(12_i64), 1);
    let n = Decimal::new(Integer::from(13_i64), 1);
    for operands in [
        OrderedOperands::Integers(&a, &b),
        OrderedOperands::Rationals(&x, &y),
        OrderedOperands::Decimals(&m, &n),
    ] {
        assert!(order_numbers_with_funding(
            OrderingOperator::Less,
            operands,
            &mut Meter::new(scalar_limits()),
            &mut permit
        )
        .unwrap()
        .completed()
        .unwrap());
        assert!(!order_numbers_with_funding(
            OrderingOperator::Greater,
            operands,
            &mut Meter::new(scalar_limits()),
            &mut permit
        )
        .unwrap()
        .completed()
        .unwrap());
    }
}

#[trace("FR-418-AC-9")]
#[test]
fn funded_integer_division_retains_each_native_law_and_independent_modulus() {
    use filament_exact::{
        divide_with_funding, modulo_with_funding, DivisionMember, DivisionProfile, IntegerDomain,
        Meter,
    };
    for (profile, a, b, q, r) in [
        (DivisionProfile::Floor, -7_i64, 3_i64, -3_i64, 2_i64),
        (DivisionProfile::Truncating, -7, 3, -2, -1),
        (DivisionProfile::Euclidean, -7, -3, 3, 2),
    ] {
        for (member, expected) in [
            (DivisionMember::Quotient, q),
            (DivisionMember::Remainder, r),
        ] {
            let actual = divide_with_funding(
                profile,
                member,
                &Integer::from(a),
                &Integer::from(b),
                &IntegerDomain::Mathematical,
                &mut Meter::new(scalar_limits()),
                &mut permit,
            )
            .unwrap()
            .completed()
            .unwrap();
            assert_eq!(actual, Integer::from(expected));
        }
        let actual = modulo_with_funding(
            &Integer::from(a),
            &Integer::from(b),
            &IntegerDomain::Mathematical,
            &mut Meter::new(scalar_limits()),
            &mut permit,
        )
        .unwrap()
        .completed()
        .unwrap();
        assert_eq!(actual, Integer::from(2_i64));
    }
}

#[trace("FR-418-AC-9")]
#[test]
fn funded_quantity_result_keeps_unit_typing_and_interval_answers() {
    use filament_exact::{
        admit_quantity_result_with_funding, Meter, Outcome, Quantity, QuantityResultInterval,
    };
    let target = QuantityResultInterval::new(
        UnitId::declared(node("u")),
        Rational::from_integer(Integer::zero()),
        Rational::from_integer(Integer::from(2_i64)),
    );
    for (n, expected) in [(1_i64, true), (3, false)] {
        let quantity = Quantity::new(
            Rational::from_integer(Integer::from(n)),
            UnitId::declared(node("u")),
        );
        let actual = admit_quantity_result_with_funding(
            quantity,
            &target,
            &mut Meter::new(scalar_limits()),
            &mut permit,
        )
        .unwrap()
        .unwrap();
        assert_eq!(matches!(actual, Outcome::Completed(_)), expected);
    }
    let other = Quantity::new(
        Rational::from_integer(Integer::one()),
        UnitId::declared(node("v")),
    );
    assert!(admit_quantity_result_with_funding(
        other,
        &target,
        &mut Meter::new(scalar_limits()),
        &mut permit
    )
    .unwrap()
    .is_err());
}

#[trace("FR-418-AC-9")]
#[test]
fn shared_power_bit_sizing_matches_independent_small_exact_powers() {
    for factor in [0_i64, 3_i64] {
        for base in [0_i64, 2_i64, 3_i64, 10_i64] {
            for exponent in 0_u32..=12 {
                let exact = (factor as u128) * (base as u128).pow(exponent);
                let expected = (u128::BITS - exact.leading_zeros()).max(1);
                let bits = Integer::power_product_bits(
                    &Integer::from(factor),
                    &Integer::from(base),
                    &Integer::from(i64::from(exponent)),
                );
                assert_eq!(
                    bits,
                    Integer::from(i64::from(expected)),
                    "{factor} * {base}^{exponent}"
                );
            }
        }
    }
}
