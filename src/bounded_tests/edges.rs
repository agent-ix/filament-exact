// SPDX-License-Identifier: AGPL-3.0-or-later
//! Independently chosen bounds for actual result sizes and retained workspace.

use crate as filament_exact;
use alloc::{string::ToString, vec, vec::Vec};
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
#[trace("TC-909", "FR-418-AC-19", "FR-359-AC-3", "FR-361-AC-6")]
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
        evaluate_native_decimal(
            native_operation,
            &exact,
            &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30)
        )
        .completed()
        .unwrap()
        .to_decimal_result(&exact, &owner)
        .unwrap(),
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
        let native = evaluate_native_decimal(
            native_operation,
            &bounds,
            &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
        );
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
        from_admitted_small_ints(ty(), &raw, &over, &owner),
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

#[test]
#[trace("TC-909", "FR-418-AC-19")]
fn loss_denominator_and_conversion_scale_boundaries() {
    let owner = storage();
    let loss = crate::DecimalLoss::from_factored(
        (Integer::one(), Integer::one()),
        (3, 1),
        crate::DecimalRepresentation::new(Integer::zero(), 0),
        RoundingMode::TowardZero,
    );
    let exact = bounded(ValueLimits {
        scale_expansion: 3,
        ..limits()
    });
    let over = bounded(ValueLimits {
        scale_expansion: 2,
        ..limits()
    });
    assert_eq!(loss.exact_denominator(&exact, &owner), Ok(integer(40)));
    assert_eq!(
        loss.exact_denominator(&over, &owner),
        Err(Stop::ValueLimit {
            limit: LimitKind::ScaleExpansion,
            bound: 2,
            needed: Needed::Exact(3),
        })
    );
    let decimal = crate::DecimalRepresentation::new(integer(13), 3);
    assert!(decimal.to_rational(&exact, &owner).is_ok());
    assert!(matches!(
        decimal.to_rational(&over, &owner),
        Err(Stop::ValueLimit {
            limit: LimitKind::ScaleExpansion,
            ..
        })
    ));
    let thirds = crate::DecimalLoss::from_factored(
        (Integer::one(), integer(3)),
        (0, 0),
        crate::DecimalRepresentation::new(Integer::zero(), 0),
        RoundingMode::TowardZero,
    );
    let two_bits = bounded(ValueLimits {
        integer_bits: 2,
        ..limits()
    });
    let one_bit = bounded(ValueLimits {
        integer_bits: 1,
        ..limits()
    });
    assert_eq!(thirds.exact_denominator(&two_bits, &owner), Ok(integer(3)));
    assert!(matches!(
        thirds.exact_denominator(&one_bit, &owner),
        Err(Stop::ValueLimit {
            limit: LimitKind::IntegerBits,
            bound: 1,
            ..
        })
    ));
    assert_eq!(
        Integer::power_of_ten(0, &one_bit, &owner),
        Ok(Integer::one())
    );
    assert_eq!(owner.live(), 0);
}

#[test]
#[trace("TC-909", "FR-418-AC-20")]
fn nested_collection_leaves_precede_schema_authority() {
    let owner = storage();
    let element_type = ValueType::option_fixture(ValueType::Integer);
    let ty = CollectionType::new(CollectionKind::Sequence, element_type, None);
    let configured = bounded(ValueLimits {
        integer_bits: 3,
        ..limits()
    });
    let source = vec![crate::OptionValue::present(ValueType::Integer, value(8)).unwrap()];
    let mut called = 0;
    let result = crate::build_typed_prestate(
        &ty,
        source,
        &configured,
        &owner,
        Some(&mut |_, _| {
            called += 1;
            Ok(())
        }),
    );
    assert!(matches!(
        result,
        Outcome::Stopped(Stop::ValueLimit {
            limit: LimitKind::IntegerBits,
            bound: 3,
            needed: Needed::Exact(4)
        })
    ));
    assert_eq!(called, 0);
    assert_eq!(owner.live(), 0);
}

#[test]
#[trace("TC-909", "FR-418-AC-22")]
fn pending_growth_admits_the_old_and_new_blocks_before_allocation() {
    use crate::value_funding::{Funding, Worklist};
    use core::convert::Infallible;
    let width = core::mem::size_of::<u64>() as u64;
    for bound in [12 * width - 1, 12 * width] {
        let owner = StorageBudget::new(StorageClass::Pending, bound);
        let mut context = Funding::<Infallible>::new();
        context.storage(&owner);
        let mut pending = Worklist::new();
        for value in 0_u64..4 {
            context.push_pending(&mut pending, value).unwrap();
        }
        assert_eq!(owner.live(), 4 * width);
        let result = context.push_pending(&mut pending, 4);
        if bound == 12 * width {
            assert!(result.is_ok());
            assert_eq!(owner.live(), 8 * width);
        } else {
            assert!(
                matches!(result, Err(crate::OperationError::Storage(PhysicalStop::WorkspaceLimit {
                class: StorageClass::Pending, requested: Needed::Exact(needed), ..
            })) if needed == 12 * width)
            );
            assert_eq!(owner.live(), 4 * width);
            assert_eq!(pending.len(), 4);
        }
        drop(pending);
        assert_eq!(owner.live(), 0);
    }
}

#[test]
#[trace("TC-909", "FR-418-AC-22", "FR-418-AC-5")]
fn one_occurrence_type_graph_admits_exact_live_peak() {
    use std::sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    };
    let mut payload = ValueType::Integer;
    for _ in 0..128 {
        payload = ValueType::option_fixture(payload);
    }
    let value = crate::OptionValue::none(payload);
    let configured = ValueLimits {
        value_occurrences: 1,
        ..limits()
    };
    let owner = storage();
    let peak = Arc::new(AtomicU64::new(0));
    let observed = peak.clone();
    let observed_owner = owner.clone();
    let cancel = Cancel::observing(move || {
        observed.fetch_max(observed_owner.live(), Ordering::Relaxed);
    });
    let bounds = Bounds::new(configured, cancel);
    assert_eq!(
        planned_equality(&value, &value, &bounds, &owner),
        Outcome::Completed(true)
    );
    let peak = peak.load(Ordering::Relaxed);
    assert!(peak > 128 * core::mem::size_of::<ValueType>() as u64);
    let exact = StorageBudget::new(StorageClass::Workspace, peak);
    assert_eq!(
        planned_equality(&value, &value, &bounded(configured), &exact),
        Outcome::Completed(true)
    );
    let over = StorageBudget::new(StorageClass::Workspace, peak - 1);
    assert!(matches!(
        planned_equality(&value, &value, &bounded(configured), &over),
        Outcome::Stopped(Stop::Physical(PhysicalStop::WorkspaceLimit { .. }))
    ));
    assert_eq!(exact.live(), 0);
    assert_eq!(over.live(), 0);
}

#[test]
#[trace("FR-418-AC-15", "FR-359-AC-2")]
fn deferred_composite_storage_and_operand_admission() {
    use alloc::boxed::Box;
    use core::cell::Cell;
    let calls = Cell::new(0);
    let expression = || {
        let closure: crate::Deferred<'_> = Box::new(|_| {
            calls.set(calls.get() + 1);
            Outcome::Completed(value(8))
        });
        closure
    };
    let shape = [ValueType::Integer];
    let declaration = crate::NodeKey::fixture(73);
    let configured = bounded(ValueLimits {
        integer_bits: 3,
        ..limits()
    });
    let zero = StorageBudget::new(StorageClass::Workspace, 0);
    assert!(matches!(
        crate::evaluate_tuple(
            &shape,
            declaration.clone(),
            vec![expression()],
            &configured,
            &zero
        ),
        Outcome::Stopped(Stop::Physical(PhysicalStop::WorkspaceLimit { .. }))
    ));
    assert_eq!(calls.get(), 0);
    let owner = storage();
    assert!(matches!(
        crate::evaluate_tuple(
            &shape,
            declaration.clone(),
            vec![expression()],
            &configured,
            &owner
        ),
        Outcome::Stopped(Stop::ValueLimit {
            limit: LimitKind::IntegerBits,
            bound: 3,
            needed: Needed::Exact(4)
        })
    ));
    assert_eq!(calls.get(), 1);
    assert_eq!(owner.live(), 0);
    let exact = bounded(ValueLimits {
        integer_bits: 4,
        value_occurrences: 2,
        ..limits()
    });
    let tuple = crate::evaluate_tuple(&shape, declaration, vec![expression()], &exact, &owner)
        .completed()
        .unwrap();
    assert!(owner.live() >= core::mem::size_of::<crate::FieldValue>() as u64);
    drop(tuple);
    assert_eq!(owner.live(), 0);
}

#[test]
#[trace(
    "TC-910",
    "FR-362-AC-9",
    "FR-362-AC-11",
    "FR-362-AC-14",
    "FR-362-AC-15",
    "FR-362-AC-16",
    "FR-362-AC-18",
    "FR-362-AC-19",
    "FR-362-AC-20",
    "FR-361-AC-1",
    "FR-361-AC-3",
    "FR-361-AC-7",
    "FR-371-AC-3"
)]
fn remaining_scalar_criteria_use_actual_bounds_and_independent_expected_values() {
    use crate::{
        evaluate_boolean, evaluate_integer_arithmetic, BooleanConnective, IntegerArithmetic,
        Undefined,
    };
    let owner = storage();
    let ample = bounded(limits());
    for a in [false, true] {
        assert_eq!(
            evaluate_boolean(BooleanConnective::Not(a), &ample),
            Outcome::Completed(!a)
        );
        for b in [false, true] {
            for (op, expected) in [
                (BooleanConnective::And(a, b), a && b),
                (BooleanConnective::Or(a, b), a || b),
                (BooleanConnective::Implies(a, b), !a || b),
            ] {
                assert_eq!(evaluate_boolean(op, &ample), Outcome::Completed(expected));
            }
        }
    }
    let (zero, one, two, three, seven, eight) = (
        integer(0),
        integer(1),
        integer(2),
        integer(3),
        integer(7),
        integer(8),
    );
    for (op, expected, bits) in [
        (IntegerArithmetic::Add(&eight, &three), 11, 4),
        (IntegerArithmetic::Add(&three, &eight), 11, 4),
        (IntegerArithmetic::Subtract(&eight, &seven), 1, 4),
        (IntegerArithmetic::Multiply(&eight, &three), 24, 5),
    ] {
        let exact = bounded(ValueLimits {
            integer_bits: bits,
            ..limits()
        });
        let over = bounded(ValueLimits {
            integer_bits: bits - 1,
            ..limits()
        });
        assert_eq!(
            evaluate_integer_arithmetic(op, None, &exact, &owner),
            Outcome::Completed(integer(expected))
        );
        assert!(matches!(
            evaluate_integer_arithmetic(op, None, &over, &owner),
            Outcome::Stopped(Stop::ValueLimit {
                limit: LimitKind::IntegerBits,
                ..
            })
        ));
    }
    for (op, expected) in [
        (IntegerArithmetic::Subtract(&two, &one), 1),
        (IntegerArithmetic::Subtract(&one, &one), 0),
        (IntegerArithmetic::Add(&zero, &one), 1),
        (IntegerArithmetic::Add(&one, &two), 3),
    ] {
        assert_eq!(
            evaluate_integer_arithmetic(op, None, &ample, &owner),
            Outcome::Completed(integer(expected))
        );
    }
    for (a, expected) in [(&two, true), (&one, true), (&zero, false)] {
        assert_eq!(
            order_numbers(
                OrderingOperator::Greater,
                OrderedOperands::Integers(a, &zero),
                &ample,
                &owner
            ),
            Outcome::Completed(expected)
        );
    }
    for k in [63_u64, 64, 65, 127, 128, 200, 511] {
        let reference = num_bigint::BigInt::from(1) << usize::try_from(k).unwrap();
        let a: Integer = reference.to_string().parse().unwrap();
        let b: Integer = (&reference - num_bigint::BigInt::from(1))
            .to_string()
            .parse()
            .unwrap();
        let exact = bounded(ValueLimits {
            integer_bits: k + 1,
            ..limits()
        });
        assert_eq!(
            evaluate_integer_arithmetic(IntegerArithmetic::Subtract(&a, &b), None, &exact, &owner),
            Outcome::Completed(one.clone())
        );
    }
    let rat = |n, d| Rational::new(integer(n), integer(d)).unwrap();
    let (half, thirds, five7, four7, three2, three4, five8, negative5_8, three1, two1) = (
        rat(1, 2),
        rat(2, 3),
        rat(5, 7),
        rat(4, 7),
        rat(3, 2),
        rat(3, 4),
        rat(5, 8),
        rat(-5, 8),
        rat(3, 1),
        rat(2, 1),
    );
    for (operation, expected) in [
        (RationalArithmetic::Add(&half, &thirds), rat(7, 6)),
        (RationalArithmetic::Subtract(&five7, &four7), rat(1, 7)),
        (RationalArithmetic::Multiply(&thirds, &three2), rat(1, 1)),
        (RationalArithmetic::Divide(&three4, &five7), rat(21, 20)),
        (RationalArithmetic::Negate(&negative5_8), five8),
        (RationalArithmetic::Subtract(&half, &half), rat(0, 1)),
        (RationalArithmetic::Divide(&three1, &two1), rat(3, 2)),
    ] {
        assert_eq!(
            evaluate_rational_arithmetic(operation, None, &ample, &owner),
            Outcome::Completed(expected)
        );
    }
    assert_eq!(
        divide(
            DivisionProfile::Floor,
            DivisionMember::Quotient,
            &integer(-7),
            &two,
            &IntegerDomain::Mathematical,
            &ample,
            &owner
        ),
        Outcome::Completed(integer(-4))
    );
    assert_eq!(
        divide(
            DivisionProfile::Floor,
            DivisionMember::Remainder,
            &one,
            &zero,
            &IntegerDomain::Mathematical,
            &ample,
            &owner
        ),
        Outcome::Stopped(Stop::Semantic(SemanticStop::Undefined(
            Undefined::DivisionByZero
        )))
    );
    let bit_limit = bounded(ValueLimits {
        integer_bits: 3,
        ..limits()
    });
    let no_storage = StorageBudget::new(StorageClass::Workspace, 0);
    assert!(matches!(
        evaluate_integer_arithmetic(
            IntegerArithmetic::Multiply(&seven, &seven),
            None,
            &bit_limit,
            &no_storage
        ),
        Outcome::Stopped(Stop::ValueLimit {
            limit: LimitKind::IntegerBits,
            ..
        })
    ));
    assert!(matches!(
        divide(
            DivisionProfile::Floor,
            DivisionMember::Quotient,
            &eight,
            &two,
            &IntegerDomain::Mathematical,
            &bit_limit,
            &no_storage
        ),
        Outcome::Stopped(Stop::ValueLimit {
            limit: LimitKind::IntegerBits,
            ..
        })
    ));
    let interval = crate::IntegerInterval::new(zero.clone(), one.clone()).unwrap();
    assert!(matches!(
        evaluate_integer_arithmetic(
            IntegerArithmetic::Add(&one, &one),
            Some(&interval),
            &ample,
            &owner
        ),
        Outcome::Stopped(Stop::Semantic(SemanticStop::Refused(_)))
    ));
    let cancelled = Cancel::new();
    cancelled.cancel(CancelCause::Requested);
    assert_eq!(
        evaluate_integer_arithmetic(
            IntegerArithmetic::Add(&one, &one),
            None,
            &Bounds::new(limits(), cancelled),
            &owner
        ),
        Outcome::Stopped(Stop::Cancelled {
            cause: CancelCause::Requested
        })
    );
    let reference = num_bigint::BigInt::from(3u64) << 200usize;
    let source: Integer = reference.to_string().parse().unwrap();
    let expected: Integer = (&reference + &reference).to_string().parse().unwrap();
    assert_eq!(
        evaluate_integer_arithmetic(
            IntegerArithmetic::Add(&source, &source),
            None,
            &ample,
            &owner
        ),
        Outcome::Completed(expected)
    );
    let large = integer(2).pow(&integer(500), &ample, &owner).unwrap();
    assert!(matches!(
        evaluate_integer_arithmetic(
            IntegerArithmetic::Multiply(&large, &large),
            None,
            &ample,
            &no_storage
        ),
        Outcome::Stopped(Stop::Physical(PhysicalStop::WorkspaceLimit { .. }))
    ));
    drop(large);
    assert_eq!(owner.live(), 0);
}

#[test]
#[trace("TC-911", "FR-363-AC-6", "FR-363-AC-7", "FR-418-AC-8")]
fn retained_decimal_construction_and_authored_alignment() {
    let owner = storage();
    let exact = bounded(ValueLimits {
        integer_bits: 7,
        decimal_digits: 3,
        scale_expansion: 1,
        ..limits()
    });
    let a = Decimal::from_coefficient(integer(110), 2, &exact, &owner).unwrap();
    let b = Decimal::from_coefficient(integer(11), 1, &exact, &owner).unwrap();
    assert_eq!(a.representation().coefficient(), &integer(110));
    assert_eq!(a.representation().scale(), 2);
    assert_eq!(a.normalized().coefficient(), &integer(11));
    assert_eq!(a.normalized().scale(), 1);
    assert_eq!(a.compare(&b), core::cmp::Ordering::Equal);
    assert!(a.numerically_equal(&b));
    assert_eq!(
        order_numbers(
            OrderingOperator::Less,
            OrderedOperands::Decimals(&a, &b),
            &exact,
            &owner
        ),
        Outcome::Completed(false)
    );
    assert_eq!(
        order_numbers(
            OrderingOperator::Less,
            OrderedOperands::Decimals(&b, &b),
            &exact,
            &owner
        ),
        Outcome::Completed(false)
    );
    assert_eq!(a.representation().coefficient(), &integer(110));
    let over = bounded(ValueLimits {
        decimal_digits: 2,
        ..*exact.limits()
    });
    assert!(matches!(
        Decimal::from_coefficient(integer(110), 2, &over, &owner),
        Err(Stop::ValueLimit {
            limit: LimitKind::DecimalDigits,
            ..
        })
    ));
    let ample = bounded(limits());
    for (coefficient, scale, expected, expected_scale) in [
        (integer(0), 5, integer(0), 0),
        (integer(-120), 2, integer(-12), 1),
        (
            "123456789012345678901234567890".parse().unwrap(),
            1,
            "12345678901234567890123456789".parse().unwrap(),
            0,
        ),
    ] {
        let value = Decimal::from_coefficient(coefficient.clone(), scale, &ample, &owner).unwrap();
        assert_eq!(value.representation().coefficient(), &coefficient);
        assert_eq!(value.representation().scale(), scale);
        assert_eq!(value.normalized().coefficient(), &expected);
        assert_eq!(value.normalized().scale(), expected_scale);
    }
}

#[test]
#[trace("TC-909", "FR-361-AC-9")]
fn decimal_product_retained_lift_checks_actual_result() {
    let owner = storage();
    let target =
        DecimalType::new(integer(-1000), integer(1000), 3, 3, RoundingMode::Exact).unwrap();
    let one = Decimal::new(integer(1), 0);
    let zero = Decimal::new(integer(0), 0);
    let exact = bounded(ValueLimits {
        integer_bits: 10,
        decimal_digits: 4,
        scale_expansion: 3,
        ..limits()
    });
    let over = bounded(ValueLimits {
        integer_bits: 9,
        ..*exact.limits()
    });
    let result = evaluate_decimal(
        DecimalOperation::Multiply(&one, &one),
        &target,
        &exact,
        &owner,
    )
    .completed()
    .unwrap();
    assert_eq!(
        result.value().representation().coefficient(),
        &integer(1000)
    );
    assert!(matches!(
        evaluate_decimal(
            DecimalOperation::Multiply(&one, &one),
            &target,
            &over,
            &owner
        ),
        Outcome::Stopped(Stop::ValueLimit {
            limit: LimitKind::IntegerBits,
            ..
        })
    ));
    let result = evaluate_decimal(
        DecimalOperation::Multiply(&zero, &one),
        &target,
        &over,
        &owner,
    )
    .completed()
    .unwrap();
    assert_eq!(result.value().representation().coefficient(), &integer(0));
}

#[test]
#[trace("FR-418-AC-9", "FR-359-AC-2")]
fn native_equality_applies_the_same_operand_bit_admission() {
    let exact = bounded(ValueLimits {
        integer_bits: 4,
        ..limits()
    });
    let over = bounded(ValueLimits {
        integer_bits: 3,
        ..limits()
    });
    let owner = storage();
    let a = crate::NativeInteger::new(8);
    let b = crate::NativeInteger::new(3);
    for (bounds, expected) in [
        (&exact, Outcome::Completed(false)),
        (
            &over,
            Outcome::Stopped(Stop::ValueLimit {
                limit: LimitKind::IntegerBits,
                bound: 3,
                needed: Needed::Exact(4),
            }),
        ),
    ] {
        assert_eq!(
            crate::evaluate_native_integer_equality(a, b, bounds),
            expected
        );
        assert_eq!(
            planned_equality(&value(8), &value(3), bounds, &owner),
            expected
        );
    }
}

#[test]
#[trace("FR-418-AC-4", "FR-418-AC-15", "FR-418-AC-16", "FR-390-AC-10")]
fn boxed_refusal_decimal_text_and_compound_copy_own_storage() {
    use crate::{evaluate_integer_arithmetic, IntegerArithmetic};
    let bounds = bounded(limits());
    let one = integer(1);
    let target = crate::IntegerInterval::new(integer(0), one.clone()).unwrap();
    let size = crate::StorageBox::<crate::IntegerInterval>::allocation_bytes().unwrap() as u64;
    let short = StorageBudget::new(StorageClass::Workspace, size - 1);
    assert!(matches!(
        evaluate_integer_arithmetic(
            IntegerArithmetic::Add(&one, &one),
            Some(&target),
            &bounds,
            &short
        ),
        Outcome::Stopped(Stop::Physical(PhysicalStop::WorkspaceLimit { .. }))
    ));
    assert_eq!(short.live(), 0);
    let exact = StorageBudget::new(StorageClass::Workspace, size);
    let refusal = evaluate_integer_arithmetic(
        IntegerArithmetic::Add(&one, &one),
        Some(&target),
        &bounds,
        &exact,
    );
    assert!(matches!(
        &refusal,
        Outcome::Stopped(Stop::Semantic(SemanticStop::Refused(
            crate::Refusal::IntegerOutOfDomain { .. }
        )))
    ));
    assert_eq!(exact.live(), size);
    drop(refusal);
    assert_eq!(exact.live(), 0);

    let owner = storage();
    let text = integer(42).to_decimal_text(&bounds, &owner).unwrap();
    assert_eq!(text.as_str(), "42");
    assert_eq!(owner.live(), 2);
    drop(text);
    assert_eq!(owner.live(), 0);

    let unit = crate::UnitId::from_compound_terms(
        vec![(crate::NodeKey::fixture(5), integer(2))],
        &bounds,
        &owner,
    )
    .unwrap();
    assert!(owner.live() > 0);
    let peak = crate::StorageBox::<Vec<(crate::NodeKey, Integer)>>::allocation_bytes().unwrap()
        as u64
        + core::mem::size_of::<(crate::NodeKey, Integer)>() as u64;
    let copy_owner = StorageBudget::new(StorageClass::Workspace, peak);
    let mut context = crate::value_funding::Funding::<core::convert::Infallible>::new();
    context.storage(&copy_owner);
    context.observe(bounds.cancel().clone());
    let copy = context.copy_unit(&unit).unwrap();
    assert_eq!(copy, unit);
    assert_eq!(copy_owner.live(), peak);
    drop(copy);
    assert_eq!(copy_owner.live(), 0);
    let denied = StorageBudget::new(StorageClass::Workspace, peak - 1);
    context.storage(&denied);
    assert!(matches!(
        context.copy_unit(&unit),
        Err(crate::OperationError::Storage(
            PhysicalStop::WorkspaceLimit { .. }
        ))
    ));
    assert_eq!(denied.live(), 0);
    drop(unit);
    assert_eq!(owner.live(), 0);
}

#[test]
#[trace(
    "FR-378-AC-2",
    "FR-378-AC-3",
    "FR-378-AC-4",
    "FR-378-AC-5",
    "FR-378-AC-8"
)]
fn caller_admitted_descendant_construction_keeps_distinct_semantics() {
    let owner = storage();
    let bounds = bounded(limits());
    let parent = crate::NodeKey::fixture(71);
    let child = crate::NodeKey::fixture(72);
    let declaration = crate::NodeKey::fixture(73);
    let composite = |key| {
        crate::CompositeValue::construct_admitted(
            key,
            vec![crate::FieldValue::Present(value(1))],
            &bounds,
            &owner,
        )
        .completed()
        .unwrap()
    };
    let p = composite(parent.clone());
    let c = composite(child.clone());
    let ty = ValueType::Composite(parent.clone());
    assert!(!ty.admits(&c, &bounds, &owner).unwrap());
    assert!(ty.admits(&p, &bounds, &owner).unwrap());
    assert!(matches!(
        crate::OptionValue::construct(ty.clone(), Some(c.clone()), &bounds, &owner),
        Outcome::Stopped(Stop::Semantic(SemanticStop::Construction(_)))
    ));
    let option =
        crate::OptionValue::construct_admitted(ty.clone(), Some(c.clone()), &bounds, &owner)
            .completed()
            .unwrap();
    let Value::Option(option) = option else {
        panic!("option")
    };
    assert!(
        matches!(option.payload(),Some(Value::Composite(value)) if value.declaration()==&child)
    );
    let record = crate::CompositeValue::construct_admitted(
        declaration.clone(),
        vec![crate::FieldValue::Present(c.clone())],
        &bounds,
        &owner,
    )
    .completed()
    .unwrap();
    let Value::Composite(record) = record else {
        panic!("record")
    };
    assert!(
        matches!(&record.slots()[0],crate::FieldValue::Present(Value::Composite(value)) if value.declaration()==&child)
    );
    let member =
        crate::UnionMember::construct(declaration, "case".into(), &bounds, &owner).unwrap();
    let union = crate::UnionValue::construct_admitted(member, vec![c.clone()], &bounds, &owner)
        .completed()
        .unwrap();
    let Value::Union(union) = union else {
        panic!("union")
    };
    assert!(matches!(&union.payload()[0],Value::Composite(value) if value.declaration()==&child));
    let set = crate::form(
        &CollectionType::new(CollectionKind::Set, ty, None),
        vec![c, p],
        &bounds,
        &owner,
    )
    .completed()
    .unwrap();
    let Value::Collection(set) = set else {
        panic!("set")
    };
    assert_eq!(set.elements().len(), 2);
    let declarations: Vec<_> = set
        .elements()
        .iter()
        .map(|value| match value {
            Value::Composite(value) => value.declaration(),
            _ => panic!("composite"),
        })
        .collect();
    let mut expected = vec![&parent, &child];
    expected.sort();
    assert_eq!(declarations, expected);
    let stored = Value::Collection(set);
    let parent_type = ValueType::collection(
        CollectionType::new(
            CollectionKind::Set,
            ValueType::Composite(parent.clone()),
            None,
        ),
        &bounds,
        &owner,
    )
    .unwrap();
    let child_type = ValueType::collection(
        CollectionType::new(
            CollectionKind::Set,
            ValueType::Composite(child.clone()),
            None,
        ),
        &bounds,
        &owner,
    )
    .unwrap();
    assert!(parent_type.admits(&stored, &bounds, &owner).unwrap());
    assert!(!child_type.admits(&stored, &bounds, &owner).unwrap());
    let copied = stored.checked_copy(&bounds, &owner).unwrap();
    assert_eq!(
        planned_equality(&stored, &copied, &bounds, &owner),
        Outcome::Completed(true)
    );
    drop((
        option,
        record,
        union,
        stored,
        copied,
        parent_type,
        child_type,
    ));
    assert_eq!(owner.live(), 0);
}

#[test]
#[trace("FR-418-AC-21", "FR-359-AC-2", "FR-404-AC-3")]
fn native_text_constructor_matches_general_value_limits() {
    let owner = storage();
    let ty = TextType::new(0, 10, TextProfile::Nfd).unwrap();
    let exact = bounded(ValueLimits {
        text_input_bytes: 2,
        text_scalars: 1,
        normalized_scalars: 2,
        ..limits()
    });
    let native =
        NativeText::construct(ty, "é".as_bytes(), "e\u{301}".as_bytes(), &exact, &owner).unwrap();
    let general = crate::text_from_str("é", &ty, &exact, &owner)
        .completed()
        .unwrap();
    assert_eq!(native.retained(), general.retained().as_bytes());
    drop(general);
    for values in [
        ValueLimits {
            text_input_bytes: 1,
            ..*exact.limits()
        },
        ValueLimits {
            normalized_scalars: 1,
            ..*exact.limits()
        },
    ] {
        let configured = bounded(values);
        let native = NativeText::construct(
            ty,
            "é".as_bytes(),
            "e\u{301}".as_bytes(),
            &configured,
            &owner,
        );
        let general = crate::text_from_str("é", &ty, &configured, &owner).into_stop();
        let Err(native) = native else {
            panic!("native refusal")
        };
        let Err(general) = general else {
            panic!("general refusal")
        };
        assert_eq!(native, general);
    }
    assert_eq!(owner.live(), 0);
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-15", "FR-418-AC-16", "FR-421-AC-1")]
fn wide_deep_single_occurrence_identity_admission() {
    use std::sync::{
        atomic::{AtomicU64, AtomicUsize, Ordering},
        Arc, OnceLock,
    };
    let values = ValueLimits {
        value_occurrences: 1,
        ..limits()
    };
    let bounds = bounded(values);
    let identities = storage();
    let make = || {
        let mut node = crate::NodeKey::construct(
            "package".into(),
            vec![crate::PathSegment::Text("root".repeat(64)); 32],
            0,
            &bounds,
            &identities,
        )
        .unwrap();
        for level in 0..32 {
            node = crate::NodeKey::construct(
                "package".into(),
                vec![crate::PathSegment::Node(node)],
                level,
                &bounds,
                &identities,
            )
            .unwrap();
        }
        crate::CompositeValue::construct_admitted(node, vec![], &bounds, &identities)
            .completed()
            .unwrap()
    };
    let left = make();
    let right = make();
    let owner = storage();
    let peak = Arc::new(AtomicU64::new(0));
    let observed = peak.clone();
    let measured_owner = owner.clone();
    let measured = Bounds::new(
        values,
        Cancel::observing(move || {
            observed.fetch_max(measured_owner.live(), Ordering::Relaxed);
        }),
    );
    assert_eq!(
        planned_equality(&left, &right, &measured, &owner),
        Outcome::Completed(true)
    );
    let maximum = peak.load(Ordering::Relaxed);
    assert!(maximum > 0);
    assert_eq!(owner.live(), 0);
    let exact = StorageBudget::new(StorageClass::Workspace, maximum);
    assert_eq!(
        planned_equality(&left, &right, &bounds, &exact),
        Outcome::Completed(true)
    );
    let short = StorageBudget::new(StorageClass::Workspace, maximum - 1);
    assert!(matches!(
        planned_equality(&left, &right, &bounds, &short),
        Outcome::Stopped(Stop::Physical(PhysicalStop::WorkspaceLimit { .. }))
    ));
    assert_eq!(short.live(), 0);
    let slot = Arc::new(OnceLock::<Cancel>::new());
    let observed = slot.clone();
    let polls = AtomicUsize::new(0);
    let cancel = Cancel::observing(move || {
        if polls.fetch_add(1, Ordering::Relaxed) == 100 {
            observed.get().unwrap().cancel(CancelCause::Requested);
        }
    });
    slot.set(cancel.clone()).unwrap();
    assert_eq!(
        planned_equality(&left, &right, &Bounds::new(values, cancel), &owner),
        Outcome::Stopped(Stop::Cancelled {
            cause: CancelCause::Requested
        })
    );
    assert_eq!(owner.live(), 0);
    drop((left, right));
    assert_eq!(identities.live(), 0);
}

#[test]
#[trace("FR-389-AC-15", "FR-418-AC-15", "FR-421-AC-1")]
fn bounded_node_constructor_owns_inputs_checks_shape_and_polls_copy() {
    use std::sync::{
        atomic::{AtomicU64, AtomicUsize, Ordering},
        Arc, OnceLock,
    };
    let limits = limits();
    let ordinary = bounded(limits);
    let owner = storage();
    let make = |bounds: &Bounds, owner: &StorageBudget| {
        crate::NodeKey::construct(
            "package".into(),
            vec![crate::PathSegment::Text("a".repeat(512)); 8],
            1,
            bounds,
            owner,
        )
    };
    let peak = Arc::new(AtomicU64::new(0));
    let observed = peak.clone();
    let measured_owner = owner.clone();
    let measured = Bounds::new(
        limits,
        Cancel::observing(move || {
            observed.fetch_max(measured_owner.live(), Ordering::Relaxed);
        }),
    );
    let node = make(&measured, &owner).unwrap();
    let maximum = peak.load(Ordering::Relaxed).max(owner.live());
    assert!(owner.live() > 0);
    let exact = StorageBudget::new(StorageClass::Workspace, maximum);
    assert_eq!(make(&ordinary, &exact).unwrap(), node);
    assert_eq!(exact.live(), 0);
    let short = StorageBudget::new(StorageClass::Workspace, maximum - 1);
    assert!(matches!(
        make(&ordinary, &short),
        Err(Stop::Physical(PhysicalStop::WorkspaceLimit { .. }))
    ));
    assert_eq!(short.live(), 0);
    for (package, path, ordinal, invalid) in [
        (
            "",
            vec![crate::PathSegment::Text("a".into())],
            0,
            crate::InvalidNodeKey::EmptyPackage,
        ),
        ("p", vec![], 0, crate::InvalidNodeKey::EmptyPath),
        (
            "p",
            vec![crate::PathSegment::Text("a".into())],
            crate::MAX_NODE_ORDINAL + 1,
            crate::InvalidNodeKey::OrdinalOutOfRange,
        ),
    ] {
        assert_eq!(
            crate::NodeKey::construct(package.into(), path, ordinal, &ordinary, &owner)
                .unwrap_err(),
            Stop::Semantic(SemanticStop::NodeKey(invalid))
        );
    }
    let slot = Arc::new(OnceLock::<Cancel>::new());
    let observed = slot.clone();
    let polls = AtomicUsize::new(0);
    let cancel = Cancel::observing(move || {
        if polls.fetch_add(1, Ordering::Relaxed) == 100 {
            observed.get().unwrap().cancel(CancelCause::Requested);
        }
    });
    slot.set(cancel.clone()).unwrap();
    let cancelled = storage();
    assert_eq!(
        make(&Bounds::new(limits, cancel), &cancelled).unwrap_err(),
        Stop::Cancelled {
            cause: CancelCause::Requested
        }
    );
    assert_eq!(cancelled.live(), 0);
    drop(node);
    assert_eq!(owner.live(), 0);
}

#[test]
#[trace("FR-378-AC-4", "FR-418-AC-2", "FR-410-AC-7")]
fn evaluator_occurrence_key_and_slots_public_routes() {
    use core::cmp::Ordering;
    let bounds = bounded(limits());
    let owner = storage();
    let declaration = crate::NodeKey::fixture(75);
    let left = crate::from_admitted_slots(
        declaration.clone(),
        vec![crate::FieldValue::Present(value(1))].into_boxed_slice(),
        &bounds,
        &owner,
    )
    .completed()
    .unwrap();
    let right = crate::from_admitted_slots(
        declaration,
        vec![crate::FieldValue::Present(value(2))].into_boxed_slice(),
        &bounds,
        &owner,
    )
    .completed()
    .unwrap();
    assert_eq!(left.occ(&bounds, &owner).unwrap(), integer(2));
    assert_eq!(
        crate::compare_keys(&left, &right, &bounds, &owner).unwrap(),
        Some(Ordering::Less)
    );
    let tight = bounded(ValueLimits {
        value_occurrences: 1,
        ..limits()
    });
    assert!(matches!(
        left.occ(&tight, &owner),
        Err(Stop::ValueLimit {
            limit: LimitKind::ValueOccurrences,
            ..
        })
    ));
    assert!(matches!(
        crate::compare_keys(&left, &right, &tight, &owner),
        Err(Stop::ValueLimit {
            limit: LimitKind::ValueOccurrences,
            ..
        })
    ));
    assert!(matches!(
        crate::from_admitted_slots(
            crate::NodeKey::fixture(75),
            vec![crate::FieldValue::Present(value(1))].into_boxed_slice(),
            &tight,
            &owner
        ),
        Outcome::Stopped(Stop::ValueLimit {
            limit: LimitKind::ValueOccurrences,
            ..
        })
    ));
    drop((left, right));
    assert_eq!(owner.live(), 0);
}

#[test]
#[trace(
    "FR-418-AC-1",
    "FR-418-AC-2",
    "FR-418-AC-15",
    "FR-418-AC-16",
    "FR-390-AC-10"
)]
fn bounded_host_copy_and_type_owner_routes() {
    let bounds = bounded(limits());
    let source = storage();
    let integer = Integer::parse_canonical(&"9".repeat(120), &bounds, &source).unwrap();
    let owner = storage();
    let copied = integer.checked_copy(&bounds, &owner).unwrap();
    assert_eq!(integer, copied);
    let bytes = owner.live();
    assert!(bytes > 0);
    drop(copied);
    assert_eq!(owner.live(), 0);
    let exact = StorageBudget::new(StorageClass::Workspace, bytes);
    let short = StorageBudget::new(StorageClass::Workspace, bytes - 1);
    assert_eq!(integer.checked_copy(&bounds, &exact).unwrap(), integer);
    assert!(matches!(
        integer.checked_copy(&bounds, &short),
        Err(Stop::Physical(PhysicalStop::WorkspaceLimit { .. }))
    ));
    assert_eq!(short.live(), 0);
    let ratio = Rational::from_parts(&integer, &Integer::one(), &bounds, &source).unwrap();
    let copied = ratio.checked_copy(&bounds, &owner).unwrap();
    assert_eq!(copied, ratio);
    assert!(owner.live() > 0);
    drop(copied);
    assert_eq!(owner.live(), 0);
    let ty = ValueType::option(ValueType::Integer, &bounds, &owner).unwrap();
    let bytes = owner.live();
    assert!(bytes > 0);
    let shared = ty.checked_copy(&bounds, &owner).unwrap();
    assert_eq!(owner.live(), bytes);
    drop(ty);
    assert_eq!(owner.live(), bytes);
    drop(shared);
    assert_eq!(owner.live(), 0);
    let short = StorageBudget::new(StorageClass::Workspace, bytes - 1);
    assert!(matches!(
        ValueType::option(ValueType::Integer, &bounds, &short),
        Err(Stop::Physical(PhysicalStop::WorkspaceLimit { .. }))
    ));
    assert_eq!(short.live(), 0);
    let payload = crate::TextPayload::construct("é", Some("\\u00e9"), &bounds, &owner).unwrap();
    let text = crate::admit_text(
        &payload,
        &TextType::new(0, 8, TextProfile::Nfd).unwrap(),
        &bounds,
        &owner,
    )
    .completed()
    .unwrap();
    let copied = text.checked_copy(&bounds, &owner).unwrap();
    assert_eq!(copied.retained(), text.retained());
    drop((payload, text, copied));
    assert_eq!(owner.live(), 0);
}

#[test]
#[trace("FR-420-AC-5", "FR-418-AC-15", "FR-421-AC-1")]
fn bounded_canonical_identity_render_matches_host_fixture() {
    use std::sync::{
        atomic::{AtomicU64, AtomicUsize, Ordering},
        Arc, OnceLock,
    };
    let owner = storage();
    let bounds = bounded(limits());
    let node = crate::NodeKey::new(
        "pkg",
        vec![
            crate::PathSegment::Text("\\'\t\"é\n\u{301}".into()),
            crate::PathSegment::Node(crate::NodeKey::fixture(3)),
        ],
        7,
    )
    .unwrap();
    let peak = Arc::new(AtomicU64::new(0));
    let observed = peak.clone();
    let measured_owner = owner.clone();
    let measured = Bounds::new(
        limits(),
        Cancel::observing(move || {
            observed.fetch_max(measured_owner.live(), Ordering::Relaxed);
        }),
    );
    let rendered = node.to_identity_text(&measured, &owner).unwrap();
    assert_eq!(rendered.as_str(), node.to_string());
    let maximum = peak.load(Ordering::Relaxed).max(owner.live());
    assert!(maximum > 0);
    drop(rendered);
    assert_eq!(owner.live(), 0);
    let exact = StorageBudget::new(StorageClass::Workspace, maximum);
    assert_eq!(
        node.to_identity_text(&bounds, &exact).unwrap().as_str(),
        node.to_string()
    );
    let short = StorageBudget::new(StorageClass::Workspace, maximum - 1);
    assert!(matches!(
        node.to_identity_text(&bounds, &short),
        Err(Stop::Physical(PhysicalStop::WorkspaceLimit { .. }))
    ));
    assert_eq!(short.live(), 0);
    let debug = node.to_debug_text(&bounds, &owner).unwrap();
    assert_eq!(debug.as_str(), alloc::format!("{node:?}"));
    drop(debug);
    let id = crate::EffectiveId::new(None, crate::OriginalDeclarationKey::new("pkg", "node"));
    let debug = id.to_debug_text(&bounds, &owner).unwrap();
    assert_eq!(debug.as_str(), alloc::format!("{id:?}"));
    drop(debug);
    let slot = Arc::new(OnceLock::<Cancel>::new());
    let observed = slot.clone();
    let count = AtomicUsize::new(0);
    let cancel = Cancel::observing(move || {
        if count.fetch_add(1, Ordering::Relaxed) == 20 {
            observed.get().unwrap().cancel(CancelCause::Requested);
        }
    });
    slot.set(cancel.clone()).unwrap();
    assert_eq!(
        node.to_identity_text(&Bounds::new(limits(), cancel), &owner)
            .unwrap_err(),
        Stop::Cancelled {
            cause: CancelCause::Requested
        }
    );
    assert_eq!(owner.live(), 0);
}

#[test]
#[trace("FR-390-AC-2", "FR-390-AC-3", "FR-390-AC-5", "TC-945")]
fn bounded_decimal_output_owns_exact_spelling_and_separate_byte_limit() {
    let owner = storage();
    let literal = "-1234567890123456789012345678901234567890123456789";
    let number = Integer::parse_canonical(literal, &bounded(limits()), &owner).unwrap();
    let output_owner = storage();
    let exact = bounded(ValueLimits {
        text_input_bytes: literal.len() as u64,
        ..limits()
    });
    let rendered = number.to_decimal_text(&exact, &output_owner).unwrap();
    assert_eq!(rendered.as_str(), literal);
    assert!(output_owner.live() >= literal.len() as u64);
    drop(rendered);
    assert_eq!(output_owner.live(), 0);
    let tight = bounded(ValueLimits {
        text_input_bytes: literal.len() as u64 - 1,
        ..limits()
    });
    assert_eq!(
        number.to_decimal_text(&tight, &output_owner).unwrap_err(),
        Stop::ValueLimit {
            limit: LimitKind::TextInputBytes,
            bound: literal.len() as u64 - 1,
            needed: Needed::Exact(literal.len() as u64)
        }
    );
    assert_eq!(output_owner.live(), 0);
    drop(number);
    assert_eq!(owner.live(), 0);
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-21", "FR-421-AC-1")]
fn quantity_arithmetic_bounds_and_polls_unit_identity_before_computing() {
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, OnceLock,
    };
    let owner = storage();
    let bounds = bounded(limits());
    let make_unit = |offset: u8| {
        crate::UnitId::from_compound_terms(
            (0..40)
                .map(|index| (crate::NodeKey::fixture(index + offset), Integer::one()))
                .collect(),
            &bounds,
            &owner,
        )
        .unwrap()
    };
    let left = crate::Quantity::new(Rational::from_integer(integer(2)), make_unit(0));
    let right = crate::Quantity::new(Rational::from_integer(integer(3)), make_unit(0));
    let distinct = crate::Quantity::new(Rational::from_integer(integer(3)), make_unit(1));
    assert_eq!(
        crate::evaluate_quantity_arithmetic(
            crate::QuantityArithmetic::Add(&left, &distinct),
            &bounds,
            &owner
        )
        .unwrap_err()
        .cause,
        crate::IllTypedCause::DistinctUnits
    );
    let completed = crate::evaluate_quantity_arithmetic(
        crate::QuantityArithmetic::Add(&left, &right),
        &bounds,
        &owner,
    )
    .unwrap()
    .completed()
    .unwrap();
    assert_eq!(completed.magnitude(), &Rational::from_integer(integer(5)));
    drop(completed);
    let workspace = storage();
    let cancelled = Cancel::new();
    cancelled.cancel(CancelCause::Deadline);
    let pre = Bounds::new(limits(), cancelled);
    assert!(matches!(
        crate::evaluate_quantity_arithmetic(
            crate::QuantityArithmetic::Add(&left, &right),
            &pre,
            &workspace
        )
        .unwrap(),
        Outcome::Stopped(Stop::Cancelled {
            cause: CancelCause::Deadline
        })
    ));
    assert!(matches!(
        crate::compare_quantity(ComparisonOperator::Equal, &left, &right, &pre, &workspace)
            .unwrap(),
        Outcome::Stopped(Stop::Cancelled {
            cause: CancelCause::Deadline
        })
    ));
    let target = crate::QuantityResultInterval::new(
        left.unit().clone(),
        Rational::from_integer(integer(0)),
        Rational::from_integer(integer(10)),
    );
    let candidate = crate::Quantity::new(Rational::from_integer(integer(2)), left.unit().clone());
    assert!(matches!(
        crate::admit_quantity_result(candidate, &target, &pre, &workspace).unwrap(),
        Outcome::Stopped(Stop::Cancelled {
            cause: CancelCause::Deadline
        })
    ));
    assert_eq!(workspace.live(), 0);
    let tight = bounded(ValueLimits {
        unit_edges: 39,
        ..limits()
    });
    assert!(matches!(
        crate::evaluate_quantity_arithmetic(
            crate::QuantityArithmetic::Add(&left, &right),
            &tight,
            &workspace
        )
        .unwrap(),
        Outcome::Stopped(Stop::ValueLimit {
            limit: LimitKind::UnitEdges,
            ..
        })
    ));
    let slot = Arc::new(OnceLock::<Cancel>::new());
    let observed = slot.clone();
    let count = AtomicUsize::new(0);
    let cancel = Cancel::observing(move || {
        if count.fetch_add(1, Ordering::Relaxed) == 100 {
            observed.get().unwrap().cancel(CancelCause::Requested);
        }
    });
    slot.set(cancel.clone()).unwrap();
    assert!(matches!(
        crate::evaluate_quantity_arithmetic(
            crate::QuantityArithmetic::Add(&left, &right),
            &Bounds::new(limits(), cancel),
            &workspace
        )
        .unwrap(),
        Outcome::Stopped(Stop::Cancelled {
            cause: CancelCause::Requested
        })
    ));
    assert_eq!(workspace.live(), 0);
    drop((left, right, distinct, target));
    assert_eq!(owner.live(), 0);
}

#[test]
#[trace("FR-418-AC-2", "FR-421-AC-1", "FR-421-AC-2")]
fn pre_cancelled_public_ieee_and_text_routes_return_stop() {
    let owner = storage();
    let setup = bounded(limits());
    let ty = TextType::new(0, 16, TextProfile::UnicodeScalars).unwrap();
    let text = crate::text_from_str("text", &ty, &setup, &owner)
        .completed()
        .unwrap();
    let cancel = Cancel::new();
    cancel.cancel(CancelCause::Deadline);
    let bounds = Bounds::new(limits(), cancel);
    let value = crate::IeeeValue::binary64(1.0f64.to_bits());
    let operation = crate::IeeeOperation::Negate(value);
    assert!(matches!(
        crate::evaluate_ieee(operation, RoundingMode::Exact, &bounds, &owner).unwrap(),
        Outcome::Stopped(Stop::Cancelled {
            cause: CancelCause::Deadline
        })
    ));
    assert!(matches!(
        crate::compare_ieee(
            crate::IeeeComparison::NumericEqual,
            value,
            value,
            &bounds,
            &owner
        )
        .unwrap(),
        Outcome::Stopped(Stop::Cancelled {
            cause: CancelCause::Deadline
        })
    ));
    assert!(matches!(
        crate::compare_text(ComparisonOperator::Equal, &text, &text, &bounds, &owner).unwrap(),
        Outcome::Stopped(Stop::Cancelled {
            cause: CancelCause::Deadline
        })
    ));
    drop(text);
    assert_eq!(owner.live(), 0);
}

#[test]
#[trace("FR-418-AC-4", "FR-418-AC-15", "FR-418-AC-16", "FR-418-AC-9")]
fn native_refusal_targets_own_live_metadata_and_readout_is_bounded() {
    use crate::{
        CarriedQuantityType, NativeInteger, NativeIntegerInterval, NativeQuantity, NativeRational,
        QuantityBindings, QuantityCarrier,
    };
    let bounds = bounded(limits());
    let interval = NativeIntegerInterval::new(0, 1).unwrap();
    let bytes = crate::StorageBox::<crate::IntegerInterval>::allocation_bytes().unwrap() as u64;
    let exact = StorageBudget::new(StorageClass::Workspace, bytes);
    let short = StorageBudget::new(StorageClass::Workspace, bytes - 1);
    let divide = |owner: &StorageBudget| {
        crate::evaluate_native_integer_division(
            DivisionProfile::Truncating,
            DivisionMember::Quotient,
            NativeInteger::new(4),
            NativeInteger::new(2),
            Some(interval),
            &bounds,
            owner,
        )
    };
    let refusal = divide(&exact);
    assert!(matches!(
        &refusal,
        Outcome::Stopped(Stop::Semantic(SemanticStop::Refused(
            crate::Refusal::DivisionOutOfDomain { .. }
        )))
    ));
    assert_eq!(exact.live(), bytes);
    drop(refusal);
    assert_eq!(exact.live(), 0);
    assert!(matches!(
        divide(&short),
        Outcome::Stopped(Stop::Physical(PhysicalStop::WorkspaceLimit { .. }))
    ));
    assert_eq!(short.live(), 0);
    let ty = NativeDecimalType::new(0, 1, 0, 0, RoundingMode::Exact).unwrap();
    let operation = ty
        .admit(NativeDecimalOperation::Add(
            NativeDecimal::from_retained(1, 0),
            NativeDecimal::from_retained(1, 0),
        ))
        .unwrap();
    let bytes = crate::StorageBox::<DecimalType>::allocation_bytes().unwrap() as u64;
    let exact = StorageBudget::new(StorageClass::Workspace, bytes);
    let short = StorageBudget::new(StorageClass::Workspace, bytes - 1);
    let refusal = crate::evaluate_native_decimal(operation, &bounds, &exact);
    assert!(matches!(
        &refusal,
        Outcome::Stopped(Stop::Semantic(SemanticStop::Refused(
            crate::Refusal::DecimalOutOfDomain { .. }
        )))
    ));
    assert_eq!(exact.live(), bytes);
    drop(refusal);
    assert_eq!(exact.live(), 0);
    assert!(matches!(
        crate::evaluate_native_decimal(operation, &bounds, &short),
        Outcome::Stopped(Stop::Physical(PhysicalStop::WorkspaceLimit { .. }))
    ));
    assert_eq!(short.live(), 0);

    let owner = storage();
    let native = NativeRational::from_i64_parts(3, 2).unwrap();
    assert_eq!(
        native.to_rational(&bounds, &owner).unwrap(),
        Rational::new(integer(3), integer(2)).unwrap()
    );
    let tight = bounded(ValueLimits {
        integer_bits: 1,
        ..limits()
    });
    assert!(matches!(
        native.to_rational(&tight, &owner),
        Err(Stop::ValueLimit {
            limit: LimitKind::IntegerBits,
            ..
        })
    ));
    let carrier = CarriedQuantityType::new(
        crate::UnitId::Declared(crate::NodeKey::fixture(1)),
        QuantityCarrier::Integer {
            domain: crate::IntegerInterval::construct(integer(0), integer(10), &bounds, &owner)
                .unwrap(),
            rounding: RoundingMode::Exact,
        },
    );
    let quantity = NativeQuantity::from_bindings(&carrier, QuantityBindings::Int(3)).unwrap();
    assert_eq!(
        quantity
            .to_quantity(&carrier, &bounds, &owner)
            .unwrap()
            .magnitude(),
        &Rational::from_integer(integer(3))
    );
    assert!(matches!(
        quantity.to_quantity(&carrier, &tight, &owner),
        Err(Stop::ValueLimit {
            limit: LimitKind::IntegerBits,
            ..
        })
    ));
    assert_eq!(owner.live(), 0);
}

#[test]
#[trace("FR-418-AC-1", "FR-418-AC-2", "FR-372-AC-1")]
fn bounded_decimal_membership_enum_admission_and_timestamp_scan() {
    let owner = storage();
    let bounds = bounded(limits());
    let target = DecimalType::from_bounds(
        integer(0),
        integer(100),
        0,
        2,
        RoundingMode::Exact,
        &bounds,
        &owner,
    )
    .unwrap()
    .unwrap();
    let admitted = Decimal::from_coefficient(integer(100), 2, &bounds, &owner).unwrap();
    assert!(target.try_contains(&admitted, &bounds, &owner).unwrap());
    let variant =
        crate::VariantId::construct(crate::NodeKey::fixture(3), "red".into(), &bounds, &owner)
            .unwrap();
    let shape = crate::EnumShape::construct(true, vec![variant.clone()], &bounds, &owner).unwrap();
    let member = crate::EnumMember::construct(variant, 0, &bounds, &owner).unwrap();
    assert_eq!(
        crate::NativeEnum::from_member(1, &shape, &member, &bounds, &owner)
            .unwrap()
            .index(),
        0
    );
    let cancel = Cancel::new();
    cancel.cancel(CancelCause::Deadline);
    let stopped = Bounds::new(limits(), cancel);
    assert_eq!(
        target.try_contains(&admitted, &stopped, &owner),
        Err(Stop::Cancelled {
            cause: CancelCause::Deadline
        })
    );
    assert_eq!(
        crate::NativeEnum::from_member(1, &shape, &member, &stopped, &owner),
        Err(Stop::Cancelled {
            cause: CancelCause::Deadline
        })
    );
    assert_eq!(
        crate::Timestamp::from_canonical_text(
            "-170141183460469231731687303715884105728",
            &bounds,
            &owner
        )
        .unwrap()
        .nanoseconds(),
        i128::MIN
    );
    assert!(matches!(
        crate::Timestamp::from_canonical_text(&"9".repeat(128), &bounds, &owner),
        Err(Stop::Semantic(SemanticStop::Construction(
            crate::ConstructionRefusal {
                cause: ConstructionCause::TimestampOutOfDomain,
                ..
            }
        )))
    ));
    assert!(matches!(
        crate::Timestamp::from_canonical_text(&("9".repeat(128) + "x"), &bounds, &owner),
        Err(Stop::Semantic(SemanticStop::Construction(
            crate::ConstructionRefusal {
                cause: ConstructionCause::TimestampNoncanonical,
                ..
            }
        )))
    ));
    assert_eq!(
        crate::Timestamp::from_canonical_text("12", &stopped, &owner),
        Err(Stop::Cancelled {
            cause: CancelCause::Deadline
        })
    );
    drop((target, admitted, shape, member));
    assert_eq!(owner.live(), 0);
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4", "FR-372-AC-1")]
fn shifted_decimal_membership_scratch_exact_and_one_byte_over() {
    let bounds = bounded(limits());
    let input = storage();
    let endpoint = Integer::parse_canonical("100000000000000000000", &bounds, &input).unwrap();
    let bytes = endpoint.magnitude_bits().div_ceil(32) * 4;
    let exact = StorageBudget::new(StorageClass::Workspace, bytes);
    let short = StorageBudget::new(StorageClass::Workspace, bytes - 1);
    assert_eq!(
        crate::compare_shifted(&Integer::one(), 20, &endpoint, &bounds, &exact).unwrap(),
        core::cmp::Ordering::Equal
    );
    assert_eq!(exact.live(), 0);
    assert!(matches!(
        crate::compare_shifted(&Integer::one(), 20, &endpoint, &bounds, &short),
        Err(Stop::Physical(PhysicalStop::WorkspaceLimit { .. }))
    ));
    assert_eq!(short.live(), 0);
}
