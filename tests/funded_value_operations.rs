// SPDX-License-Identifier: AGPL-3.0-or-later
//! Public caller-funded value operation contracts (FR-418).

use filament_exact::{
    compare_keys, compare_keys_with_funding, from_admitted_map, Cancel, CancelCause,
    CardinalityBound, Decimal, DecimalType, FloatType, IeeeValue, IeeeWidth, Integer,
    IntegerInterval, MapType, Rational, RoundingMode, Value, ValueFundingError,
    ValueFundingRequest, ValueLimits, ValueType,
};
use ix_trace_rs::trace;
use std::cmp::Ordering;

fn integer(value: i64) -> Value {
    Value::Integer(Integer::from(value))
}
fn string(value: &str) -> Value {
    Value::String(value.into())
}
fn map(values: ValueType, entries: Vec<(Value, Value)>) -> Value {
    from_admitted_map(
        MapType::new(ValueType::String, values, None).unwrap(),
        entries,
        &filament_exact::Bounds::new(
            filament_exact::ValueLimits {
                integer_bits: u64::MAX,
                decimal_digits: u64::MAX,
                scale_expansion: u64::MAX,
                text_input_bytes: u64::MAX,
                text_scalars: u64::MAX,
                normalized_scalars: u64::MAX,
                unit_edges: u64::MAX,
                value_occurrences: u64::MAX,
            },
            filament_exact::Cancel::new(),
        ),
        &filament_exact::StorageBudget::new(filament_exact::StorageClass::Workspace, 1 << 30),
    )
    .unwrap()
}
fn accept(_: ValueFundingRequest) -> Result<(), &'static str> {
    Ok(())
}

#[trace("FR-418-AC-1", "FR-410-AC-7", "FR-410-AC-8", "FR-410-AC-9")]
#[test]
fn funded_keys_preserve_nested_map_and_float_relations() {
    let first = map(
        ValueType::Integer,
        vec![(string("b"), integer(2)), (string("a"), integer(1))],
    );
    let reordered = map(
        ValueType::Integer,
        vec![(string("a"), integer(1)), (string("b"), integer(2))],
    );
    let larger = map(
        ValueType::Integer,
        vec![(string("a"), integer(1)), (string("b"), integer(3))],
    );
    let inner = ValueType::map(MapType::new(ValueType::String, ValueType::Integer, None).unwrap());
    let nested_a = map(inner.clone(), vec![(string("nested"), first.clone())]);
    let nested_b = map(inner, vec![(string("nested"), reordered.clone())]);
    for (a, b, expected) in [
        (&first, &reordered, Some(Ordering::Equal)),
        (&first, &larger, Some(Ordering::Less)),
        (&nested_a, &nested_b, Some(Ordering::Equal)),
        (&first, &integer(1), None),
    ] {
        assert_eq!(compare_keys_with_funding(a, b, &mut accept), Ok(expected));
        assert_eq!(compare_keys(a, b), expected);
    }
    let float = Value::Float(IeeeValue::binary64(0));
    assert_eq!(
        compare_keys_with_funding(&float, &float, &mut accept),
        Ok(None)
    );
    let float_type = MapType::new(
        ValueType::Float(FloatType::exact(IeeeWidth::Binary64)),
        ValueType::Integer,
        None,
    )
    .unwrap();
    let negative = from_admitted_map(
        float_type.clone(),
        vec![(Value::Float(IeeeValue::binary64(1 << 63)), integer(1))],
        &filament_exact::Bounds::new(
            filament_exact::ValueLimits {
                integer_bits: u64::MAX,
                decimal_digits: u64::MAX,
                scale_expansion: u64::MAX,
                text_input_bytes: u64::MAX,
                text_scalars: u64::MAX,
                normalized_scalars: u64::MAX,
                unit_edges: u64::MAX,
                value_occurrences: u64::MAX,
            },
            filament_exact::Cancel::new(),
        ),
        &filament_exact::StorageBudget::new(filament_exact::StorageClass::Workspace, 1 << 30),
    )
    .unwrap();
    let positive = from_admitted_map(
        float_type,
        vec![(float, integer(1))],
        &filament_exact::Bounds::new(
            filament_exact::ValueLimits {
                integer_bits: u64::MAX,
                decimal_digits: u64::MAX,
                scale_expansion: u64::MAX,
                text_input_bytes: u64::MAX,
                text_scalars: u64::MAX,
                normalized_scalars: u64::MAX,
                unit_edges: u64::MAX,
                value_occurrences: u64::MAX,
            },
            filament_exact::Cancel::new(),
        ),
        &filament_exact::StorageBudget::new(filament_exact::StorageClass::Workspace, 1 << 30),
    )
    .unwrap();
    assert_eq!(
        compare_keys_with_funding(&negative, &positive, &mut accept),
        Ok(Some(Ordering::Less))
    );
}

#[trace("FR-418-AC-1")]
#[test]
fn funded_numeric_keys_match_independent_rational_and_decimal_orders() {
    for a in -3_i64..=3 {
        for b in -3_i64..=3 {
            for d in 1_i64..=3 {
                let left =
                    Value::Rational(Rational::new(Integer::from(a), Integer::from(d)).unwrap());
                let right =
                    Value::Rational(Rational::new(Integer::from(b), Integer::from(2_i64)).unwrap());
                let expected = Some((a * 2).cmp(&(b * d)));
                assert_eq!(
                    compare_keys_with_funding(&left, &right, &mut accept),
                    Ok(expected)
                );
                assert_eq!(compare_keys(&left, &right), expected);
                let left = Value::Decimal(Decimal::new(Integer::from(a), 1));
                let right = Value::Decimal(Decimal::new(Integer::from(b), 2));
                assert_eq!(
                    compare_keys_with_funding(&left, &right, &mut accept),
                    Ok(Some((a * 10).cmp(&b)))
                );
            }
        }
    }
    let wide = Integer::one().shifted_left(4096);
    let left =
        Value::Rational(Rational::new(wide.add(&Integer::one()), Integer::from(3_i64)).unwrap());
    let right = Value::Rational(Rational::new(wide, Integer::from(3_i64)).unwrap());
    assert_eq!(
        compare_keys_with_funding(&left, &right, &mut accept),
        Ok(Some(Ordering::Greater))
    );
}

#[trace("FR-418-AC-1", "FR-410-AC-4")]
#[test]
fn funded_map_membership_preserves_types_bounds_and_first_failure() {
    let declared = ValueType::map(
        MapType::new(
            ValueType::String,
            ValueType::Integer,
            Some(CardinalityBound::new(0, 1).unwrap()),
        )
        .unwrap(),
    );
    let ValueType::Map(shape) = &declared else {
        unreachable!()
    };
    let good = from_admitted_map(
        (**shape).clone(),
        vec![(string("a"), integer(1))],
        &filament_exact::Bounds::new(
            filament_exact::ValueLimits {
                integer_bits: u64::MAX,
                decimal_digits: u64::MAX,
                scale_expansion: u64::MAX,
                text_input_bytes: u64::MAX,
                text_scalars: u64::MAX,
                normalized_scalars: u64::MAX,
                unit_edges: u64::MAX,
                value_occurrences: u64::MAX,
            },
            filament_exact::Cancel::new(),
        ),
        &filament_exact::StorageBudget::new(filament_exact::StorageClass::Workspace, 1 << 30),
    )
    .unwrap();
    let bad_value = from_admitted_map(
        (**shape).clone(),
        vec![(string("a"), Value::Boolean(true))],
        &filament_exact::Bounds::new(
            filament_exact::ValueLimits {
                integer_bits: u64::MAX,
                decimal_digits: u64::MAX,
                scale_expansion: u64::MAX,
                text_input_bytes: u64::MAX,
                text_scalars: u64::MAX,
                normalized_scalars: u64::MAX,
                unit_edges: u64::MAX,
                value_occurrences: u64::MAX,
            },
            filament_exact::Cancel::new(),
        ),
        &filament_exact::StorageBudget::new(filament_exact::StorageClass::Workspace, 1 << 30),
    )
    .unwrap();
    let bad_bound = from_admitted_map(
        (**shape).clone(),
        vec![(string("a"), integer(1)), (string("b"), integer(2))],
        &filament_exact::Bounds::new(
            filament_exact::ValueLimits {
                integer_bits: u64::MAX,
                decimal_digits: u64::MAX,
                scale_expansion: u64::MAX,
                text_input_bytes: u64::MAX,
                text_scalars: u64::MAX,
                normalized_scalars: u64::MAX,
                unit_edges: u64::MAX,
                value_occurrences: u64::MAX,
            },
            filament_exact::Cancel::new(),
        ),
        &filament_exact::StorageBudget::new(filament_exact::StorageClass::Workspace, 1 << 30),
    )
    .unwrap();
    let wrong_type = map(ValueType::Integer, vec![(string("a"), integer(1))]);
    for (value, expected) in [
        (&good, true),
        (&bad_value, false),
        (&bad_bound, false),
        (&wrong_type, false),
        (&integer(1), false),
    ] {
        assert_eq!(
            declared.admits_with_funding(value, &mut accept),
            Ok(expected)
        );
        assert_eq!(declared.admits(value), expected);
    }
    let bounded = ValueType::Int(
        IntegerInterval::new(Integer::from(-10_i64), Integer::from(10_i64)).unwrap(),
    );
    let declared = ValueType::map(MapType::new(ValueType::String, bounded, None).unwrap());
    let ValueType::Map(shape) = &declared else {
        unreachable!()
    };
    let value = from_admitted_map(
        (**shape).clone(),
        vec![(string("a"), integer(9))],
        &filament_exact::Bounds::new(
            filament_exact::ValueLimits {
                integer_bits: u64::MAX,
                decimal_digits: u64::MAX,
                scale_expansion: u64::MAX,
                text_input_bytes: u64::MAX,
                text_scalars: u64::MAX,
                normalized_scalars: u64::MAX,
                unit_edges: u64::MAX,
                value_occurrences: u64::MAX,
            },
            filament_exact::Cancel::new(),
        ),
        &filament_exact::StorageBudget::new(filament_exact::StorageClass::Workspace, 1 << 30),
    )
    .unwrap();
    assert_eq!(declared.admits_with_funding(&value, &mut accept), Ok(true));
    let decimal = DecimalType::new(
        Integer::from(-100_i64),
        Integer::from(100_i64),
        0,
        3,
        RoundingMode::Exact,
    )
    .unwrap();
    let declared =
        ValueType::map(MapType::new(ValueType::String, ValueType::Decimal(decimal), None).unwrap());
    let ValueType::Map(shape) = &declared else {
        unreachable!()
    };
    let value = from_admitted_map(
        (**shape).clone(),
        vec![(
            string("a"),
            Value::Decimal(Decimal::new(Integer::from(12_i64), 1)),
        )],
        &filament_exact::Bounds::new(
            filament_exact::ValueLimits {
                integer_bits: u64::MAX,
                decimal_digits: u64::MAX,
                scale_expansion: u64::MAX,
                text_input_bytes: u64::MAX,
                text_scalars: u64::MAX,
                normalized_scalars: u64::MAX,
                unit_edges: u64::MAX,
                value_occurrences: u64::MAX,
            },
            filament_exact::Cancel::new(),
        ),
        &filament_exact::StorageBudget::new(filament_exact::StorageClass::Workspace, 1 << 30),
    )
    .unwrap();
    assert_eq!(declared.admits_with_funding(&value, &mut accept), Ok(true));
}

fn assert_all_event_denials<T: std::fmt::Debug + PartialEq>(
    mut run: impl FnMut(
        &mut dyn FnMut(ValueFundingRequest) -> Result<(), usize>,
    ) -> Result<T, ValueFundingError<usize>>,
    expected: T,
) {
    let mut baseline = Vec::new();
    assert_eq!(
        run(&mut |event| {
            baseline.push(event);
            Ok(())
        }),
        Ok(expected)
    );
    assert!(baseline
        .iter()
        .any(|event| matches!(event, ValueFundingRequest::Reserve { .. })));
    for denied in 0..baseline.len() {
        let mut events = Vec::new();
        let result = run(&mut |event| {
            events.push(event);
            if events.len() == denied + 1 {
                Err(denied)
            } else {
                Ok(())
            }
        });
        assert_eq!(
            result,
            Err(ValueFundingError::Policy(denied)),
            "denied event {denied}"
        );
        assert_eq!(events, baseline[..=denied], "no request follows refusal");
    }
}

#[trace("FR-418-AC-2")]
#[test]
fn every_traversal_comparison_and_growth_refusal_stops_immediately() {
    let wide = Integer::one().shifted_left(160);
    let ratio =
        Value::Rational(Rational::new(wide.add(&Integer::one()), Integer::from(3_i64)).unwrap());
    let left = map(
        ValueType::Rational(
            filament_exact::RationalDomain::new(
                IntegerInterval::new(Integer::from(-100_i64), Integer::from(100_i64)).unwrap(),
                IntegerInterval::new(Integer::one(), Integer::from(100_i64)).unwrap(),
            )
            .unwrap(),
        ),
        vec![(string("b"), ratio.clone()), (string("a"), ratio.clone())],
    );
    let right = left.clone();
    assert_all_event_denials(
        |policy| compare_keys_with_funding(&left, &right, &mut |event| policy(event)),
        Some(Ordering::Equal),
    );
    let decimal = DecimalType::new(
        Integer::from(-1000_i64),
        Integer::from(1000_i64),
        0,
        3,
        RoundingMode::Exact,
    )
    .unwrap();
    let declared =
        ValueType::map(MapType::new(ValueType::String, ValueType::Decimal(decimal), None).unwrap());
    let ValueType::Map(shape) = &declared else {
        unreachable!()
    };
    let value = from_admitted_map(
        (**shape).clone(),
        vec![(
            string("a"),
            Value::Decimal(Decimal::new(Integer::from(12_i64), 1)),
        )],
        &filament_exact::Bounds::new(
            filament_exact::ValueLimits {
                integer_bits: u64::MAX,
                decimal_digits: u64::MAX,
                scale_expansion: u64::MAX,
                text_input_bytes: u64::MAX,
                text_scalars: u64::MAX,
                normalized_scalars: u64::MAX,
                unit_edges: u64::MAX,
                value_occurrences: u64::MAX,
            },
            filament_exact::Cancel::new(),
        ),
        &filament_exact::StorageBudget::new(filament_exact::StorageClass::Workspace, 1 << 30),
    )
    .unwrap();
    assert_all_event_denials(
        |policy| declared.admits_with_funding(&value, &mut |event| policy(event)),
        true,
    );
}

fn limits(_work_units: u64) -> ValueLimits {
    ValueLimits {
        integer_bits: u64::MAX,
        decimal_digits: u64::MAX,
        scale_expansion: u64::MAX,
        text_input_bytes: u64::MAX,
        text_scalars: u64::MAX,
        normalized_scalars: u64::MAX,
        unit_edges: u64::MAX,
        value_occurrences: u64::MAX,
    }
}

#[trace("FR-418-AC-2")]
#[test]
fn original_cancellation_is_preserved_before_and_during_both_operations() {
    let value = map(
        ValueType::Integer,
        vec![(string("a"), integer(1)), (string("b"), integer(2))],
    );
    let declared =
        ValueType::map(MapType::new(ValueType::String, ValueType::Integer, None).unwrap());
    for admission in [false, true] {
        for at in [0usize, 9] {
            let cancel = Cancel::new();
            if at == 0 {
                cancel.cancel(CancelCause::Deadline);
            }
            let mut events = 0;
            let mut callback = |_| {
                if events == at {
                    cancel.cancel(CancelCause::Deadline);
                }
                events += 1;
                if cancel.poll() {
                    Err(cancel.cause().unwrap())
                } else {
                    Ok(())
                }
            };
            if admission {
                assert_eq!(
                    declared.admits_with_funding(&value, &mut callback),
                    Err(ValueFundingError::Policy(CancelCause::Deadline))
                );
            } else {
                assert_eq!(
                    compare_keys_with_funding(&value, &value, &mut callback),
                    Err(ValueFundingError::Policy(CancelCause::Deadline))
                );
            }
            assert_eq!(events, at + 1);
        }
    }
}

#[trace("FR-418-AC-5")]
#[test]
fn deeply_nested_maps_and_retained_types_use_bounded_native_stack() {
    std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(|| {
            let mut value = integer(1);
            let mut declared = ValueType::Integer;
            for _ in 0..1024 {
                let shape = MapType::new(ValueType::String, declared, None).unwrap();
                value = from_admitted_map(
                    shape.clone(),
                    vec![(string("x"), value)],
                    &filament_exact::Bounds::new(
                        filament_exact::ValueLimits {
                            integer_bits: u64::MAX,
                            decimal_digits: u64::MAX,
                            scale_expansion: u64::MAX,
                            text_input_bytes: u64::MAX,
                            text_scalars: u64::MAX,
                            normalized_scalars: u64::MAX,
                            unit_edges: u64::MAX,
                            value_occurrences: u64::MAX,
                        },
                        filament_exact::Cancel::new(),
                    ),
                    &filament_exact::StorageBudget::new(
                        filament_exact::StorageClass::Workspace,
                        1 << 30,
                    ),
                )
                .unwrap();
                declared = ValueType::map(shape);
            }
            let mut storage = 0;
            assert_eq!(
                compare_keys_with_funding(&value, &value, &mut |event| {
                    if let ValueFundingRequest::Reserve { bytes } = event {
                        storage += bytes;
                    }
                    Ok::<_, ()>(())
                }),
                Ok(Some(Ordering::Equal))
            );
            assert!(storage > 1024);
            assert_eq!(declared.admits_with_funding(&value, &mut accept), Ok(true));
        })
        .unwrap()
        .join()
        .unwrap();
}

#[trace("FR-418-AC-1", "FR-418-AC-2")]
#[test]
fn retained_type_equality_uses_the_same_funded_leaf_owners() {
    let make = |upper| {
        ValueType::option(ValueType::map(
            MapType::new(
                ValueType::String,
                ValueType::Int(
                    IntegerInterval::new(Integer::from(-10_i64), Integer::from(upper)).unwrap(),
                ),
                Some(CardinalityBound::new(0, 5).unwrap()),
            )
            .unwrap(),
        ))
    };
    let left = make(10_i64);
    let equal = make(10_i64);
    let different = make(11_i64);
    assert_eq!(left.same_with_funding(&equal, &mut accept), Ok(true));
    assert_eq!(left.same_with_funding(&different, &mut accept), Ok(false));
    let mut events = Vec::new();
    assert_eq!(
        left.same_with_funding(&equal, &mut |event| {
            events.push(event);
            Ok::<_, usize>(())
        }),
        Ok(true)
    );
    assert!(!events.is_empty());
    for denied in 0..events.len() {
        let mut prefix = Vec::new();
        assert_eq!(
            left.same_with_funding(&equal, &mut |event| {
                prefix.push(event);
                if prefix.len() == denied + 1 {
                    Err(denied)
                } else {
                    Ok(())
                }
            }),
            Err(ValueFundingError::Policy(denied))
        );
        assert_eq!(prefix, events[..=denied]);
    }
}

#[trace("FR-418-AC-1", "FR-418-AC-2", "FR-418-AC-4")]
#[test]
fn timestamp_keys_preserve_spelling_order_without_hidden_format_allocations() {
    for (left, right) in [
        ("10", "2"),
        ("-1", "-2"),
        (
            "-170141183460469231731687303715884105728",
            "170141183460469231731687303715884105727",
        ),
    ] {
        let a = Value::Timestamp(filament_exact::Timestamp::from_canonical_text(left).unwrap());
        let b = Value::Timestamp(filament_exact::Timestamp::from_canonical_text(right).unwrap());
        let expected = left.as_bytes().cmp(right.as_bytes());
        if let Value::Timestamp(timestamp) = a {
            assert_eq!(
                format!("{timestamp:+06}"),
                format!("{:+06}", timestamp.nanoseconds())
            );
        }
        let mut reserved = 0;
        let mut result = None;
        let allocation = allocation_counter::measure(|| {
            result = Some(compare_keys_with_funding(&a, &b, &mut |event| {
                if let ValueFundingRequest::Reserve { bytes } = event {
                    reserved += bytes;
                }
                Ok::<_, ()>(())
            }));
        });
        assert_eq!(result, Some(Ok(Some(expected))));
        assert_eq!(allocation.bytes_total, reserved as u64);
        assert_eq!(allocation.bytes_current, 0);
        assert_all_event_denials(
            |policy| compare_keys_with_funding(&a, &b, &mut |event| policy(event)),
            Some(expected),
        );
    }
}

#[trace("FR-418-AC-1", "FR-418-AC-2")]
#[test]
fn independently_built_structural_retained_types_and_nested_membership() {
    use filament_exact::{
        BoundedQuantityType, CarriedQuantityType, EffectiveId, EnumShape, NodeKey, OptionValue,
        OriginalDeclarationKey, PathSegment, Quantity, QuantityCarrier, UnitId, VariantId,
    };
    let node = |name: &str| NodeKey::new("p", vec![PathSegment::Text(name.into())], 0).unwrap();
    let effective = |name: &str| EffectiveId::new(None, OriginalDeclarationKey::new("p", name));
    let shape = |owner: &str, case: &str| {
        EnumShape::new(false, [VariantId::new(node(owner), case).unwrap()])
    };
    let quantity = |unit: &str, exponent: i64| {
        ValueType::Quantity(UnitId::compound(vec![(
            node(unit),
            Integer::from(exponent),
        )]))
    };
    let bounded = |unit: &str, minimum: i64| {
        let unit = UnitId::declared(node(unit));
        ValueType::bounded_quantity(
            BoundedQuantityType::new(
                unit.clone(),
                Some(Quantity::new(
                    Rational::from_integer(Integer::from(minimum)),
                    unit,
                )),
                None,
            )
            .unwrap(),
        )
    };
    let carried = |unit: &str| {
        ValueType::carried_quantity(CarriedQuantityType::new(
            UnitId::declared(node(unit)),
            QuantityCarrier::Integer {
                domain: IntegerInterval::new(Integer::from(-2_i64), Integer::from(2_i64)).unwrap(),
                rounding: RoundingMode::Exact,
            },
        ))
    };
    let cases = [
        (
            ValueType::Composite(node("record")),
            ValueType::Composite(node("record")),
            true,
        ),
        (
            ValueType::Composite(node("record")),
            ValueType::Composite(node("other")),
            false,
        ),
        (
            ValueType::Reference(effective("Object")),
            ValueType::Reference(effective("Object")),
            true,
        ),
        (
            ValueType::Reference(effective("Object")),
            ValueType::Reference(effective("Other")),
            false,
        ),
        (
            ValueType::Reference(effective("Object")),
            ValueType::Reference(EffectiveId::new(
                Some(effective("Object")),
                OriginalDeclarationKey::new("p", "Member"),
            )),
            false,
        ),
        (
            ValueType::Enum(shape("enum", "Case")),
            ValueType::Enum(shape("enum", "Case")),
            true,
        ),
        (
            ValueType::Enum(shape("enum", "Case")),
            ValueType::Enum(shape("other", "Case")),
            false,
        ),
        (
            ValueType::Enum(shape("enum", "Case")),
            ValueType::Enum(shape("enum", "Other")),
            false,
        ),
        (quantity("metre", 1), quantity("metre", 1), true),
        (quantity("metre", 1), quantity("second", 1), false),
        (quantity("metre", 1), quantity("metre", 2), false),
        (bounded("metre", 1), bounded("metre", 1), true),
        (bounded("metre", 1), bounded("second", 1), false),
        (bounded("metre", 1), bounded("metre", 2), false),
        (carried("metre"), carried("metre"), true),
        (carried("metre"), carried("second"), false),
    ];
    for (left, right, expected) in cases {
        assert_eq!(left.same_with_funding(&right, &mut accept), Ok(expected));
        assert_eq!(left == right, expected);
        if expected {
            use std::hash::{Hash, Hasher};
            let mut a = std::collections::hash_map::DefaultHasher::new();
            let mut b = std::collections::hash_map::DefaultHasher::new();
            left.hash(&mut a);
            right.hash(&mut b);
            assert_eq!(
                a.finish(),
                b.finish(),
                "equal independent retained identities hash equally"
            );
        }
        let mut events = Vec::new();
        assert_eq!(
            left.same_with_funding(&right, &mut |event| {
                events.push(event);
                Ok::<_, usize>(())
            }),
            Ok(expected)
        );
        assert!(!events.is_empty());
        for denied in 0..events.len() {
            let mut prefix = Vec::new();
            assert_eq!(
                left.same_with_funding(&right, &mut |event| {
                    prefix.push(event);
                    if prefix.len() == denied + 1 {
                        Err(denied)
                    } else {
                        Ok(())
                    }
                }),
                Err(ValueFundingError::Policy(denied))
            );
            assert_eq!(prefix, events[..=denied]);
        }
        // A distinct actual descriptor travels through option admission. It
        // cannot pass merely because both equality wrappers share a producer.
        let declared = ValueType::option(left);
        let value = OptionValue::from_admitted(right, None);
        assert_eq!(
            declared.admits_with_funding(&value, &mut accept),
            Ok(expected)
        );
        assert_eq!(declared.admits(&value), expected);
        assert_all_event_denials(
            |policy| declared.admits_with_funding(&value, &mut |event| policy(event)),
            expected,
        );
    }
}

#[trace("FR-418-AC-1")]
#[test]
fn shared_identity_owner_preserves_depth_component_and_term_order() {
    use filament_exact::{
        EffectiveId, NodeKey, ObjectId, ObjectReference, OriginalDeclarationKey, PathSegment,
        UnitId, UniverseId, VariantId,
    };
    let key = |name: &str| NodeKey::new("p", vec![PathSegment::Text(name.into())], 0).unwrap();
    let effective = |name: &str| EffectiveId::new(None, OriginalDeclarationKey::new("p", name));
    let shallow = effective("z");
    let deep = EffectiveId::new(Some(effective("a")), OriginalDeclarationKey::new("p", "a"));
    assert!(shallow < deep, "owner depth precedes component spelling");
    assert!(effective("a") < effective("b"));
    assert!(
        UnitId::compound(vec![(key("z"), Integer::one())])
            > UnitId::compound(vec![(key("a"), Integer::one()), (key("b"), Integer::one())]),
        "compound term content precedes list length"
    );
    assert!(
        VariantId::new(key("a"), "z").unwrap() < VariantId::new(key("b"), "a").unwrap(),
        "variant owner precedes case"
    );
    let reference = |universe: &str, of: EffectiveId, object: &str| {
        ObjectReference::new(
            UniverseId::new(key(universe)),
            of,
            ObjectId::new(object).unwrap(),
        )
    };
    for (left, right) in [
        (
            reference("a", effective("z"), "z"),
            reference("b", effective("a"), "a"),
        ),
        (reference("a", shallow, "z"), reference("a", deep, "a")),
        (
            reference("a", effective("a"), "a"),
            reference("a", effective("a"), "b"),
        ),
    ] {
        assert!(left < right);
        assert_ne!(left, right);
        assert_eq!(
            compare_keys_with_funding(
                &Value::Reference(left),
                &Value::Reference(right),
                &mut accept
            ),
            Ok(Some(Ordering::Less))
        );
    }
}
