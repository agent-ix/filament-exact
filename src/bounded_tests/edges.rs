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
    assert_eq!(owner.live(), 0);
}

#[test]
#[trace("TC-909", "FR-418-AC-20")]
fn nested_collection_leaves_precede_schema_authority() {
    let owner = storage();
    let element_type = ValueType::option(ValueType::Integer);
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
#[trace("TC-909", "FR-418-AC-22")]
fn one_occurrence_type_graph_admits_exact_live_peak() {
    use std::sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    };
    let mut payload = ValueType::Integer;
    for _ in 0..128 {
        payload = ValueType::option(payload);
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
