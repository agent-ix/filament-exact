// SPDX-License-Identifier: AGPL-3.0-or-later
//! Public regressions for native initialization and the original shared prefix.
use filament_exact::{
    compare_keys_with_funding, from_admitted_map, Charge, ChargePoint, Decimal, DecimalType,
    Integer, LimitKind, MapType, RoundingMode, ScalarLimits, Value, ValueFundingError,
    ValueFundingRequest, ValueType, WorkScope,
};
use ix_trace_rs::trace;
use std::cmp::Ordering;

fn limits() -> ScalarLimits {
    ScalarLimits {
        integer_bits: u64::MAX,
        decimal_digits: u64::MAX,
        scale_expansion: u64::MAX,
        text_input_bytes: u64::MAX,
        text_scalars: u64::MAX,
        normalized_scalars: u64::MAX,
        unit_edges: u64::MAX,
        value_occurrences: u64::MAX,
        work_units: 10,
        result_units: u64::MAX,
        projection_bytes: u64::MAX,
    }
}
fn decimal_type(upper: Integer) -> ValueType {
    ValueType::Decimal(DecimalType::new(Integer::one(), upper, 0, 0, RoundingMode::Exact).unwrap())
}
fn map(count: usize, reverse: bool) -> Value {
    let mut entries: Vec<_> = (0..count)
        .map(|n| (Value::Integer(Integer::from(n)), Value::Boolean(true)))
        .collect();
    if reverse {
        entries.reverse();
    }
    from_admitted_map(
        MapType::new(ValueType::Integer, ValueType::Boolean, None).unwrap(),
        entries,
    )
    .unwrap()
}

#[trace("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-7", "FR-418-AC-11")]
#[test]
fn decimal_membership_admits_first_numeric_scratch_and_never_rebills_endpoint_overwrite() {
    let value = Value::Decimal(Decimal::new(Integer::one(), 0));
    for (upper, expected_limbs) in [
        (Integer::from(2_i64), 1),
        (Integer::one().shifted_left(128), 5),
    ] {
        let target = decimal_type(upper);
        let mut events = Vec::with_capacity(256);
        let mut answer = None;
        let actual = allocation_counter::measure(|| {
            answer = Some(target.admits_with_funding(&value, &mut |request| {
                events.push(request);
                Ok::<_, usize>(())
            }));
        });
        assert_eq!(answer, Some(Ok(true)));
        let numeric: Vec<_> = events
            .iter()
            .filter_map(|request| match request {
                ValueFundingRequest::InitializeInteger {
                    previous_limbs32,
                    initialized_limbs32,
                } => Some((*previous_limbs32, *initialized_limbs32)),
                _ => None,
            })
            .collect();
        assert_eq!(
            numeric,
            [(0, expected_limbs)],
            "both endpoints reuse one initialized scratch, including padded high-zero limbs"
        );
        let initialized_at = events
            .iter()
            .position(|request| matches!(request, ValueFundingRequest::InitializeInteger { .. }))
            .unwrap();
        assert!(
            matches!(events[initialized_at + 1], ValueFundingRequest::Reserve { bytes } if bytes == expected_limbs * std::mem::size_of::<u32>())
        );
        let blocks: Vec<_> = events
            .iter()
            .filter_map(|request| match request {
                ValueFundingRequest::Reserve { bytes } if *bytes != 0 => Some(*bytes),
                _ => None,
            })
            .collect();
        assert_eq!(actual.count_total, u64::try_from(blocks.len()).unwrap());
        assert_eq!(
            actual.bytes_total,
            u64::try_from(blocks.iter().sum::<usize>()).unwrap()
        );
        assert_eq!(actual.count_current, 0);
        let mut seen = 0;
        let mut denied_at = None;
        let mut allowed_blocks = 0_u64;
        let mut denied = None;
        let actual = allocation_counter::measure(|| {
            denied = Some(target.admits_with_funding(&value, &mut |request| {
                assert!(denied_at.is_none(), "no request follows the first refusal");
                seen += 1;
                if matches!(request, ValueFundingRequest::InitializeInteger { .. }) {
                    denied_at = Some(seen - 1);
                    return Err("numeric init denied");
                }
                if matches!(request, ValueFundingRequest::Reserve { bytes } if bytes != 0) {
                    allowed_blocks += 1;
                }
                Ok(())
            }));
        });
        assert_eq!(
            denied,
            Some(Err(ValueFundingError::Policy("numeric init denied")))
        );
        assert_eq!(denied_at, Some(initialized_at));
        assert_eq!(
            actual.count_total, allowed_blocks,
            "the refused scratch never reaches its allocator"
        );
        assert_eq!(actual.count_current, 0);
        for denied in 0..events.len() {
            let mut seen = 0;
            let answer = target.admits_with_funding(&value, &mut |request| {
                assert_eq!(request, events[seen]);
                let at = seen;
                seen += 1;
                if at == denied {
                    Err(at)
                } else {
                    Ok(())
                }
            });
            assert_eq!(answer, Err(ValueFundingError::Policy(denied)));
            assert_eq!(seen, denied + 1);
        }
    }
}

#[trace("FR-418-AC-7", "FR-418-AC-11")]
#[test]
fn decimal_membership_sign_refusal_initializes_no_unreached_numeric_scratch() {
    let target = decimal_type(Integer::from(2_i64));
    let value = Value::Decimal(Decimal::new(Integer::zero(), 0));
    assert_eq!(
        target.admits_with_funding(&value, &mut |request| {
            assert!(!matches!(
                request,
                ValueFundingRequest::InitializeInteger { .. }
            ));
            Ok::<_, ()>(())
        }),
        Ok(false)
    );
}

#[trace("FR-418-AC-1", "FR-418-AC-2", "FR-418-AC-11")]
#[test]
fn map_merge_initializes_each_real_pointer_slot_once_and_keeps_original_denials() {
    for count in [0, 1, 2, 3, 8, 17] {
        let left = map(count, false);
        let right = map(count, true);
        let expected_slots = 2 * count * if count < 2 { 1 } else { 2 };
        let mut slots = 0;
        assert_eq!(
            compare_keys_with_funding(&left, &right, &mut |request| {
                if matches!(request, ValueFundingRequest::InitializePayload { initialized_bytes, .. } if initialized_bytes == std::mem::size_of::<&Value>())
                {
                    slots += 1;
                    if slots > expected_slots {
                        return Err("reinitialized pointer slot");
                    }
                }
                Ok(())
            }),
            Ok(Some(Ordering::Equal))
        );
        assert_eq!(
            slots, expected_slots,
            "two actual buffers per map only when merging is reached"
        );
    }
    let left = map(8, false);
    let right = map(8, true);
    let mut events = Vec::new();
    assert_eq!(
        compare_keys_with_funding(&left, &right, &mut |request| {
            events.push(request);
            Ok::<_, usize>(())
        }),
        Ok(Some(Ordering::Equal))
    );
    for denied in 0..events.len() {
        let mut seen = 0;
        let answer = compare_keys_with_funding(&left, &right, &mut |request| {
            assert_eq!(request, events[seen]);
            let at = seen;
            seen += 1;
            if at == denied {
                Err(at)
            } else {
                Ok(())
            }
        });
        assert_eq!(answer, Err(ValueFundingError::Policy(denied)));
        assert_eq!(seen, denied + 1);
    }
}

#[trace("FR-359-AC-8", "FR-359-AC-23", "FR-418-AC-3", "FR-418-AC-9")]
#[test]
fn general_size_refusal_preserves_shared_prefix_narrowing_and_first_requested_failure() {
    for (ceiling, amount) in [
        (10, Integer::from(11_u64)),
        (8, Integer::from(9_u64)),
        (10, Integer::one().shifted_left(128)),
    ] {
        let scope = WorkScope::new(limits());
        scope
            .meter()
            .charge(Charge::new(ChargePoint::FunctionCall).work(Integer::from(7_u64)))
            .unwrap();
        let mut narrowed_limits = limits();
        narrowed_limits.work_units = ceiling;
        let narrowed = scope.narrow(narrowed_limits);
        let mut fresh = narrowed.meter();
        let charge = Charge::new(ChargePoint::FunctionCall)
            .size(LimitKind::IntegerBits, 1)
            .size(LimitKind::DecimalDigits, 1)
            .exact_size(LimitKind::WorkUnits, amount.clone())
            .exact_size(LimitKind::WorkUnits, amount.add(&Integer::one()));
        let refusal = fresh
            .charge_with_funding(charge, &mut |_| Ok::<_, ()>(()))
            .unwrap()
            .unwrap_err();
        assert_eq!(refusal.limit_kind, LimitKind::WorkUnits);
        assert_eq!(refusal.limit, ceiling);
        assert_eq!(refusal.consumed, 7);
        assert_eq!(refusal.next_charge, amount);
        assert_eq!(refusal.charge_point, ChargePoint::FunctionCall);
        assert_eq!(scope.consumed_work(), 7);
        assert_eq!(fresh.admission_count(), 0);
        for kind in LimitKind::ALL {
            assert_eq!(
                fresh.consumed(kind),
                if kind == LimitKind::WorkUnits { 7 } else { 0 }
            );
        }
    }
}

#[trace("FR-359-AC-8", "FR-359-AC-23", "FR-418-AC-3", "FR-418-AC-9")]
#[test]
fn general_size_refusal_snapshots_callback_progress_without_locking_variable_work() {
    let scope = WorkScope::new(limits());
    scope
        .meter()
        .charge(Charge::new(ChargePoint::FunctionCall).work(Integer::from(7_u64)))
        .unwrap();
    let mut fresh = scope.meter();
    let mut progressed = false;
    let charge = Charge::new(ChargePoint::FunctionCall)
        .size(LimitKind::IntegerBits, 1)
        .size(LimitKind::DecimalDigits, 1)
        .size(LimitKind::WorkUnits, 11);
    let refusal = fresh
        .charge_with_funding(charge, &mut |request| {
            assert!(scope.consumed_work() >= 7);
            if !progressed && matches!(request, ValueFundingRequest::Work { .. }) {
                scope
                    .meter()
                    .charge(Charge::new(ChargePoint::FunctionCall))?;
                progressed = true;
            }
            Ok::<_, filament_exact::Incomplete>(())
        })
        .unwrap()
        .unwrap_err();
    assert_eq!(refusal.consumed, 8);
    assert_eq!(scope.consumed_work(), 8);
    assert_eq!(fresh.admission_count(), 0);
    let mut strict = limits();
    strict.integer_bits = 0;
    let mut fresh = scope.narrow(strict).meter();
    let refusal = fresh
        .charge_with_funding(
            Charge::new(ChargePoint::FunctionCall)
                .size(LimitKind::WorkUnits, 11)
                .size(LimitKind::DecimalDigits, 1)
                .size(LimitKind::IntegerBits, 1),
            &mut |_| Ok::<_, ()>(()),
        )
        .unwrap()
        .unwrap_err();
    assert_eq!(
        refusal.limit_kind,
        LimitKind::IntegerBits,
        "source first-failure field order remains unchanged"
    );
    assert_eq!(refusal.consumed, 0);
    assert_eq!(scope.consumed_work(), 8);
}
