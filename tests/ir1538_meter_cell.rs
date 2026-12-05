// SPDX-License-Identifier: AGPL-3.0-or-later
//! Allocation-free common charging and the generated-code MeterCell contract.

#[cfg(not(feature = "test-support"))]
use core::mem::{align_of, offset_of, size_of};
use filament_exact::{Cancel, ChargePoint, Meter, ScalarLimits, WorkScope};
#[cfg(not(feature = "test-support"))]
use filament_exact::{Charge, Integer, LimitKind, MeterCell};
use ix_trace_rs::trace;

fn limits() -> ScalarLimits {
    ScalarLimits {
        integer_bits: 2,
        decimal_digits: 10,
        scale_expansion: 10,
        text_input_bytes: 10,
        text_scalars: 10,
        normalized_scalars: 10,
        unit_edges: 10,
        value_occurrences: 10,
        work_units: 10,
        result_units: 10,
        projection_bytes: 10,
    }
}

#[trace("FR-359-AC-21")]
#[cfg(not(feature = "test-support"))]
#[test]
fn common_meter_charge_allocates_nothing_and_preserves_atomic_denial() {
    let mut meter = Meter::new(limits());
    let allocations = allocation_counter::measure(|| {
        meter
            .charge(
                Charge::new(ChargePoint::FunctionCall)
                    .size(LimitKind::IntegerBits, 2)
                    .size(LimitKind::ValueOccurrences, 1),
            )
            .unwrap();
        assert_eq!(
            meter
                .charge(Charge::new(ChargePoint::FunctionCall).size(LimitKind::IntegerBits, 3))
                .unwrap_err()
                .next_charge
                .to_u64(),
            Some(3)
        );
    });

    assert_eq!(allocations.count_total, 0);
    assert_eq!(allocations.bytes_total, 0);
    assert_eq!(meter.consumed(LimitKind::IntegerBits), 2);
    assert_eq!(meter.consumed(LimitKind::ValueOccurrences), 1);
    assert_eq!(meter.consumed(LimitKind::WorkUnits), 1);
    assert_eq!(meter.admission_count(), 1);

    let oversized = Integer::from(u64::MAX).add(&Integer::one());
    let mut general = Meter::new(limits());
    let refusal = general
        .charge(
            Charge::new(ChargePoint::FunctionCall)
                .exact_size(LimitKind::IntegerBits, oversized.clone()),
        )
        .unwrap_err();
    assert_eq!(refusal.limit_kind, LimitKind::IntegerBits);
    assert_eq!(refusal.next_charge, oversized);
    assert_eq!(general.admission_count(), 0);
}

#[trace("FR-359-AC-22")]
#[cfg(not(feature = "test-support"))]
#[test]
fn stable_cell_layout_and_generated_charge_match_meter_state() {
    assert_eq!(MeterCell::LAYOUT_VERSION, 2);
    assert_eq!(align_of::<MeterCell>(), align_of::<u64>());
    assert_eq!(size_of::<MeterCell>(), 23 * size_of::<u64>());
    assert_eq!(offset_of!(MeterCell, limits), 0);
    assert_eq!(offset_of!(MeterCell, consumed), 11 * size_of::<u64>());
    assert_eq!(offset_of!(MeterCell, admissions), 22 * size_of::<u64>());

    let point = ChargePoint::FunctionCall;
    let mut direct = Meter::new(limits());
    let mut reference = Meter::new(limits());
    let accepted = direct.cell_mut().unwrap().try_charge(
        1,
        0,
        0,
        Some((LimitKind::IntegerBits, 2)),
        Some((LimitKind::ValueOccurrences, 1)),
    );
    reference
        .charge(
            Charge::new(point)
                .size(LimitKind::IntegerBits, 2)
                .size(LimitKind::ValueOccurrences, 1),
        )
        .unwrap();
    assert!(accepted);
    assert_eq!(direct.consumed(LimitKind::IntegerBits), 2);
    assert_eq!(direct.consumed(LimitKind::ValueOccurrences), 1);
    assert_eq!(direct.consumed(LimitKind::WorkUnits), 1);
    assert_eq!(direct.admission_count(), 1);
    assert_eq!(direct, reference);

    let before = direct.clone();
    assert!(!direct.cell_mut().unwrap().try_charge(
        1,
        0,
        0,
        Some((LimitKind::IntegerBits, 3)),
        None
    ));
    assert_eq!(direct, before);
    let refusal = direct
        .charge(Charge::new(point).size(LimitKind::IntegerBits, 3))
        .unwrap_err();
    assert_eq!(refusal.limit_kind, LimitKind::IntegerBits);
    assert_eq!(refusal.limit, 2);
    assert_eq!(refusal.consumed, 2);
    assert_eq!(refusal.next_charge.to_u64(), Some(3));
    assert_eq!(refusal.charge_point, point);
    assert_eq!(direct, before);
}

#[trace("FR-359-AC-22")]
#[test]
fn meter_cell_is_unavailable_while_meter_sidecars_are_active() {
    #[cfg(not(feature = "test-support"))]
    assert!(Meter::new(limits()).cell_mut().is_some());

    #[cfg(feature = "test-support")]
    assert!(Meter::new(limits()).cell_mut().is_none());

    let mut accounting = Meter::new(limits());
    accounting.enable_charge_accounting();
    assert!(accounting.cell_mut().is_none());

    let mut capture = Meter::new(limits());
    capture.enable_charge_capture(1, 1);
    assert!(capture.cell_mut().is_none());

    let mut cancelled = Meter::new(limits()).with_cancel(Cancel::new());
    assert!(cancelled.cell_mut().is_none());

    let mut injected = Meter::new(limits()).with_injected_denial(filament_exact::InjectedDenial {
        point: ChargePoint::FunctionCall,
        occurrence: core::num::NonZeroU64::new(1).unwrap(),
    });
    assert!(injected.cell_mut().is_none());

    let mut scoped = WorkScope::new(limits()).meter();
    assert!(scoped.cell_mut().is_none());

    #[cfg(feature = "test-support")]
    assert!(Meter::new(limits()).cell_mut().is_none());
}
