// SPDX-License-Identifier: AGPL-3.0-or-later
//! Public collection, division, meter and vocabulary evidence for IR-673.

use std::prelude::v1::*;
use std::{collections::HashSet, num::NonZeroU64};

use filament_exact::{
    divide, form_collection, modulo, BoundViolation, Bounds, CardinalityBound, CollectionKind,
    CollectionType, DivisionMember, DivisionProfile, Integer, IntegerDomain, LimitKind, Outcome,
    Refusal, Value, ValueLimits, ValueType,
};
use ix_trace_rs::trace;

fn limits() -> ValueLimits {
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

/// Trace: TC-441, FR-097-AC-8
#[test]
fn public_cardinality_query_is_inclusive_and_agrees_with_admission() {
    let bound = CardinalityBound::new(2, 4).unwrap();
    for (count, expected) in [
        (1, Some(BoundViolation::BelowMinimum)),
        (2, None),
        (3, None),
        (4, None),
        (5, Some(BoundViolation::AboveMaximum)),
    ] {
        let actual: Option<BoundViolation> = bound.violation(count);
        assert_eq!(actual, expected);
        let ty = CollectionType::new(CollectionKind::Sequence, ValueType::Integer, Some(bound));
        let values = (0..count)
            .map(|v| Value::Integer(Integer::from(v)))
            .collect();
        let result = form_collection(
            &ty,
            values,
            &mut Bounds::new(limits(), filament_exact::Cancel::new()),
            &filament_exact::StorageBudget::new(filament_exact::StorageClass::Workspace, 1 << 30),
        );
        match expected {
            None => assert!(matches!(result, Outcome::Completed(_))),
            Some(violation) => assert!(
                matches!(result, Outcome::Stopped(filament_exact::Stop::Semantic(filament_exact::SemanticStop::Refused(Refusal::CardinalityOutOfBound { violation: actual, count: actual_count, .. }))) if actual == violation && actual_count == count)
            ),
        }
    }
    let singleton = CardinalityBound::new(2, 2).unwrap();
    assert_eq!(singleton.violation(1), Some(BoundViolation::BelowMinimum));
    assert_eq!(singleton.violation(2), None);
    assert_eq!(singleton.violation(3), Some(BoundViolation::AboveMaximum));
    let widest = CardinalityBound::new(0, u64::MAX).unwrap();
    assert_eq!(widest.violation(0), None);
    assert_eq!(widest.violation(u64::MAX), None);
    assert_eq!(
        CardinalityBound::new(0, 0).unwrap().violation(1),
        Some(BoundViolation::AboveMaximum)
    );
    assert_eq!(
        CardinalityBound::new(u64::MAX, u64::MAX)
            .unwrap()
            .violation(u64::MAX - 1),
        Some(BoundViolation::BelowMinimum)
    );
}

/// Trace: TC-905, FR-357-AC-7
#[test]
fn modulo_is_euclidean_after_every_division_profile() {
    for (a, b, expected) in [(7_i64, 3_i64, 1_i64), (7, -3, 1), (-7, 3, 2), (-7, -3, 2)] {
        let (a, b) = (Integer::from(a), Integer::from(b));
        for profile in DivisionProfile::ALL {
            let _ = divide(
                profile,
                DivisionMember::Quotient,
                &a,
                &b,
                &IntegerDomain::Mathematical,
                &mut Bounds::new(limits(), filament_exact::Cancel::new()),
                &filament_exact::StorageBudget::new(
                    filament_exact::StorageClass::Workspace,
                    1 << 30,
                ),
            )
            .completed()
            .unwrap();
            assert_eq!(
                modulo(
                    &a,
                    &b,
                    &IntegerDomain::Mathematical,
                    &mut Bounds::new(limits(), filament_exact::Cancel::new()),
                    &filament_exact::StorageBudget::new(
                        filament_exact::StorageClass::Workspace,
                        1 << 30
                    )
                )
                .completed(),
                Some(Integer::from(expected))
            );
        }
    }
}
