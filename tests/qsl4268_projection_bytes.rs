// SPDX-License-Identifier: AGPL-3.0-or-later
//! The cumulative `projection_bytes` meter counter (FR-359-AC-24 to AC-29).

use filament_exact::{
    Charge, ChargePoint, Incomplete, Integer, LimitKind, Meter, MeterCell, ScalarLimits, WorkScope,
};
use ix_trace_rs::trace;

const POINT: ChargePoint = ChargePoint::FunctionCall;

fn limits(projection_bytes: u64) -> ScalarLimits {
    ScalarLimits {
        integer_bits: 100,
        decimal_digits: 100,
        scale_expansion: 100,
        text_input_bytes: 100,
        text_scalars: 100,
        normalized_scalars: 100,
        unit_edges: 100,
        value_occurrences: 100,
        work_units: 100,
        result_units: 100,
        projection_bytes,
    }
}

fn counters(meter: &Meter) -> Vec<u64> {
    LimitKind::ALL
        .iter()
        .map(|kind| meter.consumed(*kind))
        .collect()
}

fn refusal(meter: &mut Meter, charge: Charge) -> Incomplete {
    meter.charge(charge).unwrap_err()
}

#[trace("FR-359-AC-24")]
#[test]
fn a_projection_addition_reaching_the_limit_exactly_is_admitted() {
    let mut meter = Meter::new(limits(10));
    meter
        .charge(Charge::new(POINT).projection_bytes(4))
        .unwrap();
    assert_eq!(meter.consumed(LimitKind::ProjectionBytes), 4);
    meter
        .charge(Charge::new(POINT).projection_bytes(6))
        .unwrap();
    assert_eq!(meter.consumed(LimitKind::ProjectionBytes), 10);
    meter
        .charge(Charge::new(POINT).projection_bytes(0))
        .unwrap();
    assert_eq!(meter.consumed(LimitKind::ProjectionBytes), 10);
    assert_eq!(meter.admission_count(), 3);
    assert!(LimitKind::ProjectionBytes.is_cumulative());

    // A size request naming the cumulative counter is validated, never a high-water mark.
    let mut fresh = Meter::new(limits(10));
    fresh
        .charge(Charge::new(POINT).size(LimitKind::ProjectionBytes, 3))
        .unwrap();
    assert_eq!(fresh.consumed(LimitKind::ProjectionBytes), 0);
}

#[trace("FR-359-AC-24", "FR-359-AC-25", "FR-368-AC-1", "FR-368-AC-3")]
#[test]
fn projection_retention_uses_its_normative_charge_point() {
    let mut meter = Meter::new(limits(4));
    meter
        .charge(Charge::new(ChargePoint::ProjectionRetain).projection_bytes(3))
        .unwrap();
    assert_eq!(meter.consumed(LimitKind::ProjectionBytes), 3);

    let denial = refusal(
        &mut meter,
        Charge::new(ChargePoint::ProjectionRetain).projection_bytes(2),
    );
    assert_eq!(denial.charge_point, ChargePoint::ProjectionRetain);
    assert_eq!(denial.charge_point.as_str(), "projection.retain");
    assert_eq!(denial.limit_kind, LimitKind::ProjectionBytes);
    assert_eq!(denial.consumed, 3);
    assert_eq!(denial.next_charge, Integer::from(2_u64));
}

#[trace("FR-359-AC-25")]
#[test]
fn one_over_the_limit_is_refused_with_the_denied_addition() {
    let mut meter = Meter::new(limits(10));
    meter
        .charge(Charge::new(POINT).projection_bytes(6))
        .unwrap();
    let denial = refusal(&mut meter, Charge::new(POINT).projection_bytes(5));
    assert_eq!(denial.limit_kind, LimitKind::ProjectionBytes);
    assert_eq!(denial.limit, 10);
    assert_eq!(denial.consumed, 6);
    assert_eq!(denial.next_charge, Integer::from(5_u64));
    assert_eq!(denial.charge_point, POINT);

    // `result_units` precedes `projection_bytes` in field order.
    let mut tight = limits(10);
    tight.result_units = 1;
    let mut ordered = Meter::new(tight);
    let denial = refusal(
        &mut ordered,
        Charge::new(POINT).results(2).projection_bytes(11),
    );
    assert_eq!(denial.limit_kind, LimitKind::ResultUnits);
    let denial = refusal(
        &mut ordered,
        Charge::new(POINT).results(1).projection_bytes(11),
    );
    assert_eq!(denial.limit_kind, LimitKind::ProjectionBytes);
    assert_eq!(denial.next_charge, Integer::from(11_u64));
}

#[trace("FR-359-AC-26")]
#[test]
fn a_refused_projection_charge_changes_nothing() {
    let mut meter = Meter::new(limits(10));
    meter
        .charge(
            Charge::new(POINT)
                .size(LimitKind::IntegerBits, 7)
                .results(2)
                .projection_bytes(3),
        )
        .unwrap();
    let before = meter.clone();
    let counters_before = counters(&meter);
    let denial = refusal(
        &mut meter,
        Charge::new(POINT)
            .size(LimitKind::IntegerBits, 9)
            .size(LimitKind::ValueOccurrences, 4)
            .work(Integer::from(2_u64))
            .results(3)
            .projection_bytes(8),
    );
    assert_eq!(denial.limit_kind, LimitKind::ProjectionBytes);
    assert_eq!(meter, before);
    assert_eq!(counters(&meter), counters_before);
    assert_eq!(meter.admission_count(), 1);

    // A pending later named denial does not advance on this ordinary refusal.
    let injected = filament_exact::InjectedDenial {
        point: POINT,
        occurrence: core::num::NonZeroU64::new(3).unwrap(),
    };
    let mut pending = Meter::new(limits(10)).with_injected_denial(injected);
    pending.charge(Charge::new(POINT)).unwrap();
    let before = pending.clone();
    let denial = refusal(&mut pending, Charge::new(POINT).projection_bytes(11));
    assert_eq!(denial.limit_kind, LimitKind::ProjectionBytes);
    assert_eq!(pending, before);
    pending.charge(Charge::new(POINT)).unwrap();
    let injected_denial = refusal(&mut pending, Charge::new(POINT));
    assert_eq!(injected_denial.limit_kind, LimitKind::WorkUnits);
}

#[trace("FR-359-AC-27")]
#[test]
fn projection_additions_never_wrap_and_exact_amounts_beyond_u64_are_refused() {
    let mut meter = Meter::new(limits(u64::MAX));
    meter
        .charge(Charge::new(POINT).projection_bytes(u64::MAX))
        .unwrap();
    let before = meter.clone();
    let denial = refusal(&mut meter, Charge::new(POINT).projection_bytes(1));
    assert_eq!(denial.limit_kind, LimitKind::ProjectionBytes);
    assert_eq!(denial.limit, u64::MAX);
    assert_eq!(denial.consumed, u64::MAX);
    assert_eq!(denial.next_charge, Integer::one());
    assert_eq!(meter, before);

    let beyond = Integer::from(u64::MAX).add(&Integer::one());
    let mut fresh = Meter::new(limits(u64::MAX));
    let fresh_before = fresh.clone();
    let denial = refusal(
        &mut fresh,
        Charge::new(POINT).exact_projection_bytes(beyond.clone()),
    );
    assert_eq!(denial.limit_kind, LimitKind::ProjectionBytes);
    assert_eq!(denial.consumed, 0);
    assert_eq!(denial.next_charge, beyond);
    assert_eq!(fresh, fresh_before);
}

#[trace("FR-359-AC-28")]
#[cfg(not(feature = "test-support"))]
#[test]
fn the_cell_try_charge_path_carries_projection_bytes() {
    assert_eq!(filament_exact::METER_CELL_COUNTER_COUNT, 11);
    assert_eq!(MeterCell::LAYOUT_VERSION, 2);
    let mut meter = Meter::new(limits(10));
    assert!(meter.cell_mut().unwrap().try_charge(1, 0, 4, None, None));
    assert!(meter.cell_mut().unwrap().try_charge(1, 0, 6, None, None));
    assert_eq!(meter.consumed(LimitKind::ProjectionBytes), 10);
    assert_eq!(meter.admission_count(), 2);

    let before = meter.clone();
    assert!(!meter.cell_mut().unwrap().try_charge(1, 0, 1, None, None));
    assert!(!meter
        .cell_mut()
        .unwrap()
        .try_charge(1, 0, u64::MAX, None, None));
    assert_eq!(meter, before);
    let denial = refusal(&mut meter, Charge::new(POINT).projection_bytes(1));
    assert_eq!(denial.limit_kind, LimitKind::ProjectionBytes);
    assert_eq!(denial.limit, 10);
    assert_eq!(denial.consumed, 10);
    assert_eq!(denial.next_charge, Integer::one());
    assert_eq!(meter, before);
}

#[trace("FR-359-AC-29")]
#[test]
fn the_vocabulary_names_projection_bytes_last_and_narrowing_takes_the_minimum() {
    assert_eq!(
        LimitKind::from_code("projection_bytes"),
        Some(LimitKind::ProjectionBytes)
    );
    assert_eq!(LimitKind::ProjectionBytes.as_str(), "projection_bytes");
    assert_eq!(LimitKind::ALL.last(), Some(&LimitKind::ProjectionBytes));
    assert_eq!(LimitKind::ALL.len(), 11);
    assert_eq!(LimitKind::from_code("projection-bytes"), None);

    let scope = WorkScope::new(limits(10));
    assert_eq!(scope.narrow(limits(7)).meter().limits().projection_bytes, 7);
    assert_eq!(
        scope.narrow(limits(70)).meter().limits().projection_bytes,
        10
    );

    let mut accounted = Meter::new(limits(10));
    accounted.enable_charge_accounting();
    accounted
        .charge(Charge::new(POINT).projection_bytes(3))
        .unwrap();
    accounted
        .charge(Charge::new(POINT).projection_bytes(4))
        .unwrap();
    let interval = accounted.take_charge_accounting().unwrap();
    assert_eq!(interval.amount(LimitKind::ProjectionBytes), 7);
}
