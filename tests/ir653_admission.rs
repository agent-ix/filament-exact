// SPDX-License-Identifier: AGPL-3.0-or-later
//! Denied size charges precede large exact allocation requests (FR-361).
//!
//! `allocation_counter` supplies the observer outside this unsafe-free crate.
//! Total requested bytes bound every single request, so this test asserts the
//! stronger total bound in each measurement window.

use core::num::NonZeroU64;

use filament_exact::{
    divide, evaluate_decimal, evaluate_integer_arithmetic, evaluate_rational_arithmetic, modulo,
    ChargePoint, Decimal, DecimalOperation, DecimalType, DivisionMember, DivisionProfile,
    InjectedDenial, Integer, IntegerArithmetic, IntegerDomain, LimitKind, Bounds, Outcome, Rational,
    RationalArithmetic, RoundingMode, ValueLimits,
};

const LARGE_BITS: u64 = 65_536;
const DECIMAL_SHIFT: u32 = 1 << 20;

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

fn denial<T>(outcome: Outcome<T>, point: ChargePoint, kind: LimitKind, amount: Integer) {
    match outcome {
        Outcome::Incomplete(record) => {
            assert_eq!(record.charge_point, point);
            assert_eq!(record.limit_kind, kind);
            assert_eq!(record.next_charge, amount);
        }
        _ => panic!("expected a denied charge"),
    }
}

fn measure<T>(call: impl FnOnce() -> T) -> (T, u64) {
    let mut outcome = None;
    let allocations = allocation_counter::measure(|| outcome = Some(call()));
    (
        outcome.expect("measurement returned"),
        allocations.bytes_total,
    )
}

fn assert_small(total_bytes: u64, ceiling: u64) {
    assert!(
        total_bytes < ceiling,
        "{total_bytes} requested bytes, ceiling {ceiling}"
    );
}







fn decimal(value: i64, scale: u32) -> Decimal {
    Decimal::new(Integer::from(value), scale)
}

fn target(scale: u32) -> DecimalType {
    DecimalType::new(
        Integer::from(-10_i64),
        Integer::from(10_i64),
        0,
        u64::from(scale),
        RoundingMode::Exact,
    )
    .unwrap()
}







/// Trace: TC-909, FR-361-AC-7, FR-361-AC-8
#[test]
fn large_floor_quotient_completes_at_exact_operand_bit_limit_and_denies_below() {
    let dividend = Integer::one().shifted_left(LARGE_BITS - 1);
    let divisor = Integer::from(3_i64);
    let reference = Integer::from_big(dividend.as_big() / divisor.as_big());
    let mut configured = limits();
    configured.integer_bits = LARGE_BITS;
    let mut meter = Bounds::new(configured, filament_exact::Cancel::new());
    assert_eq!(
        divide(
            DivisionProfile::Floor,
            DivisionMember::Quotient,
            &dividend,
            &divisor,
            &IntegerDomain::Mathematical,
            &mut meter
        )
        .completed(),
        Some(reference)
    );
    
    configured.integer_bits = LARGE_BITS - 1;
    let mut meter = Bounds::new(configured, filament_exact::Cancel::new());
    let (outcome, bytes) = measure(|| {
        divide(
            DivisionProfile::Floor,
            DivisionMember::Quotient,
            &dividend,
            &divisor,
            &IntegerDomain::Mathematical,
            &mut meter,
        )
    });
    let Outcome::Incomplete(stop) = outcome else {
        panic!("operand charge must stop")
    };
    
    
    assert_small(bytes, (LARGE_BITS / 8) / 8);
}

/// Trace: TC-909, FR-361-AC-9
#[test]
fn huge_decimal_target_denies_retain_before_power_allocation() {
    let (left, right) = (decimal(1, 0), decimal(1, 0));
    let target = DecimalType::new(
        Integer::from(0_i64),
        Integer::from(1_i64),
        0,
        u64::from(DECIMAL_SHIFT),
        RoundingMode::Exact,
    )
    .unwrap();
    let mut configured = limits();
    configured.decimal_digits = u64::from(DECIMAL_SHIFT);
    let mut meter = Bounds::new(configured, filament_exact::Cancel::new());
    let (outcome, bytes) = measure(|| {
        evaluate_decimal(DecimalOperation::Multiply(&left, &right), &target, &mut meter, &filament_exact::StorageBudget::new(filament_exact::StorageClass::Workspace, 1 << 30))
    });
    let Outcome::Incomplete(stop) = outcome else {
        panic!("result retention must stop")
    };
    
    
    
    assert_small(bytes, 4096);
}
