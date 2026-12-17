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
        projection_bytes: u64::MAX,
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
    let mut meter = Meter::new(scalar_limits());
    let result = evaluate_rational_arithmetic_with_funding(
        RationalArithmetic::Divide(&a, &zero),
        None,
        &mut meter,
        &mut permit,
    )
    .unwrap();
    assert!(matches!(
        result,
        Outcome::Undefined(filament_exact::Undefined::DivisionByZero)
    ));
    assert_eq!(
        meter.admission_count(),
        1,
        "only the original operand charge precedes zero division"
    );
    let mut meter = Meter::new(scalar_limits());
    let stopped = evaluate_rational_arithmetic_with_funding(
        RationalArithmetic::Divide(&a, &zero),
        None,
        &mut meter,
        &mut |_| Err(99_usize),
    );
    assert_eq!(stopped, Err(ValueFundingError::Policy(99)));
    assert_eq!(
        meter.admission_count(),
        0,
        "actual operand metadata admission still precedes the semantic charge"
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

#[trace("FR-418-AC-9")]
#[test]
fn funded_ieee_operations_preserve_independent_bits_flags_and_conversion_answers() {
    use filament_exact::{
        compare_ieee_with_funding, convert_ieee_width_with_funding, evaluate_ieee_with_funding,
        exact_to_ieee_with_funding, ieee_to_exact_with_funding, Decimal, IeeeComparison,
        IeeeOperation, IeeeValue, IeeeWidth, Meter, RoundingMode,
    };
    let one = IeeeValue::binary64(0x3ff0_0000_0000_0000);
    let two = IeeeValue::binary64(0x4000_0000_0000_0000);
    let four = IeeeValue::binary64(0x4010_0000_0000_0000);
    for (operation, bits) in [
        (IeeeOperation::Add(one, two), 0x4008_0000_0000_0000_u64),
        (IeeeOperation::Multiply(two, two), 0x4010_0000_0000_0000),
        (IeeeOperation::Divide(one, two), 0x3fe0_0000_0000_0000),
        (IeeeOperation::SquareRoot(four), 0x4000_0000_0000_0000),
        (
            IeeeOperation::FusedMultiplyAdd(one, two, one),
            0x4008_0000_0000_0000,
        ),
        (IeeeOperation::Negate(one), 0xbff0_0000_0000_0000),
    ] {
        let value = evaluate_ieee_with_funding(
            operation,
            RoundingMode::NearestEven,
            &mut Meter::new(scalar_limits()),
            &mut permit,
        )
        .unwrap()
        .unwrap()
        .completed()
        .unwrap();
        assert_eq!(value.value().bits(), bits);
        assert!(value.flags().is_empty());
    }
    let converted = convert_ieee_width_with_funding(
        IeeeValue::binary32(0x3f80_0000),
        IeeeWidth::Binary64,
        RoundingMode::NearestEven,
        &mut Meter::new(scalar_limits()),
        &mut permit,
    )
    .unwrap()
    .completed()
    .unwrap();
    assert_eq!(converted.value(), one);
    let negative_zero = IeeeValue::binary64(1_u64 << 63);
    for (comparison, expected) in [
        (IeeeComparison::NumericEqual, true),
        (IeeeComparison::BitIdentical, false),
        (IeeeComparison::TotalOrder, true),
    ] {
        let value = compare_ieee_with_funding(
            comparison,
            negative_zero,
            IeeeValue::binary64(0),
            &mut Meter::new(scalar_limits()),
            &mut permit,
        )
        .unwrap()
        .unwrap()
        .completed()
        .unwrap();
        assert_eq!(value, expected);
    }
    let rational = Rational::new(Integer::one(), Integer::from(2_i64)).unwrap();
    let decimal = Decimal::new(Integer::from(50_i64), 2);
    for source in [
        filament_exact::ExactScalar::from(&rational),
        filament_exact::ExactScalar::from(&decimal),
    ] {
        let value = exact_to_ieee_with_funding(
            source,
            IeeeWidth::Binary64,
            RoundingMode::NearestEven,
            &mut Meter::new(scalar_limits()),
            &mut permit,
        )
        .unwrap()
        .completed()
        .unwrap();
        assert_eq!(value.value().bits(), 0x3fe0_0000_0000_0000);
        assert!(value.flags().is_empty());
    }
    let domain = RationalDomain::new(
        IntegerInterval::new(Integer::from(-10_i64), Integer::from(10_i64)).unwrap(),
        IntegerInterval::new(Integer::one(), Integer::from(100_i64)).unwrap(),
    )
    .unwrap();
    let exact =
        ieee_to_exact_with_funding(two, &domain, &mut Meter::new(scalar_limits()), &mut permit)
            .unwrap()
            .completed()
            .unwrap();
    assert_eq!(exact.value().numerator(), &Integer::from(2_i64));
    assert_eq!(exact.value().denominator(), &Integer::one());
}

#[trace("FR-418-AC-2", "FR-418-AC-9")]
#[test]
fn funded_ieee_arithmetic_stops_at_each_actual_work_or_storage_request() {
    use filament_exact::{
        evaluate_ieee_with_funding, IeeeOperation, IeeeValue, Meter, RoundingMode,
    };
    let operation = IeeeOperation::SquareRoot(IeeeValue::binary64(0x4010_0000_0000_0000));
    let mut events = 0;
    let _ = evaluate_ieee_with_funding(
        operation,
        RoundingMode::NearestEven,
        &mut Meter::new(scalar_limits()),
        &mut |_| {
            events += 1;
            Ok::<_, usize>(())
        },
    )
    .unwrap();
    for denied in 0..events {
        let mut seen = 0;
        let result = evaluate_ieee_with_funding(
            operation,
            RoundingMode::NearestEven,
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
        assert!(matches!(result,Err(ValueFundingError::Policy(at)) if at==denied));
        assert_eq!(seen, denied + 1);
    }
}

#[trace("FR-418-AC-9")]
#[test]
fn funded_decimal_operations_preserve_independent_exact_and_rounded_loss_results() {
    use filament_exact::{
        evaluate_decimal_with_funding, Decimal, DecimalOperation, DecimalType, Meter, Outcome,
        Refusal, RoundingMode,
    };
    let a = Decimal::new(Integer::from(120_i64), 2);
    let b = Decimal::new(Integer::from(230_i64), 2);
    let target = DecimalType::new(
        Integer::from(-1000_i64),
        Integer::from(1000_i64),
        0,
        2,
        RoundingMode::Exact,
    )
    .unwrap();
    for (operation, coefficient) in [
        (DecimalOperation::Add(&a, &b), 350_i64),
        (DecimalOperation::Multiply(&a, &b), 276),
    ] {
        let actual = evaluate_decimal_with_funding(
            operation,
            &target,
            &mut filament_exact::Meter::new(scalar_limits()),
            &mut permit,
        )
        .unwrap()
        .completed()
        .unwrap();
        assert_eq!(
            actual.value().representation().coefficient(),
            &Integer::from(coefficient)
        );
        assert_eq!(actual.value().representation().scale(), 2);
        assert!(actual.loss().is_none());
    }
    let one = Decimal::new(Integer::one(), 0);
    let three = Decimal::new(Integer::from(3_i64), 0);
    let rounded = DecimalType::new(
        Integer::from(-1000_i64),
        Integer::from(1000_i64),
        0,
        2,
        RoundingMode::NearestEven,
    )
    .unwrap();
    let actual = evaluate_decimal_with_funding(
        DecimalOperation::Divide(&one, &three),
        &rounded,
        &mut Meter::new(scalar_limits()),
        &mut permit,
    )
    .unwrap()
    .completed()
    .unwrap();
    assert_eq!(
        actual.value().representation().coefficient(),
        &Integer::from(33_i64)
    );
    assert_eq!(actual.value().representation().scale(), 2);
    let loss = actual.loss().unwrap();
    assert_eq!(loss.exact_numerator(), &Integer::one());
    assert_eq!(loss.exact_denominator(), Integer::from(3_i64));
    assert_eq!(loss.rounded_coefficient(), &Integer::from(33_i64));
    let refused = evaluate_decimal_with_funding(
        DecimalOperation::Divide(&one, &three),
        &target,
        &mut Meter::new(scalar_limits()),
        &mut permit,
    )
    .unwrap();
    assert!(matches!(
        refused,
        Outcome::Refused(Refusal::InexactDecimal { .. })
    ));
}

#[trace("FR-418-AC-2", "FR-418-AC-9")]
#[test]
fn funded_decimal_rounding_and_loss_stop_at_every_original_event() {
    use filament_exact::{
        evaluate_decimal_with_funding, Decimal, DecimalOperation, DecimalType, Meter, RoundingMode,
    };
    let one = Decimal::new(Integer::one(), 0);
    let three = Decimal::new(Integer::from(3_i64), 0);
    let target = DecimalType::new(
        Integer::from(-1000_i64),
        Integer::from(1000_i64),
        0,
        2,
        RoundingMode::NearestEven,
    )
    .unwrap();
    let mut events = 0;
    let _ = evaluate_decimal_with_funding(
        DecimalOperation::Divide(&one, &three),
        &target,
        &mut Meter::new(scalar_limits()),
        &mut |_| {
            events += 1;
            Ok::<_, usize>(())
        },
    )
    .unwrap();
    for denied in 0..events {
        let mut seen = 0;
        let result = evaluate_decimal_with_funding(
            DecimalOperation::Divide(&one, &three),
            &target,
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
        assert!(matches!(result,Err(ValueFundingError::Policy(at)) if at==denied));
        assert_eq!(seen, denied + 1);
    }
}

#[trace("FR-418-AC-9")]
#[test]
fn funded_text_comparison_preserves_non_normalizing_profile_results() {
    use filament_exact::{
        admit_text, compare_text_with_funding, ComparisonOperator, Meter, TextPayload, TextProfile,
        TextType,
    };
    for profile in [TextProfile::BinaryUtf8, TextProfile::UnicodeScalars] {
        let target = TextType::new(0, 20, profile).unwrap();
        let make = |value: &str| {
            admit_text(
                &TextPayload::from_utf8(value.as_bytes()).unwrap(),
                &target,
                &mut Meter::new(scalar_limits()),
            )
            .completed()
            .unwrap()
        };
        let a = make("aé");
        let b = make("aê");
        let prefix = make("a");
        for (left, right, operator, expected) in [
            (&a, &b, ComparisonOperator::Less, true),
            (&a, &b, ComparisonOperator::Equal, false),
            (&prefix, &a, ComparisonOperator::Less, true),
            (&a, &a, ComparisonOperator::Equal, true),
        ] {
            let actual = compare_text_with_funding(
                operator,
                left,
                right,
                &mut Meter::new(scalar_limits()),
                &mut permit,
            )
            .unwrap()
            .unwrap()
            .completed()
            .unwrap();
            assert_eq!(actual, expected);
        }
    }
}

#[trace("FR-418-AC-2", "FR-418-AC-9")]
#[test]
fn funded_text_non_normalizing_copy_and_compare_stop_at_each_event() {
    use filament_exact::{
        admit_text, compare_text_with_funding, ComparisonOperator, Meter, TextPayload, TextProfile,
        TextType,
    };
    let target = TextType::new(0, 20, TextProfile::UnicodeScalars).unwrap();
    let text = admit_text(
        &TextPayload::from_utf8("aé".as_bytes()).unwrap(),
        &target,
        &mut Meter::new(scalar_limits()),
    )
    .completed()
    .unwrap();
    let mut events = 0;
    let _ = compare_text_with_funding(
        ComparisonOperator::Equal,
        &text,
        &text,
        &mut Meter::new(scalar_limits()),
        &mut |_| {
            events += 1;
            Ok::<_, usize>(())
        },
    )
    .unwrap();
    for denied in 0..events {
        let mut seen = 0;
        let result = compare_text_with_funding(
            ComparisonOperator::Equal,
            &text,
            &text,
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
        assert!(matches!(result,Err(ValueFundingError::Policy(at)) if at==denied));
        assert_eq!(seen, denied + 1);
    }
}

#[trace("FR-418-AC-9")]
#[test]
fn raw_rational_hooks_preserve_unit_caller_operations_without_meter() {
    let a = Rational::new(Integer::from(2_i64), Integer::from(3_i64)).unwrap();
    let b = Rational::new(Integer::from(3_i64), Integer::from(5_i64)).unwrap();
    let rational = |n: i64, d: i64| Rational::new(Integer::from(n), Integer::from(d)).unwrap();
    assert_eq!(
        a.add_with_funding(&b, &mut permit).unwrap(),
        rational(19, 15)
    );
    assert_eq!(
        a.sub_with_funding(&b, &mut permit).unwrap(),
        rational(1, 15)
    );
    assert_eq!(a.mul_with_funding(&b, &mut permit).unwrap(), rational(2, 5));
    assert_eq!(
        a.div_with_funding(&b, &mut permit).unwrap(),
        Some(rational(10, 9))
    );
    assert_eq!(a.neg_with_funding(&mut permit).unwrap(), rational(-2, 3));
    assert_eq!(
        a.pow_with_funding(&Integer::from(-3_i64), &mut permit)
            .unwrap(),
        Some(rational(27, 8))
    );
    assert_eq!(
        a.compare_with_funding(&b, &mut permit).unwrap(),
        Ordering::Greater
    );
    let zero = rational(0, 1);
    assert_eq!(a.div_with_funding(&zero, &mut permit).unwrap(), None);
    assert_eq!(
        zero.pow_with_funding(&Integer::from(-1_i64), &mut permit)
            .unwrap(),
        None
    );
}

#[trace("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
#[test]
fn raw_rational_power_denies_every_actual_work_storage_and_initialization_event() {
    let value = Rational::new(Integer::from(2_i64), Integer::from(3_i64)).unwrap();
    let exponent = Integer::from(-5_i64);
    let mut events = Vec::new();
    let actual = value
        .pow_with_funding(&exponent, &mut |request| {
            events.push(request);
            Ok::<_, usize>(())
        })
        .unwrap()
        .unwrap();
    assert_eq!(
        actual,
        Rational::new(Integer::from(243_i64), Integer::from(32_i64)).unwrap()
    );
    assert!(events
        .iter()
        .any(|request| matches!(request, ValueFundingRequest::InitializeInteger { .. })));
    for denied in 0..events.len() {
        let mut seen = 0;
        let result = value.pow_with_funding(&exponent, &mut |request| {
            assert_eq!(request, events[seen]);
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

#[trace("FR-418-AC-2", "FR-418-AC-11")]
#[test]
fn numeric_copy_reports_actual_limb_length_before_physical_capacity() {
    use filament_exact::{IntegerDecimalBudget, Reservation, ReservationDenied};
    struct Logical {
        events: Vec<(&'static str, usize)>,
        deny: bool,
    }
    impl Reservation for Logical {
        fn reserve(&mut self, bytes: usize) -> Result<(), ReservationDenied> {
            self.events.push(("physical", bytes));
            Ok(())
        }
        fn initialize_integer(
            &mut self,
            _previous: usize,
            limbs: usize,
        ) -> Result<(), ReservationDenied> {
            self.events.push(("numeric", limbs));
            if self.deny {
                Err(ReservationDenied)
            } else {
                Ok(())
            }
        }
        fn initialize_payload(
            &mut self,
            _retention: filament_exact::ValueRetention,
            bytes: usize,
        ) -> Result<(), ReservationDenied> {
            self.events.push(("payload", bytes));
            Ok(())
        }
    }
    impl IntegerDecimalBudget for Logical {
        fn work(&mut self, _: u64) -> Result<(), ReservationDenied> {
            Ok(())
        }
    }
    let source: Integer = "340282366920938463463374607431768211456".parse().unwrap();
    // A native 129-bit parse initializes its actual padded six-limb work block,
    // independently of the five canonical limbs retained after trimming.
    let mut owner = Logical {
        events: vec![],
        deny: false,
    };
    let copied =
        Integer::parse_reserved("340282366920938463463374607431768211456", &mut owner).unwrap();
    assert_eq!(copied, source);
    assert_eq!(owner.events[0], ("numeric", 6));
    assert_eq!(owner.events[1], ("physical", 24));
    let mut denied = Logical {
        events: vec![],
        deny: true,
    };
    assert!(
        Integer::parse_reserved("340282366920938463463374607431768211456", &mut denied).is_err()
    );
    assert_eq!(denied.events, [("numeric", 6)]);
    let mut rendered = Logical {
        events: vec![],
        deny: false,
    };
    let spelling = source
        .try_to_decimal_string_with_budget(39, &mut rendered)
        .unwrap();
    assert_eq!(spelling.len(), 39);
    let at = rendered
        .events
        .iter()
        .position(|e| *e == ("payload", 39))
        .unwrap();
    assert_eq!(rendered.events[at + 1], ("physical", 39));
}

#[trace("FR-418-AC-2", "FR-418-AC-9")]
#[test]
fn funded_planned_equality_preserves_nested_map_plan_and_first_callback_failure() {
    use filament_exact::{
        from_admitted_map, planned_equality_with_plan_with_funding, MapType, Meter, Value,
        ValueType,
    };
    let map_type = MapType::new(ValueType::Integer, ValueType::String, None).unwrap();
    let make = |reversed: bool, changed: bool| {
        let mut entries = vec![
            (Value::Integer(1_i64.into()), Value::String("a".into())),
            (
                Value::Integer(2_i64.into()),
                Value::String(if changed { "c" } else { "b" }.into()),
            ),
        ];
        if reversed {
            entries.reverse();
        }
        from_admitted_map(map_type.clone(), entries).unwrap()
    };
    let left = make(false, false);
    let right = make(true, false);
    let changed = make(true, true);
    for (other, equal) in [(&right, true), (&changed, false)] {
        let mut events = Vec::new();
        let evaluated = planned_equality_with_plan_with_funding(
            &left,
            other,
            &mut Meter::new(scalar_limits()),
            &mut |request| {
                events.push(request);
                Ok::<_, usize>(())
            },
        )
        .unwrap()
        .completed()
        .unwrap();
        assert_eq!(evaluated.equal(), equal);
        assert_eq!(evaluated.plan().pair_events(), &Integer::from(5_i64));
        assert!(events
            .iter()
            .any(|e| matches!(e, ValueFundingRequest::InitializePayload { .. })));
        for denied in 0..events.len() {
            let mut seen = 0;
            let stopped = planned_equality_with_plan_with_funding(
                &left,
                other,
                &mut Meter::new(scalar_limits()),
                &mut |request| {
                    assert_eq!(request, events[seen]);
                    let at = seen;
                    seen += 1;
                    if at == denied {
                        Err(at)
                    } else {
                        Ok(())
                    }
                },
            );
            assert!(matches!(stopped, Err(ValueFundingError::Policy(at)) if at == denied));
            assert_eq!(seen, denied + 1);
        }
    }
}

#[trace("FR-418-AC-4", "FR-418-AC-9", "FR-418-AC-11")]
#[test]
fn planned_equality_has_prior_permission_for_each_actual_native_block() {
    use filament_exact::{
        from_admitted_map, planned_equality_with_plan_with_funding, MapType, Meter, Value,
        ValueType,
    };
    let make = |reverse: bool| {
        let mut entries: Vec<_> = (0_i64..16)
            .map(|n| (Value::Integer(n.into()), Value::String(n.to_string())))
            .collect();
        if reverse {
            entries.reverse();
        }
        from_admitted_map(
            MapType::new(ValueType::Integer, ValueType::String, None).unwrap(),
            entries,
        )
        .unwrap()
    };
    let left = make(false);
    let right = make(true);
    let mut meter = Meter::new(scalar_limits());
    let mut admitted = 0_u64;
    let mut requested = 0_u64;
    let mut result = None;
    let actual = allocation_counter::measure(|| {
        result = Some(planned_equality_with_plan_with_funding(
            &left,
            &right,
            &mut meter,
            &mut |request| {
                if let ValueFundingRequest::Reserve { bytes } = request {
                    if bytes != 0 {
                        admitted += 1;
                        requested += u64::try_from(bytes).unwrap();
                    }
                }
                Ok::<_, usize>(())
            },
        ));
    });
    assert!(result.unwrap().unwrap().completed().unwrap().equal());
    assert!(admitted > 0);
    assert_eq!(actual.count_total, admitted);
    assert_eq!(actual.bytes_total, requested);
}

#[trace("FR-418-AC-6", "FR-418-AC-9")]
#[test]
fn borrowed_unit_integer_and_reduced_rational_joins_use_native_relations() {
    let left = UnitId::declared(node("a"));
    let right = UnitId::declared(node("b"));
    assert_eq!(
        left.compare_with_funding(&right, &mut permit),
        Ok(Ordering::Less)
    );
    let a: Integer = "340282366920938463463374607431768211456".parse().unwrap();
    let b: Integer = "340282366920938463463374607431768211457".parse().unwrap();
    assert_eq!(a.compare_with_funding(&b, &mut permit), Ok(Ordering::Less));
    let rational = Rational::new(a.clone(), Integer::from(3_i64)).unwrap();
    let same = Rational::new(a.clone(), Integer::from(3_i64)).unwrap();
    let different = Rational::new(b, Integer::from(3_i64)).unwrap();
    let mut result = None;
    let actual = allocation_counter::measure(|| {
        result = Some(rational.same_with_funding(&same, &mut permit));
    });
    assert_eq!(result, Some(Ok(true)));
    assert_eq!(
        actual.count_total, 0,
        "reduced-part equality needs no cross-products"
    );
    assert_eq!(
        rational.same_with_funding(&different, &mut permit),
        Ok(false)
    );
}

#[trace("FR-418-AC-4", "FR-418-AC-9")]
#[test]
fn native_charge_refusal_moves_the_original_exact_amount_without_a_hidden_allocation() {
    use filament_exact::{Charge, ChargePoint, LimitKind, Meter};
    let amount: Integer = "340282366920938463463374607431768211456".parse().unwrap();
    let expected = amount.clone();
    let mut meter = Meter::new(scalar_limits());
    let mut result = None;
    let mut blocks = 0;
    let actual = allocation_counter::measure(|| {
        result = Some(
            meter.charge_with_funding(
                Charge::new(ChargePoint::IntegerArithmeticArithmetic)
                    .exact_size(LimitKind::IntegerBits, amount),
                &mut |request| {
                    if matches!(request, ValueFundingRequest::Reserve { .. }) {
                        blocks += 1;
                    }
                    Ok::<_, usize>(())
                },
            ),
        );
    });
    let incomplete = result.unwrap().unwrap().unwrap_err();
    assert_eq!(incomplete.next_charge, expected);
    assert_eq!(incomplete.limit_kind, LimitKind::IntegerBits);
    assert_eq!(blocks, 0);
    assert_eq!(actual.count_total, 0);
}

#[trace("FR-418-AC-4", "FR-418-AC-9", "FR-418-AC-11")]
#[test]
fn native_charge_capture_has_prior_permission_for_each_real_copy_and_buffer() {
    use filament_exact::{Charge, ChargePoint, LimitKind, Meter};
    let amount: Integer = "340282366920938463463374607431768211456".parse().unwrap();
    let expected = amount.clone();
    let mut meter = Meter::new(scalar_limits());
    meter.enable_charge_capture(4, 8);
    let mut result = None;
    let mut blocks = 0_u64;
    let mut bytes = 0_u64;
    let actual = allocation_counter::measure(|| {
        result = Some(
            meter.charge_with_funding(
                Charge::new(ChargePoint::IntegerArithmeticArithmetic)
                    .exact_size(LimitKind::IntegerBits, amount),
                &mut |request| {
                    if let ValueFundingRequest::Reserve { bytes: requested } = request {
                        if requested != 0 {
                            blocks += 1;
                            bytes += u64::try_from(requested).unwrap();
                        }
                    }
                    Ok::<_, usize>(())
                },
            ),
        );
    });
    assert_eq!(result.unwrap().unwrap().unwrap_err().next_charge, expected);
    let capture = meter.disable_charge_capture().unwrap().unwrap();
    assert_eq!(capture.events().len(), 1);
    assert_eq!(
        capture.events()[0].sizes[0],
        (LimitKind::IntegerBits, expected)
    );
    assert_eq!(actual.count_total, blocks);
    assert_eq!(actual.bytes_total, bytes);
    assert!(
        blocks >= 3,
        "actual scalar copy, size buffer and event buffer"
    );
}

#[trace("FR-418-AC-3", "FR-418-AC-9")]
#[test]
fn native_charge_callbacks_use_the_original_consumed_scope_outside_its_lock() {
    use filament_exact::{Charge, ChargePoint, LimitKind, WorkScope};
    let scope = WorkScope::new(scalar_limits());
    scope
        .meter()
        .charge(Charge::new(ChargePoint::ModelCandidate).work(Integer::from(7_u64)))
        .unwrap();
    let mut meter = scope.meter();
    let mut mechanical = 0_u64;
    let mut callback = |request| {
        if let ValueFundingRequest::Work { units } = request {
            scope
                .meter()
                .charge(Charge::new(ChargePoint::ModelCandidate).work(Integer::from(units)))
                .map_err(|_| "original scope denied")?;
            mechanical += units;
        }
        Ok::<_, &'static str>(())
    };
    let charge = Charge::new(ChargePoint::IntegerArithmeticOperands)
        .exact_size_with_funding(LimitKind::IntegerBits, Integer::from(5_u64), &mut callback)
        .unwrap();
    assert_eq!(meter.charge_with_funding(charge, &mut callback), Ok(Ok(())));
    assert_eq!(scope.consumed_work(), 7 + mechanical + 1);
    assert_eq!(meter.consumed(LimitKind::WorkUnits), scope.consumed_work());
}

#[trace("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-6", "FR-418-AC-11")]
#[test]
fn effective_identity_copy_exposes_each_real_chain_slot_string_and_block_before_action() {
    let source = EffectiveId::new(
        Some(effective("parent")),
        OriginalDeclarationKey::new("package", "member"),
    );
    let expected = EffectiveId::new(
        Some(effective("parent")),
        OriginalDeclarationKey::new("package", "member"),
    );
    let mut events = Vec::new();
    assert_eq!(
        source
            .try_clone_with_funding(&mut |request| {
                events.push(request);
                Ok::<_, usize>(())
            })
            .unwrap(),
        expected
    );
    let slot_bytes = std::mem::size_of::<OriginalDeclarationKey>();
    assert_eq!(events.iter().filter(|event| matches!(event, ValueFundingRequest::InitializePayload { initialized_bytes, .. } if *initialized_bytes == slot_bytes)).count(), 2);
    for denied in 0..events.len() {
        let mut seen = 0;
        let stopped = source.try_clone_with_funding(&mut |request| {
            assert_eq!(request, events[seen]);
            let at = seen;
            seen += 1;
            if at == denied {
                Err(at)
            } else {
                Ok(())
            }
        });
        assert!(matches!(stopped, Err(ValueFundingError::Policy(at)) if at == denied));
        assert_eq!(seen, denied + 1);
        assert_eq!(source, expected);
    }
    let mut blocks = 0_u64;
    let mut bytes = 0_u64;
    let mut copied = None;
    let actual = allocation_counter::measure(|| {
        copied = Some(source.try_clone_with_funding(&mut |request| {
            if let ValueFundingRequest::Reserve { bytes: size } = request {
                if size != 0 {
                    blocks += 1;
                    bytes += u64::try_from(size).unwrap();
                }
            }
            Ok::<_, usize>(())
        }));
    });
    assert_eq!(copied.unwrap().unwrap(), expected);
    assert_eq!(
        blocks, 5,
        "one flat chain plus both strings of each component"
    );
    assert_eq!(actual.count_total, blocks);
    assert_eq!(actual.bytes_total, bytes);
}

#[cfg(feature = "test-support")]
#[trace("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
#[test]
fn rational_finish_preserves_public_suffix_and_checks_the_reduced_pair() {
    use filament_exact::{
        evaluate_rational_arithmetic_with_funding, finish_rational_arithmetic_with_funding, Meter,
        Outcome, RationalArithmetic, Refusal, Undefined,
    };
    // Start both paths at the same log capacity and meter position. The
    // test-support log itself uses caller-funded allocation.
    let before_finish = || {
        use filament_exact::{Charge, ChargePoint, LimitKind};
        let mut m = Meter::new(scalar_limits());
        m.charge(
            Charge::new(ChargePoint::RationalArithmeticOperands)
                .size(LimitKind::IntegerBits, 2)
                .size(LimitKind::ValueOccurrences, 2),
        )
        .unwrap();
        m.charge(
            Charge::new(ChargePoint::RationalArithmeticArithmetic).size(LimitKind::IntegerBits, 4),
        )
        .unwrap();
        m
    };
    let half = Rational::new(Integer::one(), Integer::from(2_i64)).unwrap();
    let singleton = |v: i64| IntegerInterval::new(v.into(), v.into()).unwrap();
    for bound in [1, 4] {
        let domain = RationalDomain::new(singleton(bound), singleton(bound)).unwrap();
        let mut full = Meter::new(scalar_limits());
        let mut all = Vec::new();
        let public = evaluate_rational_arithmetic_with_funding(
            RationalArithmetic::Add(&half, &half),
            Some(&domain),
            &mut full,
            &mut |r| {
                all.push(r);
                Ok::<_, usize>(())
            },
        )
        .unwrap();
        let mut suffix = before_finish();
        let mut events = Vec::new();
        let finished =
            finish_rational_arithmetic_with_funding(4, 4, Some(&domain), &mut suffix, &mut |r| {
                events.push(r);
                Ok::<_, usize>(())
            })
            .unwrap();
        assert_eq!(public, finished);
        assert_eq!(full.admitted_charges(), suffix.admitted_charges());
        assert!(!events.is_empty() && all.ends_with(&events));
        if bound == 1 {
            assert_eq!(
                finished.completed().unwrap(),
                Rational::from_integer(Integer::one())
            );
            assert_eq!(suffix.admission_count(), 4);
        } else {
            assert!(
                matches!(finished, Outcome::Refused(Refusal::RationalOutOfDomain {target}) if *target == domain)
            );
            assert_eq!(suffix.admission_count(), 3);
        }
        for denied in 0..events.len() {
            let mut seen = 0;
            let stopped = finish_rational_arithmetic_with_funding(
                4,
                4,
                Some(&domain),
                &mut before_finish(),
                &mut |r| {
                    assert_eq!(r, events[seen]);
                    seen += 1;
                    if seen == denied + 1 {
                        Err(denied)
                    } else {
                        Ok(())
                    }
                },
            );
            assert_eq!(stopped, Err(ValueFundingError::Policy(denied)));
            assert_eq!(seen, denied + 1);
        }
    }
    let zero = finish_rational_arithmetic_with_funding(
        1,
        0,
        None,
        &mut Meter::new(scalar_limits()),
        &mut permit,
    )
    .unwrap();
    assert!(matches!(
        zero,
        Outcome::Undefined(Undefined::DivisionByZero)
    ));
}

#[trace("FR-418-AC-9")]
#[test]
fn rational_signed_parts_use_the_public_reduction_and_domain() {
    use filament_exact::{
        evaluate_rational_arithmetic, finish_rational_arithmetic_with_funding,
        rational_divide_parts_i64 as divide, rational_negate_parts_i64 as negate, Meter,
        NativeRationalRefusal, Outcome, RationalArithmetic, Refusal, Undefined,
    };
    let singleton = |v: i64| IntegerInterval::new(v.into(), v.into()).unwrap();
    let left = Rational::new(2_i64.into(), 4_i64.into()).unwrap();
    let right = Rational::new((-3_i64).into(), 6_i64.into()).unwrap();
    let (n, d) = divide((2, 4), (-3, 6)).unwrap().completed().unwrap();
    assert_eq!((n, d), (12, -12));
    for bound in [-1, 1] {
        let domain = RationalDomain::new(singleton(bound), singleton(1)).unwrap();
        let actual = finish_rational_arithmetic_with_funding(
            n,
            d,
            Some(&domain),
            &mut Meter::new(scalar_limits()),
            &mut permit,
        )
        .unwrap();
        assert_eq!(
            actual,
            evaluate_rational_arithmetic(
                RationalArithmetic::Divide(&left, &right),
                Some(&domain),
                &mut Meter::new(scalar_limits())
            )
        );
        if bound == -1 {
            assert_eq!(
                actual.completed().unwrap(),
                Rational::from_integer((-1_i64).into())
            );
        } else {
            assert!(
                matches!(actual, Outcome::Refused(Refusal::RationalOutOfDomain{target}) if *target == domain)
            );
        }
    }
    assert_eq!(
        divide((1, 2), (0, 3)),
        Ok(Outcome::Undefined(Undefined::DivisionByZero))
    );
    assert_eq!(
        divide((1, 2), (0, 0)),
        Err(NativeRationalRefusal::ZeroDenominator)
    );
    assert_eq!(negate((1, -2)), Err(NativeRationalRefusal::NonCanonical));
    let raw = negate((i64::MIN, 1)).unwrap();
    assert_eq!(raw, (1_i128 << 63, 1));
    let min = Rational::from_integer(i64::MIN.into());
    assert_eq!(
        finish_rational_arithmetic_with_funding(
            raw.0,
            raw.1,
            None,
            &mut Meter::new(scalar_limits()),
            &mut permit
        )
        .unwrap(),
        evaluate_rational_arithmetic(
            RationalArithmetic::Negate(&min),
            None,
            &mut Meter::new(scalar_limits())
        )
    );
}
