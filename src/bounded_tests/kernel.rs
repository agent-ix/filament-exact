// SPDX-License-Identifier: AGPL-3.0-or-later

use crate as filament_exact;
use alloc::{string::ToString, vec, vec::Vec};
use filament_exact::{
    admit_text, compare_text, evaluate_decimal, evaluate_integer_arithmetic,
    evaluate_rational_arithmetic, form, planned_equality, Bounds, Cancel, CancelCause,
    CollectionKind, CollectionType, ComparisonOperator, Decimal, DecimalOperation,
    DecimalRepresentation, DecimalType, Integer, IntegerArithmetic, LimitKind, Needed,
    NormalizationForm, NormalizeRefusal, Outcome, PhysicalStop, Rational, RationalArithmetic,
    RoundingMode, Stop, StorageBudget, StorageClass, TextPayload, TextProfile, TextType, Value,
    ValueLimits, ValueType,
};
use ix_trace_rs::trace;
use std::sync::{
    atomic::{AtomicU64, AtomicUsize, Ordering},
    Arc, Mutex, OnceLock,
};
use std::time::Instant;

fn limits() -> ValueLimits {
    ValueLimits {
        integer_bits: 8192,
        decimal_digits: 4096,
        scale_expansion: 4096,
        text_input_bytes: 16384,
        text_scalars: 8192,
        normalized_scalars: 8192,
        unit_edges: 1024,
        value_occurrences: 8192,
    }
}

fn storage() -> StorageBudget {
    StorageBudget::new(StorageClass::Workspace, 16 * 1024 * 1024)
}

fn bounds(limits: ValueLimits) -> Bounds {
    Bounds::new(limits, Cancel::new())
}

#[test]
#[trace("TC-909", "FR-418-AC-15", "FR-418-AC-16", "FR-419-AC-1")]
fn live_reservations_reclaim_and_transfer() {
    let owner = StorageBudget::new(StorageClass::Builder, 8);
    let mut first = owner.reserve(8).unwrap();
    assert_eq!(owner.live(), 8);
    assert_eq!(
        owner.reserve(1).unwrap_err(),
        Stop::Physical(PhysicalStop::WorkspaceLimit {
            class: StorageClass::Builder,
            bound: 8,
            requested: Needed::Exact(9),
        })
    );
    let second = first.split(3).unwrap();
    assert_eq!(first.bytes(), 5);
    assert_eq!(owner.live(), 8);
    first.merge(second).unwrap();
    assert_eq!(first.bytes(), 8);
    first.resize(5).unwrap();
    assert_eq!(owner.live(), 5);
    assert!(first.resize(9).is_err());
    assert_eq!(first.bytes(), 5);
    drop(first);
    assert_eq!(owner.live(), 0);
    assert!(owner.reserve(8).is_ok());
}

#[test]
#[trace(
    "TC-909",
    "FR-359-AC-2",
    "FR-359-AC-3",
    "FR-418-AC-17",
    "FR-361-AC-2",
    "FR-361-AC-8"
)]
fn arithmetic_refuses_the_unfit_semantic_value() {
    let configured = bounds(ValueLimits {
        integer_bits: 3,
        ..limits()
    });
    let owner = storage();
    let seven = Integer::from(7_i64);
    let six = Integer::from(6_i64);
    for context in [&configured, &configured.clone()] {
        assert_eq!(
            evaluate_integer_arithmetic(IntegerArithmetic::Subtract(&seven, &six), None, context),
            Outcome::Completed(Integer::one())
        );
    }
    assert!(matches!(
        evaluate_integer_arithmetic(
            IntegerArithmetic::Add(&seven, &Integer::one()),
            None,
            &configured
        ),
        Outcome::Stopped(Stop::ValueLimit {
            limit: LimitKind::IntegerBits,
            bound: 3,
            needed: Needed::Exact(4)
        })
    ));
    let eight = Integer::from(8_i64);
    assert!(matches!(
        evaluate_integer_arithmetic(
            IntegerArithmetic::Subtract(&eight, &eight),
            None,
            &configured
        ),
        Outcome::Stopped(Stop::ValueLimit {
            limit: LimitKind::IntegerBits,
            bound: 3,
            needed: Needed::Exact(4)
        })
    ));
    let d = Rational::new(Integer::one(), seven).unwrap();
    assert_eq!(
        evaluate_rational_arithmetic(RationalArithmetic::Subtract(&d, &d), None, &configured),
        Outcome::Completed(Rational::from_integer(Integer::zero()))
    );
    assert_eq!(owner.live(), 0);
}

#[test]
#[trace("TC-909", "FR-418-AC-18", "FR-359-AC-4")]
fn power_admits_exact_size_before_construction() {
    let owner = storage();
    let configured = bounds(ValueLimits {
        integer_bits: 8,
        ..limits()
    });
    let three = Integer::from(3_i64);
    assert_eq!(
        three.pow(&Integer::from(5_i64), &configured).unwrap(),
        Integer::from(243_i64)
    );
    assert!(matches!(
        three.pow(&Integer::from(6_i64), &configured),
        Err(Stop::ValueLimit {
            limit: LimitKind::IntegerBits,
            bound: 8,
            ..
        })
    ));
    let huge: Integer = "18446744073709551616".parse().unwrap();
    let configured = bounds(ValueLimits {
        integer_bits: 65,
        ..limits()
    });
    assert!(matches!(
        three.pow(&huge, &configured),
        Err(Stop::ValueLimit {
            needed: Needed::Unrepresentable,
            ..
        })
    ));
    assert_eq!(
        Integer::one().pow(&huge, &configured).unwrap(),
        Integer::one()
    );
    assert_eq!(
        Integer::zero().pow(&Integer::zero(), &configured).unwrap(),
        Integer::one()
    );
}

#[test]
#[trace("TC-909", "FR-418-AC-19", "FR-361-AC-4")]
fn decimal_scale_is_admitted_before_expansion() {
    let owner = storage();
    let exact = bounds(ValueLimits {
        scale_expansion: 2,
        ..limits()
    });
    let over = bounds(ValueLimits {
        scale_expansion: 1,
        ..limits()
    });
    let decimal = DecimalRepresentation::new(Integer::one(), 2);
    let expected = Rational::new(Integer::one(), Integer::from(100_i64)).unwrap();
    assert_eq!(decimal.to_rational(&exact).unwrap(), expected);
    assert!(matches!(
        decimal.to_rational(&over),
        Err(Stop::ValueLimit {
            limit: LimitKind::ScaleExpansion,
            ..
        })
    ));
    let one = Rational::from_integer(Integer::one());
    assert_eq!(one.divided_by_power_of_ten(2, &exact).unwrap(), expected);
    assert!(matches!(
        one.divided_by_power_of_ten(2, &over),
        Err(Stop::ValueLimit {
            limit: LimitKind::ScaleExpansion,
            ..
        })
    ));
    let target = DecimalType::new(
        Integer::zero(),
        Integer::from(100_i64),
        2,
        2,
        RoundingMode::TowardNegative,
    )
    .unwrap();
    let a = Decimal::new(Integer::one(), 0);
    let b = Decimal::new(Integer::from(3_i64), 0);
    let loss = evaluate_decimal(DecimalOperation::Divide(&a, &b), &target, &exact)
        .completed()
        .unwrap();
    let loss = loss.loss().unwrap();
    assert_eq!(
        loss.exact_denominator(&exact).unwrap(),
        Integer::from(3_i64)
    );
}

#[test]
#[trace("TC-909", "FR-418-AC-20")]
fn duplicate_source_uses_storage_and_distinct_result_uses_occurrences() {
    let owner = storage();
    let set = CollectionType::new(CollectionKind::Set, ValueType::Integer, None);
    let configured = bounds(ValueLimits {
        value_occurrences: 2,
        ..limits()
    });
    let source = (0..32).map(|_| Value::Integer(Integer::one())).collect();
    let result = form(&set, source, &configured, &owner).completed().unwrap();
    match &result {
        Value::Collection(value) => assert_eq!(value.elements().len(), 1),
        other => panic!("expected a collection, got {other:?}"),
    }
    assert!(owner.live() > 0);
    drop(result);
    assert_eq!(owner.live(), 0);
    assert!(matches!(
        form(
            &set,
            vec![Value::Boolean(false), Value::Boolean(true)],
            &configured,
            &owner
        ),
        Outcome::Stopped(Stop::ValueLimit {
            limit: LimitKind::ValueOccurrences,
            ..
        })
    ));
    let source = (0..32).map(|_| Value::Integer(Integer::one())).collect();
    let tiny = StorageBudget::new(StorageClass::Builder, 1);
    assert!(matches!(
        form(&set, source, &configured, &tiny),
        Outcome::Stopped(Stop::Physical(PhysicalStop::WorkspaceLimit { .. }))
    ));
    assert_eq!(tiny.live(), 0);
}

#[test]
#[trace("TC-909", "FR-418-AC-21")]
fn text_checks_each_operand_and_normalized_retention() {
    let owner = storage();
    let configured = bounds(ValueLimits {
        text_input_bytes: 2,
        text_scalars: 2,
        normalized_scalars: 2,
        ..limits()
    });
    let ty = TextType::new(0, 100, TextProfile::Nfd).unwrap();
    let payload = TextPayload::from_utf8_unbounded("é".as_bytes()).unwrap();
    let left = admit_text(&payload, &ty, &configured, &owner)
        .completed()
        .unwrap();
    let right = admit_text(&payload, &ty, &configured, &owner)
        .completed()
        .unwrap();
    assert_eq!(
        compare_text(
            ComparisonOperator::Equal,
            &left,
            &right,
            &configured,
            &owner
        )
        .unwrap(),
        Outcome::Completed(true)
    );
    let short = bounds(ValueLimits {
        normalized_scalars: 1,
        ..limits()
    });
    assert!(matches!(
        admit_text(&payload, &ty, &short, &owner),
        Outcome::Stopped(Stop::ValueLimit {
            limit: LimitKind::NormalizedScalars,
            bound: 1,
            ..
        })
    ));
    let scalar_limit = bounds(ValueLimits {
        text_scalars: 1,
        ..limits()
    });
    let payload = TextPayload::from_utf8_unbounded(b"ab").unwrap();
    assert!(matches!(
        admit_text(&payload, &ty, &scalar_limit, &owner),
        Outcome::Stopped(Stop::ValueLimit {
            limit: LimitKind::TextScalars,
            needed: Needed::Exact(2),
            ..
        })
    ));
    let mut output = [0_u8; 64];
    let raw = "ﷺ".as_bytes();
    let payload: [u8; 3] = raw.try_into().unwrap();
    assert!(filament_exact::normalize_text::<3, 18, 64>(
        NormalizationForm::Nfkd,
        &payload,
        3,
        &mut output
    )
    .is_ok());
    assert_eq!(
        filament_exact::normalize_text::<3, 17, 64>(
            NormalizationForm::Nfkd,
            &payload,
            3,
            &mut output
        ),
        Err(NormalizeRefusal::ExceedsCapacity)
    );
}

#[test]
#[trace("TC-909", "FR-418-AC-22")]
fn aggregate_equality_admits_payload_and_pending_storage() {
    let configured = bounds(ValueLimits {
        value_occurrences: 2,
        ..limits()
    });
    let ty = CollectionType::new(CollectionKind::Sequence, ValueType::Bytes, None);
    let value = form(
        &ty,
        vec![Value::Bytes(vec![9; 1024].into())],
        &configured,
        &storage(),
    )
    .completed()
    .unwrap();
    let ample = storage();
    assert_eq!(
        planned_equality(&value, &value, &configured, &ample),
        Outcome::Completed(true)
    );
    assert_eq!(ample.live(), 0);
    let insufficient = StorageBudget::new(StorageClass::Pending, 1000);
    assert!(matches!(
        planned_equality(&value, &value, &configured, &insufficient),
        Outcome::Stopped(Stop::Physical(PhysicalStop::WorkspaceLimit { .. }))
    ));
    assert_eq!(insufficient.live(), 0);
}

#[test]
#[trace("TC-909", "FR-418-AC-22")]
fn borrowed_payload_equality_checks_value_limits_without_workspace() {
    let actual = bounds(limits());
    let text_type = TextType::new(0, 8, TextProfile::Nfc).unwrap();
    let text = Value::Text(
        admit_text(
            &TextPayload::from_utf8_unbounded("e\u{301}x".as_bytes()).unwrap(),
            &text_type,
            &actual,
            &storage(),
        )
        .completed()
        .unwrap(),
    );
    let string = Value::String("e\u{301}x".to_string().into());
    let bytes = Value::Bytes(vec![1; 4].into());
    let workspace = StorageBudget::new(StorageClass::Workspace, 0);
    let cancel = Cancel::observing(|| panic!("a short borrowed leaf polled"));
    cancel.cancel(CancelCause::Requested);
    let configured = ValueLimits {
        text_input_bytes: 4,
        text_scalars: 3,
        normalized_scalars: 2,
        value_occurrences: 1,
        ..limits()
    };
    for value in [&text, &string, &bytes] {
        assert_eq!(
            planned_equality(
                value,
                value,
                &Bounds::new(configured, cancel.clone()),
                &workspace,
            ),
            Outcome::Completed(true),
        );
    }
    for (value, kind, bound, needed, tight) in [
        (
            &bytes,
            LimitKind::TextInputBytes,
            3,
            4,
            ValueLimits {
                text_input_bytes: 3,
                ..configured
            },
        ),
        (
            &string,
            LimitKind::TextScalars,
            2,
            3,
            ValueLimits {
                text_scalars: 2,
                ..configured
            },
        ),
        (
            &text,
            LimitKind::NormalizedScalars,
            1,
            2,
            ValueLimits {
                normalized_scalars: 1,
                ..configured
            },
        ),
        (
            &text,
            LimitKind::ValueOccurrences,
            0,
            1,
            ValueLimits {
                value_occurrences: 0,
                ..configured
            },
        ),
    ] {
        assert_eq!(
            planned_equality(
                value,
                value,
                &Bounds::new(tight, cancel.clone()),
                &workspace,
            ),
            Outcome::Stopped(Stop::ValueLimit {
                limit: kind,
                bound,
                needed: Needed::Exact(needed),
            }),
        );
    }
}

#[test]
#[trace("TC-909", "FR-418-AC-22", "FR-421-AC-1")]
fn borrowed_payload_equality_observes_cancellation_during_long_traversal() {
    let workspace = StorageBudget::new(StorageClass::Workspace, 0);
    for value in [
        Value::Bytes(vec![9; 1024].into()),
        Value::String("é".repeat(1024).into()),
    ] {
        assert_eq!(
            planned_equality(&value, &value, &bounds(limits()), &workspace),
            Outcome::Completed(true),
        );
        assert_eq!(
            planned_equality(
                &value,
                &value,
                &cancel_after(0, CancelCause::Deadline),
                &workspace,
            ),
            Outcome::Stopped(Stop::Cancelled {
                cause: CancelCause::Deadline
            }),
        );
    }
}

fn cancel_after(limit: usize, cause: CancelCause) -> Bounds {
    let handle = Arc::new(OnceLock::<Cancel>::new());
    let observed = Arc::new(AtomicUsize::new(0));
    let shared = Arc::clone(&handle);
    let counter = Arc::clone(&observed);
    let cancel = Cancel::observing(move || {
        if counter.fetch_add(1, Ordering::Relaxed) == limit {
            shared.get().unwrap().cancel(cause);
        }
    });
    handle.set(cancel.clone()).unwrap();
    Bounds::new(
        ValueLimits {
            integer_bits: 65_536,
            decimal_digits: 32_768,
            scale_expansion: 16_384,
            ..limits()
        },
        cancel,
    )
}

#[test]
#[trace("FR-421-AC-1", "FR-421-AC-2")]
fn cancellation_mid_operation_releases_live_workspace() {
    let owner = storage();
    let large: Integer = "1234567890".repeat(300).parse().unwrap();
    for cause in [CancelCause::Deadline, CancelCause::Requested] {
        let configured = cancel_after(0, cause);
        assert!(
            matches!(evaluate_integer_arithmetic(IntegerArithmetic::Multiply(&large, &Integer::from(1234_i64)), None, &configured), Outcome::Stopped(Stop::Cancelled { cause: actual }) if actual == cause)
        );
        assert_eq!(owner.live(), 0);
        let configured = cancel_after(0, cause);
        assert!(
            matches!(Integer::from(3_i64).pow(&Integer::from(8192_i64), &configured), Err(Stop::Cancelled { cause: actual }) if actual == cause)
        );
        assert_eq!(owner.live(), 0);
        let configured = cancel_after(0, cause);
        let ratio = Rational::new(large.clone(), Integer::from(7_i64)).unwrap();
        assert!(
            matches!(evaluate_rational_arithmetic(RationalArithmetic::Divide(&ratio, &ratio), None, &configured), Outcome::Stopped(Stop::Cancelled { cause: actual }) if actual == cause)
        );
        assert_eq!(owner.live(), 0);
        let configured = cancel_after(0, cause);
        let a = Decimal::new(Integer::one(), 0);
        let b = Decimal::new(Integer::one(), 8192);
        let target = DecimalType::new(
            Integer::zero(),
            Integer::power_of_ten(
                8193,
                &filament_exact::Bounds::new(
                    filament_exact::ValueLimits {
                        integer_bits: 65536,
                        decimal_digits: 65536,
                        scale_expansion: 65536,
                        text_input_bytes: 65536,
                        text_scalars: 65536,
                        normalized_scalars: 65536,
                        unit_edges: 65536,
                        value_occurrences: 65536,
                    },
                    filament_exact::Cancel::new(),
                ),
            )
            .unwrap(),
            0,
            8192,
            RoundingMode::Exact,
        )
        .unwrap();
        assert!(
            matches!(evaluate_decimal(DecimalOperation::Add(&a, &b), &target, &configured), Outcome::Stopped(Stop::Cancelled { cause: actual }) if actual == cause)
        );
        assert_eq!(owner.live(), 0);
        let configured = cancel_after(0, cause);
        let value = Value::Bytes(vec![2; 4096].into());
        assert!(
            matches!(planned_equality(&value, &value, &configured, &owner), Outcome::Stopped(Stop::Cancelled { cause: actual }) if actual == cause)
        );
        assert_eq!(owner.live(), 0);
        let configured = cancel_after(250, cause);
        let payload = TextPayload::from_utf8_unbounded("é".repeat(200).as_bytes()).unwrap();
        let ty = TextType::new(0, 1000, TextProfile::Nfd).unwrap();
        assert!(
            matches!(admit_text(&payload, &ty, &configured, &owner), Outcome::Stopped(Stop::Cancelled { cause: actual }) if actual == cause)
        );
        assert_eq!(owner.live(), 0);
        let configured = cancel_after(0, cause);
        let set = CollectionType::new(CollectionKind::Set, ValueType::Integer, None);
        let source = (0..256)
            .map(|value| Value::Integer(Integer::from(value as i64)))
            .collect();
        assert!(
            matches!(form(&set, source, &configured, &owner), Outcome::Stopped(Stop::Cancelled { cause: actual }) if actual == cause)
        );
        assert_eq!(owner.live(), 0);
    }
}

fn measure_poll_gap(name: &str, operation: impl FnOnce(&Bounds, &StorageBudget)) {
    let last = Arc::new(Mutex::new(Instant::now()));
    let longest = Arc::new(AtomicU64::new(0));
    let count = Arc::new(AtomicUsize::new(0));
    let observed_last = Arc::clone(&last);
    let observed_longest = Arc::clone(&longest);
    let observed_count = Arc::clone(&count);
    let cancel = Cancel::observing(move || {
        let mut last = observed_last.lock().unwrap();
        let now = Instant::now();
        let gap = u64::try_from(now.duration_since(*last).as_nanos()).unwrap_or(u64::MAX);
        observed_longest.fetch_max(gap, Ordering::Relaxed);
        observed_count.fetch_add(1, Ordering::Relaxed);
        *last = now;
    });
    let configured = Bounds::new(super::timing_configuration().0, cancel);
    let owner = super::timing_storage();
    *last.lock().unwrap() = Instant::now();
    operation(&configured, &owner);
    let tail = u64::try_from(last.lock().unwrap().elapsed().as_nanos()).unwrap_or(u64::MAX);
    longest.fetch_max(tail, Ordering::Relaxed);
    assert!(count.load(Ordering::Relaxed) > 0);
    assert_eq!(owner.live(), 0);
    println!(
        "{name}: polls={} max_gap_ns={}",
        count.load(Ordering::Relaxed),
        longest.load(Ordering::Relaxed)
    );
}

// Diagnostic elapsed-time observations at explicit finite fixture limits.
// These are not the production defaults, which the settings owner calibrates.
#[test]
#[trace("FR-421-AC-3")]
fn fixture_poll_gap_measurements() {
    let (limits, workspace) = super::timing_configuration();
    println!("measurement limits: {limits:?}; live storage bytes={workspace}");
    let repeats = super::timing_size(
        (limits.integer_bits / 72)
            .min(limits.decimal_digits / 20)
            .min(workspace / 256)
            .max(1),
    );
    let a: Integer = "1234567890".repeat(repeats).parse().unwrap();
    let b: Integer = "9876543210".repeat(repeats).parse().unwrap();
    measure_poll_gap("integer-add", |bounds, owner| {
        assert!(
            evaluate_integer_arithmetic(IntegerArithmetic::Add(&a, &b), None, bounds)
                .completed()
                .is_some()
        );
    });
    measure_poll_gap("integer-multiply", |bounds, owner| {
        assert!(
            evaluate_integer_arithmetic(IntegerArithmetic::Multiply(&a, &b), None, bounds)
                .completed()
                .is_some()
        );
    });
    let rational = Rational::new(a.clone(), b.clone()).unwrap();
    let other = Rational::new(b, a).unwrap();
    measure_poll_gap("rational-division-gcd", |bounds, owner| {
        assert!(evaluate_rational_arithmetic(
            RationalArithmetic::Divide(&rational, &other),
            None,
            bounds
        )
        .completed()
        .is_some());
    });
    measure_poll_gap("power-sizing-and-construction", |bounds, owner| {
        assert!(Integer::from(3_i64)
            .pow(
                &Integer::from((limits.integer_bits / 2).min(workspace / 32)),
                bounds
            )
            .is_ok());
    });
    let scale = u32::try_from(
        (limits
            .scale_expansion
            .min(limits.integer_bits / 5)
            .min(limits.decimal_digits.saturating_sub(2))
            .min(workspace / 128))
        .min(u64::from(u32::MAX) - 1),
    )
    .unwrap();
    let left = Decimal::new(Integer::one(), 0);
    let right = Decimal::new(Integer::one(), scale);
    let target = DecimalType::new(
        Integer::zero(),
        Integer::power_of_ten(
            u64::from(scale) + 1,
            &filament_exact::Bounds::new(
                filament_exact::ValueLimits {
                    integer_bits: 65536,
                    decimal_digits: 65536,
                    scale_expansion: 65536,
                    text_input_bytes: 65536,
                    text_scalars: 65536,
                    normalized_scalars: 65536,
                    unit_edges: 65536,
                    value_occurrences: 65536,
                },
                filament_exact::Cancel::new(),
            ),
        )
        .unwrap(),
        0,
        u64::from(scale),
        RoundingMode::Exact,
    )
    .unwrap();
    measure_poll_gap("decimal-alignment", |bounds, owner| {
        assert!(
            evaluate_decimal(DecimalOperation::Add(&left, &right), &target, bounds)
                .completed()
                .is_some()
        );
    });
    let text = TextPayload::from_utf8_unbounded(
        "é".repeat(super::timing_size(
            (limits.text_input_bytes / 2)
                .min(limits.text_scalars)
                .min(limits.normalized_scalars / 2)
                .min(workspace / 64),
        ))
        .as_bytes(),
    )
    .unwrap();
    let ty = TextType::new(0, limits.normalized_scalars, TextProfile::Nfd).unwrap();
    measure_poll_gap("text-decode-normalize-copy", |bounds, owner| {
        assert!(admit_text(&text, &ty, bounds, owner).completed().is_some());
    });
    let set = CollectionType::new(CollectionKind::Set, ValueType::Integer, None);
    let source = (0..super::timing_size(
        limits
            .value_occurrences
            .saturating_sub(1)
            .min(workspace / 2048),
    ))
        .map(|value| Value::Integer(Integer::from((value % 512) as i64)))
        .collect();
    measure_poll_gap("collection-group-sort", |bounds, owner| {
        assert!(form(&set, source, bounds, owner).completed().is_some());
    });
    let bytes = Value::Bytes(
        vec![7; super::timing_size(limits.text_input_bytes.min(workspace / 16))].into(),
    );
    measure_poll_gap("equality-payload-walk", |bounds, owner| {
        assert_eq!(
            planned_equality(&bytes, &bytes, bounds, owner),
            Outcome::Completed(true)
        );
    });
}
