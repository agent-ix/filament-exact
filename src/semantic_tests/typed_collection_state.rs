// SPDX-License-Identifier: AGPL-3.0-or-later
//! Public checked collection state boundary (TC-941).

use filament_exact::{
    build_typed_prestate, from_admitted, from_admitted_slots_fixture, inspect_typed_poststate,
    BoundViolation, Bounds, CardinalityBound, CollectionKind, CollectionType, Component,
    ConstructionCause, ConstructionRefusal, FieldValue, Integer, NodeKey, Outcome, PathSegment,
    Refusal, Value, ValueLimits, ValueType,
};
use ix_trace_rs::trace;
use std::num::NonZeroU64;
use std::prelude::v1::*;

fn meter() -> Bounds {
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
        filament_exact::Cancel::new(),
    )
}

fn values(numbers: &[i64]) -> Vec<Value> {
    numbers
        .iter()
        .map(|number| Value::Integer(Integer::from(*number)))
        .collect()
}

fn ints(values: &[Value]) -> Vec<Integer> {
    values
        .iter()
        .map(|value| match value {
            Value::Integer(integer) => integer.clone(),
            other => panic!("expected integer, got {other:?}"),
        })
        .collect()
}

fn admitted(_: &ValueType, _: &Value) -> Result<(), ConstructionCause> {
    Ok(())
}

fn ty(kind: CollectionKind, bound: Option<CardinalityBound>) -> CollectionType {
    CollectionType::new(kind, ValueType::Integer, bound)
}

#[trace("TC-941", "FR-392-AC-1", "FR-392-AC-4", "FR-392-AC-6", "FR-392-AC-7")]
#[test]
fn public_builder_and_inspector_preserve_the_single_typed_representation() {
    let bound = CardinalityBound::new(1, 3).unwrap();
    for (kind, expected) in [
        (CollectionKind::Sequence, vec![2_i64, 2, 1]),
        (CollectionKind::OrderedSet, vec![2_i64, 1]),
    ] {
        let declared = ty(kind, Some(bound));
        let value = match build_typed_prestate(
            &declared,
            values(&[2, 2, 1]),
            &mut meter(),
            &filament_exact::StorageBudget::new(filament_exact::StorageClass::Workspace, 1 << 30),
            Some(&mut admitted),
        ) {
            Outcome::Completed(value) => value,
            other => panic!("prestate refused: {other:?}"),
        };
        let Value::Collection(stored) = &value else {
            panic!("expected Value::Collection")
        };
        let view = match inspect_typed_poststate(
            &declared,
            &value,
            &mut meter(),
            &filament_exact::StorageBudget::new(filament_exact::StorageClass::Workspace, 1 << 30),
            Some(&mut admitted),
        ) {
            Outcome::Completed(view) => view,
            other => panic!("poststate refused: {other:?}"),
        };
        assert!(core::ptr::eq(view, stored.as_ref()));
        assert_eq!(view.collection_type(), &declared);
        assert_eq!(view.collection_type().bound(), Some(bound));
        assert_eq!(
            ints(view.elements()),
            expected.into_iter().map(Integer::from).collect::<Vec<_>>()
        );
    }
}

#[trace("TC-941", "FR-392-AC-2")]
#[test]
fn inclusive_counts_use_occurrences_or_retained_members() {
    let bound = CardinalityBound::new(2, 4).unwrap();
    for kind in [CollectionKind::Sequence, CollectionKind::OrderedSet] {
        let declared = ty(kind, Some(bound));
        for count in 1..=5 {
            let input = (0..count).map(i64::from).collect::<Vec<_>>();
            let outcome = build_typed_prestate(
                &declared,
                values(&input),
                &mut meter(),
                &filament_exact::StorageBudget::new(
                    filament_exact::StorageClass::Workspace,
                    1 << 30,
                ),
                Some(&mut admitted),
            );
            match (count, outcome) {
                (
                    1,
                    Outcome::Stopped(filament_exact::Stop::Semantic(
                        filament_exact::SemanticStop::Refused(Refusal::CardinalityOutOfBound {
                            violation: BoundViolation::BelowMinimum,
                            count: 1,
                            ..
                        }),
                    )),
                ) => {}
                (
                    5,
                    Outcome::Stopped(filament_exact::Stop::Semantic(
                        filament_exact::SemanticStop::Refused(Refusal::CardinalityOutOfBound {
                            violation: BoundViolation::AboveMaximum,
                            count: 5,
                            ..
                        }),
                    )),
                ) => {}
                (2..=4, Outcome::Completed(_)) => {}
                (_, other) => panic!("wrong bound outcome for {count}: {other:?}"),
            }
        }
    }
    let zero = ty(CollectionKind::Sequence, Some(CardinalityBound::at_most(0)));
    assert!(matches!(
        build_typed_prestate(
            &zero,
            vec![],
            &mut meter(),
            &filament_exact::StorageBudget::new(filament_exact::StorageClass::Workspace, 1 << 30),
            Some(&mut admitted)
        ),
        Outcome::Completed(_)
    ));
    assert!(matches!(
        build_typed_prestate(
            &zero,
            values(&[1]),
            &mut meter(),
            &filament_exact::StorageBudget::new(filament_exact::StorageClass::Workspace, 1 << 30),
            Some(&mut admitted)
        ),
        Outcome::Stopped(filament_exact::Stop::Semantic(
            filament_exact::SemanticStop::Refused(Refusal::CardinalityOutOfBound {
                violation: BoundViolation::AboveMaximum,
                ..
            })
        ))
    ));
    let absent = ty(CollectionKind::Sequence, None);
    let max = ty(
        CollectionKind::Sequence,
        Some(CardinalityBound::at_most(u64::MAX)),
    );
    assert_ne!(absent, max);
    for declared in [&absent, &max] {
        assert!(matches!(
            build_typed_prestate(
                declared,
                values(&[1]),
                &mut meter(),
                &filament_exact::StorageBudget::new(
                    filament_exact::StorageClass::Workspace,
                    1 << 30
                ),
                Some(&mut admitted)
            ),
            Outcome::Completed(_)
        ));
    }
    let set = ty(CollectionKind::OrderedSet, Some(bound));
    assert!(matches!(
        build_typed_prestate(
            &set,
            values(&[1, 1, 2, 2, 2]),
            &mut meter(),
            &filament_exact::StorageBudget::new(filament_exact::StorageClass::Workspace, 1 << 30),
            Some(&mut admitted)
        ),
        Outcome::Completed(_)
    ));
}
