// SPDX-License-Identifier: AGPL-3.0-or-later
//! Retained decimal comparison and rounding evidence for IR-673.

use std::cmp::Ordering;
use std::prelude::v1::*;

use filament_exact::{
    evaluate_decimal, order_numbers, planned_equality, Bounds, Cancel, CancelCause, Decimal,
    DecimalOperation, DecimalType, InexactTarget, Integer, LimitKind, Needed, OrderedOperands,
    OrderingOperator, Outcome, Refusal, RoundingMode, Stop, StorageBudget, StorageClass, Value,
    ValueLimits,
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

fn decimal(c: i64, s: u32) -> Decimal {
    Decimal::new(Integer::from(c), s)
}

fn target(mode: RoundingMode) -> DecimalType {
    DecimalType::new(Integer::from(-10_i64), Integer::from(10_i64), 0, 0, mode).unwrap()
}

/// Trace: TC-911, FR-363-AC-6
#[test]
fn normalized_equal_decimals_keep_distinct_retained_representations() {
    let (left, right) = (decimal(110, 2), decimal(11, 1));
    assert_eq!(left.compare(&right), Ordering::Equal);
    assert!(left.numerically_equal(&right));
    assert_eq!(
        (left.normalized().coefficient(), left.normalized().scale()),
        (&Integer::from(11_i64), 1)
    );
    assert_eq!(
        (right.normalized().coefficient(), right.normalized().scale()),
        (&Integer::from(11_i64), 1)
    );
    assert_eq!(
        (
            left.representation().coefficient(),
            left.representation().scale()
        ),
        (&Integer::from(110_i64), 2)
    );
    assert_eq!(
        (
            right.representation().coefficient(),
            right.representation().scale()
        ),
        (&Integer::from(11_i64), 1)
    );
}

#[trace("FR-418-AC-1", "FR-418-AC-9")]
#[test]
fn planned_decimal_equality_preserves_retained_and_normalized_answers() {
    let bounds = Bounds::new(limits(), Cancel::new());
    let workspace = StorageBudget::new(StorageClass::Workspace, 1 << 30);
    let compare = |(left, ls), (right, rs)| {
        planned_equality(
            &Value::Decimal(Decimal::new(left, ls)),
            &Value::Decimal(Decimal::new(right, rs)),
            &bounds,
            &workspace,
        )
        .completed()
    };
    for (left, right, scale) in [
        (i128::MIN, i128::MIN, 0),
        (i128::MAX, i128::MAX, 2),
        (i128::MIN, i128::MAX, 2),
        (0, 0, u32::MAX),
        (-120, -120, 3),
        (120, -120, 3),
    ] {
        assert_eq!(
            compare((left.into(), scale), (right.into(), scale)),
            Some(left == right)
        );
    }
    for (left, right, equal) in [(0_i64, 0_i64, true), (1, 10, true), (0, 10, false)] {
        assert_eq!(compare((left.into(), 0), (right.into(), 1)), Some(equal));
    }
    let wide = || "1701411834604692317316873037158841057280".parse().unwrap();
    let reduced = || "170141183460469231731687303715884105728".parse().unwrap();
    assert_eq!(compare((wide(), 1), (wide(), 1)), Some(true));
    assert_eq!(compare((wide(), 1), (reduced(), 0)), Some(true));
    assert_eq!(compare((wide(), 2), (reduced(), 0)), Some(false));
    assert_eq!(workspace.live(), 0);
}

#[trace("FR-418-AC-2", "FR-418-AC-22")]
#[test]
fn planned_decimal_equality_checks_occurrences_without_traversal_storage() {
    let value = Value::Decimal(decimal(120, 2));
    let workspace = StorageBudget::new(StorageClass::Workspace, 0);
    let cancel = Cancel::observing(|| panic!("inline decimal equality polled"));
    cancel.cancel(CancelCause::Requested);
    let short = Bounds::new(
        ValueLimits {
            value_occurrences: 0,
            ..limits()
        },
        cancel.clone(),
    );
    assert!(matches!(
        planned_equality(&value, &value, &short, &workspace),
        Outcome::Stopped(Stop::ValueLimit {
            limit: LimitKind::ValueOccurrences,
            bound: 0,
            needed: Needed::Exact(1),
        })
    ));
    let cancelled = Bounds::new(limits(), cancel);
    assert_eq!(
        planned_equality(&value, &value, &cancelled, &workspace),
        Outcome::Completed(true),
    );
    assert_eq!(workspace.live(), 0);
}

#[trace("TC-909", "FR-418-AC-9", "FR-421-AC-1")]
#[test]
fn planned_decimal_equality_checks_both_bit_widths_before_digit_conversion() {
    let workspace = StorageBudget::new(StorageClass::Workspace, 0);
    let left = Value::Decimal(Decimal::new(Integer::one().shifted_left(8192), 0));
    let right = Value::Decimal(Decimal::new(Integer::one().shifted_left(16384), 0));
    let cancel =
        Cancel::observing(|| panic!("an over-bound pair reached decimal digit conversion"));
    cancel.cancel(CancelCause::Requested);
    let tight = Bounds::new(
        ValueLimits {
            integer_bits: 8193,
            ..limits()
        },
        cancel,
    );
    for (left, right) in [(&left, &right), (&right, &left)] {
        assert_eq!(
            planned_equality(left, right, &tight, &workspace),
            Outcome::Stopped(Stop::ValueLimit {
                limit: LimitKind::IntegerBits,
                bound: 8193,
                needed: Needed::Exact(16385),
            })
        );
    }
}

#[trace("FR-421-AC-1")]
#[test]
fn planned_decimal_equality_observes_cancellation_during_wide_conversion() {
    let workspace = StorageBudget::new(StorageClass::Workspace, 0);
    let wide = Value::Decimal(Decimal::new(Integer::one().shifted_left(8192), 0));
    let cancel = Cancel::new();
    cancel.cancel(CancelCause::Requested);
    let bounds = Bounds::new(limits(), cancel);
    assert_eq!(
        planned_equality(&wide, &wide, &bounds, &workspace),
        Outcome::Stopped(Stop::Cancelled {
            cause: CancelCause::Requested,
        })
    );
}

/// Trace: TC-913, FR-365-AC-1
#[test]
fn decimal_half_ties_follow_all_six_rounding_modes() {
    for (mode, positive, negative) in [
        (RoundingMode::Exact, None, None),
        (RoundingMode::TowardZero, Some(0), Some(0)),
        (RoundingMode::TowardPositive, Some(1), Some(0)),
        (RoundingMode::TowardNegative, Some(0), Some(-1)),
        (RoundingMode::NearestEven, Some(0), Some(0)),
        (RoundingMode::NearestAway, Some(1), Some(-1)),
    ] {
        let target = target(mode);
        for (input, expected) in [(5, positive), (-5, negative)] {
            let mut meter = Bounds::new(limits(), filament_exact::Cancel::new());
            let outcome = evaluate_decimal(
                DecimalOperation::Round(&decimal(input, 1)),
                &target,
                &mut meter,
            );
            match expected {
                Some(coefficient) => {
                    let value = outcome.completed().expect("rounding must complete");
                    assert_eq!(
                        (
                            value.value().representation().coefficient(),
                            value.value().representation().scale()
                        ),
                        (&Integer::from(coefficient as i64), 0)
                    );
                }
                None => {
                    assert!(
                        matches!(outcome, Outcome::Stopped(filament_exact::Stop::Semantic(filament_exact::SemanticStop::Refused(Refusal::InexactDecimal {
                        target: InexactTarget::Decimal(actual)
                    }))) if *actual == target)
                    );
                }
            }
        }
    }
}

/// Trace: TC-913, FR-365-AC-2
#[test]
fn default_decimal_rounding_is_strict_exact() {
    assert_eq!(RoundingMode::default(), RoundingMode::Exact);
    let target = target(RoundingMode::default());
    assert_eq!(target.rounding(), RoundingMode::Exact);
    let mut meter = Bounds::new(limits(), filament_exact::Cancel::new());
    assert!(
        matches!(evaluate_decimal(DecimalOperation::Round(&decimal(1, 1)), &target, &mut meter),
        Outcome::Stopped(filament_exact::Stop::Semantic(filament_exact::SemanticStop::Refused(Refusal::InexactDecimal {
            target: InexactTarget::Decimal(actual)
        }))) if *actual == target)
    );
}
