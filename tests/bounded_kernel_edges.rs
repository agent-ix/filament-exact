// SPDX-License-Identifier: AGPL-3.0-or-later
//! Independently chosen bounds for actual result sizes and retained workspace.

use filament_exact::{
    compare_native_text, divide, evaluate_decimal, evaluate_native_decimal,
    evaluate_rational_arithmetic, from_admitted_map, from_admitted_small_ints, order_numbers,
    planned_equality, Bounds, Cancel, CancelCause, CollectionKind, CollectionType,
    ComparisonOperator, ConstructionCause, Decimal, DecimalOperation, DecimalType, DivisionMember,
    DivisionProfile, Integer, IntegerDomain, LimitKind, MapType, NativeDecimal,
    NativeDecimalOperation, NativeDecimalType, NativeText, Needed, OrderedOperands,
    OrderingOperator, Outcome, PhysicalStop, Rational, RationalArithmetic, RoundingMode,
    SemanticStop, Stop, StorageBudget, StorageClass, TextProfile, TextType, Value, ValueLimits,
    ValueType,
};
use ix_trace_rs::trace;

fn limits() -> ValueLimits {
    ValueLimits {
        integer_bits: 4096,
        decimal_digits: 1000,
        scale_expansion: 1000,
        text_input_bytes: 4096,
        text_scalars: 4096,
        normalized_scalars: 4096,
        unit_edges: 64,
        value_occurrences: 4096,
    }
}

fn bounded(limits: ValueLimits) -> Bounds {
    Bounds::new(limits, Cancel::new())
}

fn storage() -> StorageBudget {
    StorageBudget::new(StorageClass::Workspace, 4 * 1024 * 1024)
}

fn integer(value: i64) -> Integer {
    Integer::from(value)
}

fn value(value: i64) -> Value {
    Value::Integer(integer(value))
}

#[test]
#[trace("TC-909", "FR-418-AC-17", "FR-359-AC-3")]
fn rational_denominator_is_admitted_after_reduction() {
    let owner = storage();
    let input = Rational::new(integer(1), integer(7)).unwrap();
    let operation = RationalArithmetic::Multiply(&input, &input);
    let exact = bounded(ValueLimits {
        integer_bits: 6,
        ..limits()
    });
    let one_over = bounded(ValueLimits {
        integer_bits: 5,
        ..limits()
    });
    assert_eq!(
        evaluate_rational_arithmetic(operation, None, &exact, &owner),
        Outcome::Completed(Rational::new(integer(1), integer(49)).unwrap())
    );
    assert_eq!(
        evaluate_rational_arithmetic(operation, None, &one_over, &owner),
        Outcome::Stopped(Stop::ValueLimit {
            limit: LimitKind::IntegerBits,
            bound: 5,
            needed: Needed::Exact(6)
        })
    );
    assert_eq!(owner.live(), 0);
}

#[test]
#[trace("TC-909", "FR-418-AC-19", "FR-359-AC-3")]
fn retained_decimal_uses_actual_bits_and_digits_on_both_carriers() {
    let target = DecimalType::new(integer(-100), integer(100), 0, 2, RoundingMode::Exact).unwrap();
    let native_target = NativeDecimalType::new(-100, 100, 0, 2, RoundingMode::Exact).unwrap();
    let operand = Decimal::new(integer(-1), 0);
    let native_operation = native_target
        .admit(NativeDecimalOperation::Negate(
            NativeDecimal::from_retained(-1, 0),
        ))
        .unwrap();
    let owner = storage();
    let exact = bounded(ValueLimits {
        integer_bits: 7,
        decimal_digits: 3,
        scale_expansion: 2,
        value_occurrences: 1,
        ..limits()
    });
    let general = evaluate_decimal(DecimalOperation::Negate(&operand), &target, &exact, &owner)
        .completed()
        .unwrap();
    assert_eq!(
        general.value().representation().coefficient(),
        &integer(100)
    );
    assert_eq!(
        evaluate_native_decimal(native_operation, &exact)
            .completed()
            .unwrap()
            .to_decimal_result(),
        general
    );
    for (dimension, config) in [
        (
            LimitKind::IntegerBits,
            ValueLimits {
                integer_bits: 6,
                ..*exact.limits()
            },
        ),
        (
            LimitKind::DecimalDigits,
            ValueLimits {
                decimal_digits: 2,
                ..*exact.limits()
            },
        ),
        (
            LimitKind::ScaleExpansion,
            ValueLimits {
                scale_expansion: 1,
                ..*exact.limits()
            },
        ),
    ] {
        let bounds = bounded(config);
        let general =
            evaluate_decimal(DecimalOperation::Negate(&operand), &target, &bounds, &owner);
        let native = evaluate_native_decimal(native_operation, &bounds);
        assert!(
            matches!(general, Outcome::Stopped(Stop::ValueLimit { limit, .. }) if limit == dimension)
        );
        assert!(
            matches!(native, Outcome::Stopped(Stop::ValueLimit { limit, .. }) if limit == dimension)
        );
    }
}

#[test]
#[trace("TC-909", "FR-418-AC-20", "FR-418-AC-16")]
fn maps_admit_source_workspace_before_key_grouping_and_retain_the_lease() {
    let ty = || MapType::new(ValueType::Integer, ValueType::Integer, None).unwrap();
    let entries = || vec![(value(3), value(7)), (value(1), value(9))];
    let exact = bounded(ValueLimits {
        value_occurrences: 5,
        ..limits()
    });
    let owner = storage();
    let map = from_admitted_map(ty(), entries(), &exact, &owner).unwrap();
    let Value::Map(map_value) = &map else {
        panic!("expected map")
    };
    assert_eq!(map_value.entries().len(), 2);
    assert!(owner.live() > 0);
    drop(map);
    assert_eq!(owner.live(), 0);
    let over = bounded(ValueLimits {
        value_occurrences: 4,
        ..limits()
    });
    assert_eq!(
        from_admitted_map(ty(), entries(), &over, &storage()).unwrap_err(),
        Stop::ValueLimit {
            limit: LimitKind::ValueOccurrences,
            bound: 4,
            needed: Needed::Exact(5)
        }
    );
    let duplicate = || vec![(value(1), value(2)), (value(1), value(3))];
    let zero = StorageBudget::new(StorageClass::Builder, 0);
    assert!(matches!(
        from_admitted_map(ty(), duplicate(), &exact, &zero),
        Err(Stop::Physical(PhysicalStop::WorkspaceLimit { .. }))
    ));
    assert_eq!(zero.live(), 0);
    assert!(
        matches!(from_admitted_map(ty(), duplicate(), &exact, &storage()),
                    Err(Stop::Semantic(SemanticStop::Construction(refusal))) if refusal.cause == ConstructionCause::DuplicateMember)
    );
}

#[test]
#[trace("TC-909", "FR-418-AC-20", "FR-421-AC-2")]
fn small_integer_sets_share_the_bounded_grouping_route() {
    let ty = || CollectionType::new(CollectionKind::Set, ValueType::Integer, None);
    let raw = vec![1; 1000];
    let exact = bounded(ValueLimits {
        value_occurrences: 2,
        ..limits()
    });
    let owner = storage();
    let result = from_admitted_small_ints(ty(), &raw, &exact, &owner)
        .unwrap()
        .completed()
        .unwrap();
    assert!(matches!(&result, Value::Collection(collection) if collection.elements().len() == 1));
    assert!(owner.live() > 0);
    drop(result);
    assert_eq!(owner.live(), 0);
    let over = bounded(ValueLimits {
        value_occurrences: 1,
        ..limits()
    });
    assert!(matches!(
        from_admitted_small_ints(ty(), &raw, &over, &owner).unwrap(),
        Outcome::Stopped(Stop::ValueLimit {
            limit: LimitKind::ValueOccurrences,
            ..
        })
    ));
    assert_eq!(owner.live(), 0);
}

#[test]
#[trace("TC-909", "FR-418-AC-21", "FR-359-AC-2")]
fn native_text_uses_each_operands_bytes_and_scalars() {
    let ty = TextType::new(0, 64, TextProfile::UnicodeScalars).unwrap();
    let left = NativeText::from_admitted(ty, "éé".as_bytes(), "éé".as_bytes()).unwrap();
    let right = NativeText::from_admitted(ty, "éa".as_bytes(), "éa".as_bytes()).unwrap();
    let exact = bounded(ValueLimits {
        text_input_bytes: 4,
        text_scalars: 2,
        value_occurrences: 1,
        ..limits()
    });
    assert_eq!(
        compare_native_text(ComparisonOperator::Greater, &left, &right, &exact).unwrap(),
        Outcome::Completed(true)
    );
    let over = bounded(ValueLimits {
        text_input_bytes: 3,
        ..*exact.limits()
    });
    assert_eq!(
        compare_native_text(ComparisonOperator::Greater, &left, &right, &over).unwrap(),
        Outcome::Stopped(Stop::ValueLimit {
            limit: LimitKind::TextInputBytes,
            bound: 3,
            needed: Needed::Exact(4)
        })
    );
    let over = bounded(ValueLimits {
        text_scalars: 1,
        ..*exact.limits()
    });
    assert_eq!(
        compare_native_text(ComparisonOperator::Greater, &left, &right, &over).unwrap(),
        Outcome::Stopped(Stop::ValueLimit {
            limit: LimitKind::TextScalars,
            bound: 1,
            needed: Needed::Exact(2)
        })
    );
}

#[test]
#[trace("TC-909", "FR-418-AC-17", "FR-421-AC-2", "FR-359-AC-4")]
fn division_and_ordering_admit_scratch_before_computation() {
    let owner = storage();
    let generous = bounded(limits());
    let large = integer(2).pow(&integer(400), &generous, &owner).unwrap();
    let denominator = integer(2).pow(&integer(200), &generous, &owner).unwrap();
    let tiny = StorageBudget::new(StorageClass::Workspace, 0);
    assert!(matches!(
        divide(
            DivisionProfile::Truncating,
            DivisionMember::Quotient,
            &large,
            &denominator,
            &IntegerDomain::Mathematical,
            &generous,
            &tiny
        ),
        Outcome::Stopped(Stop::Physical(PhysicalStop::WorkspaceLimit { .. }))
    ));
    let left = Rational::new(large.clone(), integer(3)).unwrap();
    let right = Rational::new(denominator, integer(5)).unwrap();
    assert!(matches!(
        order_numbers(
            OrderingOperator::Greater,
            OrderedOperands::Rationals(&left, &right),
            &generous,
            &tiny
        ),
        Outcome::Stopped(Stop::Physical(PhysicalStop::WorkspaceLimit { .. }))
    ));
    assert_eq!(tiny.live(), 0);
    let handle = Cancel::new();
    handle.cancel(CancelCause::Deadline);
    let cancelled = Bounds::new(limits(), handle);
    assert_eq!(
        divide(
            DivisionProfile::Truncating,
            DivisionMember::Quotient,
            &large,
            &integer(0),
            &IntegerDomain::Mathematical,
            &cancelled,
            &tiny
        ),
        Outcome::Stopped(Stop::Cancelled {
            cause: CancelCause::Deadline
        })
    );
}

#[test]
#[trace("TC-909", "FR-418-AC-22", "FR-359-AC-2")]
fn equality_preflights_scalar_payload_and_nested_occurrences() {
    let owner = storage();
    let ty = CollectionType::new(CollectionKind::Sequence, ValueType::Integer, None);
    let construction = bounded(limits());
    let sequence = filament_exact::form(&ty, vec![value(7), value(1)], &construction, &owner)
        .completed()
        .unwrap();
    let exact = bounded(ValueLimits {
        integer_bits: 3,
        value_occurrences: 3,
        ..limits()
    });
    let preflight = storage();
    assert_eq!(
        planned_equality(&sequence, &sequence, &exact, &preflight),
        Outcome::Completed(true)
    );
    let over = bounded(ValueLimits {
        value_occurrences: 2,
        ..*exact.limits()
    });
    assert!(matches!(
        planned_equality(&sequence, &sequence, &over, &preflight),
        Outcome::Stopped(Stop::ValueLimit {
            limit: LimitKind::ValueOccurrences,
            ..
        })
    ));
    let over = bounded(ValueLimits {
        integer_bits: 2,
        ..*exact.limits()
    });
    assert!(matches!(
        planned_equality(&sequence, &sequence, &over, &preflight),
        Outcome::Stopped(Stop::ValueLimit {
            limit: LimitKind::IntegerBits,
            ..
        })
    ));
    assert_eq!(preflight.live(), 0);
}
