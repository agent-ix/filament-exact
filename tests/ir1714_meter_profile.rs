// SPDX-License-Identifier: AGPL-3.0-or-later
//! Focused integration checks for the opt-in meter timing sidecar.
#![cfg(feature = "meter-profile")]

use core::sync::atomic::{AtomicU64, Ordering};
use filament_exact::{
    charge_native_integer_schedule, Cancel, CancelCause, Charge, ChargePoint, IdentityCopyError,
    Integer, LimitKind, Meter, MeterProfileScope, NativeIntegerSchedule, ScalarLimits,
};
use ix_trace_rs::trace;

static CLOCK_VALUE: AtomicU64 = AtomicU64::new(0);
static CLOCK_STEP: AtomicU64 = AtomicU64::new(7);
static CLOCK_CALLS: AtomicU64 = AtomicU64::new(0);
static CLOCK_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
static SEQUENCE_INDEX: AtomicU64 = AtomicU64::new(0);

fn fake_clock() -> u64 {
    CLOCK_CALLS.fetch_add(1, Ordering::Relaxed);
    CLOCK_VALUE.fetch_add(CLOCK_STEP.load(Ordering::Relaxed), Ordering::Relaxed)
}

fn regressing_clock() -> u64 {
    match SEQUENCE_INDEX.fetch_add(1, Ordering::Relaxed) {
        0 => 100,
        1 => 110,
        2 => 1,
        _ => 11,
    }
}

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
        projection_bytes: u64::MAX,
        work_units: u64::MAX,
        result_units: u64::MAX,
    }
}

#[trace("TC-969", "FR-421-AC-1", "FR-421-AC-2", "FR-421-AC-3")]
#[test]
fn meter_profile_observes_each_charge_route_once_by_scope() {
    let _guard = CLOCK_LOCK.lock().expect("clock lock is not poisoned");
    CLOCK_VALUE.store(0, Ordering::Relaxed);
    CLOCK_STEP.store(7, Ordering::Relaxed);
    CLOCK_CALLS.store(0, Ordering::Relaxed);

    let mut meter = Meter::new(limits());
    let mut ordinary = Meter::new(limits());
    meter.enable_charge_capture(32, 64);
    ordinary.enable_charge_capture(32, 64);
    meter
        .charge(Charge::new(ChargePoint::FunctionCall))
        .expect("inactive profiling leaves charging available");
    ordinary
        .charge(Charge::new(ChargePoint::FunctionCall))
        .expect("ordinary charge is admitted");
    assert_eq!(CLOCK_CALLS.load(Ordering::Relaxed), 0);

    meter.enable_charge_profile(fake_clock);
    meter
        .charge(Charge::new(ChargePoint::FunctionCall))
        .expect("common charge is admitted");
    ordinary
        .charge(Charge::new(ChargePoint::FunctionCall))
        .expect("ordinary common charge is admitted");
    let general_charge = Charge::new(ChargePoint::FunctionCall)
        .exact_size(LimitKind::IntegerBits, Integer::from(1_u64))
        .exact_size(LimitKind::DecimalDigits, Integer::from(2_u64))
        .exact_size(LimitKind::ScaleExpansion, Integer::from(3_u64));
    meter
        .charge(general_charge.clone())
        .expect("general charge is admitted");
    ordinary
        .charge(general_charge)
        .expect("ordinary general charge is admitted");
    meter
        .charge_plan(&Integer::one())
        .expect("planned charge is admitted");
    ordinary
        .charge_plan(&Integer::one())
        .expect("ordinary planned charge is admitted");

    let entry_profile = meter
        .take_charge_profile()
        .expect("profiling interval is available");
    assert!(entry_profile.complete);
    assert_eq!(entry_profile.entry_charges, 3);
    assert_eq!(entry_profile.entry_elapsed_ticks, 21);

    meter.set_charge_profile_scope(MeterProfileScope::Shim);
    assert!(matches!(
        charge_native_integer_schedule(NativeIntegerSchedule::Equality, &mut meter),
        filament_exact::Outcome::Completed(())
    ));
    assert!(matches!(
        charge_native_integer_schedule(NativeIntegerSchedule::Equality, &mut ordinary),
        filament_exact::Outcome::Completed(())
    ));

    assert_eq!(CLOCK_CALLS.load(Ordering::Relaxed), 14);
    let profile = meter
        .disable_charge_profile()
        .expect("profiling was active");
    assert!(profile.complete);
    assert_eq!(profile.entry_charges, 0);
    assert_eq!(profile.entry_elapsed_ticks, 0);
    assert_eq!(profile.shim_charges, 4);
    assert_eq!(profile.shim_elapsed_ticks, 28);
    assert_eq!(meter.admission_count(), ordinary.admission_count());
    for kind in LimitKind::ALL {
        assert_eq!(meter.consumed(kind), ordinary.consumed(kind), "{kind:?}");
    }
    assert_eq!(
        meter
            .disable_charge_capture()
            .expect("profiled meter capture was active")
            .expect("profiled capture was complete"),
        ordinary
            .disable_charge_capture()
            .expect("ordinary meter capture was active")
            .expect("ordinary capture was complete")
    );
}

#[trace("TC-969", "FR-421-AC-1", "FR-421-AC-2", "FR-421-AC-3")]
#[test]
fn meter_profile_counts_refusal_and_rejects_clock_regressions() {
    let _guard = CLOCK_LOCK.lock().expect("clock lock is not poisoned");
    CLOCK_VALUE.store(0, Ordering::Relaxed);
    CLOCK_STEP.store(7, Ordering::Relaxed);
    CLOCK_CALLS.store(0, Ordering::Relaxed);
    let mut denied_limits = limits();
    denied_limits.work_units = 0;
    let mut meter = Meter::new(denied_limits);
    let mut ordinary = Meter::new(denied_limits);
    meter.enable_charge_profile(fake_clock);
    let refusal = meter
        .charge(Charge::new(ChargePoint::FunctionCall))
        .expect_err("zero work budget refuses the charge");
    let ordinary_refusal = ordinary
        .charge(Charge::new(ChargePoint::FunctionCall))
        .expect_err("ordinary meter refuses the same charge");
    assert_eq!(refusal, ordinary_refusal);
    assert_eq!(refusal.limit_kind, LimitKind::WorkUnits);
    assert_eq!(CLOCK_CALLS.load(Ordering::Relaxed), 2);

    SEQUENCE_INDEX.store(0, Ordering::Relaxed);
    let mut regressing = Meter::new(limits());
    regressing.enable_charge_profile(regressing_clock);
    regressing
        .charge(Charge::new(ChargePoint::FunctionCall))
        .expect("the charge is admitted");
    regressing
        .charge(Charge::new(ChargePoint::FunctionCall))
        .expect("the next charge is admitted");
    let profile = regressing
        .disable_charge_profile()
        .expect("profiling was active");
    assert!(!profile.complete);
    assert_eq!(profile.clock_regressions, 1);
    assert_eq!(profile.entry_charges, 2);
    assert_eq!(profile.entry_elapsed_ticks, 20);

    CLOCK_VALUE.store(0, Ordering::Relaxed);
    CLOCK_STEP.store(7, Ordering::Relaxed);
    let mut native_scope = Meter::new(limits());
    native_scope.enable_charge_profile(fake_clock);
    native_scope.set_charge_profile_scope(MeterProfileScope::Native);
    native_scope
        .charge(Charge::new(ChargePoint::FunctionCall))
        .expect("the charge is admitted");
    let profile = native_scope
        .disable_charge_profile()
        .expect("profiling was active");
    assert!(!profile.complete);
    assert_eq!(profile.native_charges, 1);
    assert_eq!(profile.native_elapsed_ticks, 7);

    CLOCK_VALUE.store(0, Ordering::Relaxed);
    CLOCK_STEP.store(7, Ordering::Relaxed);
    let mut fast_path = Meter::new(limits());
    #[cfg(not(feature = "test-support"))]
    assert!(fast_path.cell_mut().is_some());
    #[cfg(feature = "test-support")]
    assert!(fast_path.cell_mut().is_none());
    fast_path.enable_charge_profile(fake_clock);
    assert!(fast_path.cell_mut().is_none());
    fast_path
        .charge(Charge::new(ChargePoint::FunctionCall))
        .expect("profiled fast-path charge is admitted");
    let profile = fast_path
        .disable_charge_profile()
        .expect("profiling was active");
    assert!(profile.complete);
    assert_eq!(profile.entry_charges, 1);
    assert_eq!(profile.entry_elapsed_ticks, 7);
}

#[trace("TC-969", "FR-421-AC-1", "FR-421-AC-2")]
#[test]
fn meter_profile_matches_funding_refusal_and_cancellation() {
    let _guard = CLOCK_LOCK.lock().expect("clock lock is not poisoned");
    CLOCK_VALUE.store(0, Ordering::Relaxed);
    CLOCK_STEP.store(7, Ordering::Relaxed);
    CLOCK_CALLS.store(0, Ordering::Relaxed);

    let mut profiled = Meter::new(limits());
    let mut ordinary = Meter::new(limits());
    profiled.enable_charge_profile(fake_clock);
    let mut profiled_calls = 0;
    let mut ordinary_calls = 0;
    let profiled_error = profiled
        .charge_with_funding(Charge::new(ChargePoint::FunctionCall), &mut |_| {
            profiled_calls += 1;
            Err::<(), _>(17_u8)
        })
        .expect_err("funding refusal remains the original error");
    let ordinary_error = ordinary
        .charge_with_funding(Charge::new(ChargePoint::FunctionCall), &mut |_| {
            ordinary_calls += 1;
            Err::<(), _>(17_u8)
        })
        .expect_err("ordinary funding refusal remains the original error");
    assert_eq!(profiled_error, ordinary_error);
    assert_eq!(profiled_error, IdentityCopyError::Policy(17));
    assert_eq!(profiled_calls, 1);
    assert_eq!(ordinary_calls, 1);
    assert_eq!(profiled.admission_count(), ordinary.admission_count());
    assert_eq!(CLOCK_CALLS.load(Ordering::Relaxed), 2);
    let profile = profiled
        .disable_charge_profile()
        .expect("profiling was active");
    assert_eq!(profile.entry_charges, 1);
    assert_eq!(profile.entry_elapsed_ticks, 7);

    let profiled_cancel = Cancel::new();
    profiled_cancel.cancel(CancelCause::Requested);
    let ordinary_cancel = Cancel::new();
    ordinary_cancel.cancel(CancelCause::Requested);
    let mut profiled = Meter::new(limits()).with_cancel(profiled_cancel);
    let mut ordinary = Meter::new(limits()).with_cancel(ordinary_cancel);
    profiled.enable_charge_profile(fake_clock);
    let profiled_refusal = profiled
        .charge(Charge::new(ChargePoint::FunctionCall))
        .expect_err("cancelled meter refuses the charge");
    let ordinary_refusal = ordinary
        .charge(Charge::new(ChargePoint::FunctionCall))
        .expect_err("ordinary cancelled meter refuses the charge");
    assert_eq!(profiled_refusal, ordinary_refusal);
    assert_eq!(profiled.admission_count(), ordinary.admission_count());
    assert_eq!(CLOCK_CALLS.load(Ordering::Relaxed), 4);
    let profile = profiled
        .disable_charge_profile()
        .expect("profiling was active");
    assert_eq!(profile.entry_charges, 1);
    assert_eq!(profile.entry_elapsed_ticks, 7);
}
