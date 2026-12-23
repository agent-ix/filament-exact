// SPDX-License-Identifier: AGPL-3.0-or-later
//! Unit evidence for the native Decimal operations (FR-403, TC-951): the
//! independent references bound to the owner route (Behavior 38), the
//! `bits(10^k)` formation, the gcd and the wide product.
use ix_trace_rs::trace;

use super::operations::{
    order_values, power_of_ten_bits, LOG2_10_FRACTION, LOG2_10_LOWER, LOG2_10_UPPER,
};
use super::reference::{
    decide, euclid_gcd, native_decision, order_ref, ref_op, ref_type, Decision, RefLoss,
};
use super::*;
use crate::bounds::{Bounds, ValueLimits};
use crate::decimal::{
    evaluate_decimal, power_of_ten_bits as owner_bits, DecimalLoss, DecimalOperation,
    DecimalRepresentation, DecimalResult,
};
use crate::native_fraction::{gcd256, gcd_steps_128};
use crate::outcome::{Outcome, Refusal, Undefined};

fn big(value: u128) -> Integer {
    Integer::from((value >> 64) as u64)
        .shifted_left(64)
        .add(&Integer::from(value as u64))
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// A coefficient near the edges the grounds care about.
    fn coefficient(&mut self) -> i128 {
        let wide = (i128::from(self.next()) << 64) | i128::from(self.next());
        let shift = self.next() % 128;
        let sign = if self.next().is_multiple_of(2) { 1 } else { -1 };
        let nudge = i128::from(self.next() % 5) - 2;
        match self.next() % 8 {
            0 => nudge,
            1 => sign * (10_i128.pow((self.next() % 39) as u32)).saturating_add(nudge),
            2 => sign * (1_i128 << (shift % 127)).saturating_add(nudge),
            3 => i128::MAX.saturating_add(nudge),
            4 => i128::MIN.saturating_add(nudge),
            5 => sign * i128::from(self.next() % 1000),
            _ => wide >> shift,
        }
    }

    fn scale(&mut self) -> u32 {
        match self.next() % 8 {
            0 => 0,
            1 => (self.next() % 6) as u32,
            2 => 38,
            3 => 39,
            4 => (self.next() % 90) as u32,
            5 => u32::MAX,
            6 => u32::MAX - (self.next() % 3) as u32,
            _ => self.next() as u32,
        }
    }
}

const MODES: [RoundingMode; 6] = RoundingMode::ALL;
const BOUNDS: [(i128, i128); 7] = [
    (0, 100),
    (-100, 100),
    (0, 1),
    (i128::MIN, i128::MAX),
    (-(1 << 126), 1 << 126),
    (0, 10_i128.pow(38)),
    (i128::MIN, 0),
];
const SCALE_RANGES: [(u32, u32); 7] = [(0, 0), (0, 2), (0, 3), (0, 38), (38, 38), (0, 100), (0, 1)];

fn owner_decimal(pair: (i128, u32)) -> Decimal {
    Decimal::new(Integer::from(pair.0), pair.1)
}

fn bounded() -> ValueLimits {
    ValueLimits {
        integer_bits: 100_000,
        decimal_digits: 100_000,
        // Admits every scale distance two `u32` scales can produce, so the
        // owner is compared on arithmetic and not on this bound.
        scale_expansion: 2 * u64::from(u32::MAX),
        text_input_bytes: u64::MAX,
        text_scalars: u64::MAX,
        normalized_scalars: u64::MAX,
        unit_edges: u64::MAX,
        value_occurrences: u64::MAX,
    }
}

fn owner_outcome(ty: &NativeDecimalType, op: NativeDecimalOperation) -> Outcome<DecimalResult> {
    let target = ty.to_decimal_type_fixture();
    let operands = match op {
        NativeDecimalOperation::Add(a, b)
        | NativeDecimalOperation::Subtract(a, b)
        | NativeDecimalOperation::Multiply(a, b)
        | NativeDecimalOperation::Divide(a, b) => {
            (a.to_decimal_fixture(), Some(b.to_decimal_fixture()))
        }
        NativeDecimalOperation::Negate(a) | NativeDecimalOperation::Round(a) => {
            (a.to_decimal_fixture(), None)
        }
    };
    let (first, second) = (&operands.0, operands.1.as_ref());
    let operation = match (op, second) {
        (NativeDecimalOperation::Add(..), Some(b)) => DecimalOperation::Add(first, b),
        (NativeDecimalOperation::Subtract(..), Some(b)) => DecimalOperation::Subtract(first, b),
        (NativeDecimalOperation::Multiply(..), Some(b)) => DecimalOperation::Multiply(first, b),
        (NativeDecimalOperation::Divide(..), Some(b)) => DecimalOperation::Divide(first, b),
        (NativeDecimalOperation::Negate(_), _) => DecimalOperation::Negate(first),
        _ => DecimalOperation::Round(first),
    };
    evaluate_decimal(
        operation,
        &target,
        &mut Bounds::new(bounded(), crate::Cancel::new()),
        &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
    )
}

fn owner_loss(loss: RefLoss, scale: u32) -> DecimalLoss {
    DecimalLoss::from_factored(
        (Integer::from(loss.numerator), Integer::from(loss.cofactor)),
        (loss.twos, loss.fives),
        DecimalRepresentation::new(Integer::from(loss.rounded), scale),
        loss.mode,
    )
}

const CLASSES: [&str; 6] = [
    "completed without a rounding step",
    "completed with a rounding step",
    "exact refusal",
    "domain refusal",
    "zero divisor",
    "capacity refusal",
];

/// The outcome class of the reference decision, indexing [`CLASSES`].
fn class_of(ty: &NativeDecimalType, op: NativeDecimalOperation) -> usize {
    match decide(ref_type(ty), ref_op(op)) {
        Decision::Completed { loss: None, .. } => 0,
        Decision::Completed { loss: Some(_), .. } => 1,
        Decision::Inexact => 2,
        Decision::OutOfDomain => 3,
        Decision::DivisionByZero => 4,
        Decision::Capacity(_) => 5,
    }
}

/// Every outcome class was reached, so a mutant that makes a branch
/// unreachable fails here and not only on an aggregate count.
fn assert_every_class_reached(counts: &[u32; 6]) {
    for (name, count) in CLASSES.iter().zip(counts) {
        assert!(*count > 0, "{name} was never reached: {counts:?}");
    }
}

/// The reference, the native path and the owner route agree on one case.
fn bind(ty: &NativeDecimalType, op: NativeDecimalOperation) -> bool {
    let reference = decide(ref_type(ty), ref_op(op));
    assert_eq!(native_decision(ty, op), reference, "{ty:?} {op:?}");
    if matches!(reference, Decision::Capacity(_)) {
        return false;
    }
    let owner = owner_outcome(ty, op);
    match reference {
        Decision::Capacity(_) => unreachable!("handled above"),
        Decision::DivisionByZero => {
            assert_eq!(
                owner,
                Outcome::Stopped(crate::Stop::Semantic(crate::SemanticStop::Undefined(
                    Undefined::DivisionByZero
                )))
            );
        }
        Decision::Inexact => {
            assert_eq!(
                owner,
                Outcome::Stopped(crate::Stop::Semantic(crate::SemanticStop::Refused(
                    ty.to_decimal_type_fixture().inexact()
                )))
            );
        }
        Decision::OutOfDomain => {
            assert!(matches!(
                owner,
                Outcome::Stopped(crate::Stop::Semantic(crate::SemanticStop::Refused(
                    Refusal::DecimalOutOfDomain { .. }
                )))
            ));
        }
        Decision::Completed {
            retained,
            scale,
            loss,
        } => {
            let expected = DecimalResult::from_parts(
                Decimal::new(Integer::from(retained), scale),
                loss.map(|loss| owner_loss(loss, scale)),
            );
            assert_eq!(owner, Outcome::Completed(expected), "{ty:?} {op:?}");
        }
    }
    true
}

fn operations(a: (i128, u32), b: (i128, u32)) -> [NativeDecimalOperation; 6] {
    let (x, y) = (
        NativeDecimal::from_retained(a.0, a.1),
        NativeDecimal::from_retained(b.0, b.1),
    );
    [
        NativeDecimalOperation::Add(x, y),
        NativeDecimalOperation::Subtract(x, y),
        NativeDecimalOperation::Multiply(x, y),
        NativeDecimalOperation::Divide(x, y),
        NativeDecimalOperation::Negate(x),
        NativeDecimalOperation::Round(x),
    ]
}

#[test]
#[trace("FR-359-AC-1")]
fn the_owner_refuses_a_scale_distance_above_the_limit() {
    let zero = owner_decimal((0, 0));
    let tiny = owner_decimal((1, u32::MAX));
    let ty = NativeDecimalType {
        lower: 0,
        upper: 100,
        min_scale: 0,
        max_scale: 0,
        rounding: RoundingMode::Exact,
    };
    let limits = ValueLimits {
        scale_expansion: 4096,
        ..bounded()
    };
    let outcome = evaluate_decimal(
        DecimalOperation::Multiply(&zero, &tiny),
        &ty.to_decimal_type_fixture(),
        &Bounds::new(limits, crate::Cancel::new()),
        &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
    );
    assert_eq!(
        outcome,
        Outcome::Stopped(crate::Stop::ValueLimit {
            limit: crate::bounds::LimitKind::ScaleExpansion,
            bound: 4096,
            needed: crate::Needed::Exact(u64::from(u32::MAX)),
        })
    );
}

#[test]
#[trace("TC-951", "FR-403-AC-11", "FR-403-AC-12")]
fn the_reference_is_bound_to_the_owner_route_over_the_grid() {
    let edge = [
        (0, 0),
        (0, 39),
        (1, 0),
        (-1, 0),
        (3, 0),
        (-3, 0),
        (8, 0),
        (9, 0),
        (5, 1),
        (125, 3),
        (-125, 3),
        (1005, 1),
        (1, 2),
        (1, 38),
        (1, 39),
        (i128::MAX, 0),
        (i128::MIN, 0),
        (i128::MAX, 38),
        (i128::MAX, 39),
        (1 << 126, 0),
        ((1 << 126) - 1, 0),
        ((1 << 126) + 1, 0),
        (i128::MAX - 1, 0),
        (1, u32::MAX),
    ];
    let (mut bound, mut capacity) = (0_u32, 0_u32);
    let mut reached = [0_u32; 6];
    for (lower, upper) in BOUNDS {
        for (min_scale, max_scale) in SCALE_RANGES {
            for mode in MODES {
                let ty = NativeDecimalType::new(
                    lower,
                    upper,
                    u64::from(min_scale),
                    u64::from(max_scale),
                    mode,
                )
                .unwrap();
                for a in edge {
                    for b in edge {
                        for op in operations(a, b) {
                            reached[class_of(&ty, op)] += 1;
                            if bind(&ty, op) {
                                bound += 1;
                            } else {
                                capacity += 1;
                            }
                        }
                    }
                }
            }
        }
    }
    assert!(bound > 20_000 && capacity > 5_000, "{bound} {capacity}");
    assert_every_class_reached(&reached);
}

#[test]
#[trace("TC-951", "FR-403-AC-11", "FR-403-AC-12")]
fn the_reference_is_bound_to_the_owner_route_over_random_operands() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut bound = 0_u32;
    let mut reached = [0_u32; 6];
    for round in 0..60_000_u32 {
        let (lower, upper) = BOUNDS[(rng.next() % BOUNDS.len() as u64) as usize];
        let (min_scale, max_scale) =
            SCALE_RANGES[(rng.next() % SCALE_RANGES.len() as u64) as usize];
        let mode = MODES[(rng.next() % 6) as usize];
        let ty = NativeDecimalType::new(
            lower,
            upper,
            u64::from(min_scale),
            u64::from(max_scale),
            mode,
        )
        .unwrap();
        let (a, b) = (
            (rng.coefficient(), rng.scale()),
            (rng.coefficient(), rng.scale()),
        );
        let op = operations(a, b)[(round % 6) as usize];
        reached[class_of(&ty, op)] += 1;
        if bind(&ty, op) {
            bound += 1;
        }
        let (x, y) = (
            NativeDecimal::from_retained(a.0, a.1),
            NativeDecimal::from_retained(b.0, b.1),
        );
        let expected = owner_decimal(a).compare(&owner_decimal(b));
        assert_eq!(order_values(x, y), expected, "{a:?} {b:?}");
        assert_eq!(order_ref(a, b), expected, "{a:?} {b:?}");
    }
    assert!(bound > 5_000, "{bound}");
    assert_every_class_reached(&reached);
}

const KNOWN_BITS: [(u32, u64); 8] = [
    (1, 4),
    (2, 7),
    (3, 10),
    (38, 127),
    (39, 130),
    (2_147_483_647, 7_133_786_261),
    (2_147_483_648, 7_133_786_264),
    (4_294_967_294, 14_267_572_521),
];

#[test]
#[trace("TC-951", "FR-403-AC-9")]
fn bits_of_a_power_of_ten_is_exact_over_the_shift_range() {
    for shift in 0..=200_u32 {
        assert_eq!(
            Integer::from(power_of_ten_bits(shift)),
            owner_bits(u64::from(shift)),
            "k = {shift}"
        );
    }
    for shift in [
        1_u32 << 31,
        (1 << 31) - 1,
        u32::MAX - 1,
        u32::MAX,
        1_000_000,
        123_456_789,
    ] {
        assert_eq!(
            Integer::from(power_of_ten_bits(shift)),
            owner_bits(u64::from(shift)),
            "k = {shift}"
        );
    }
    for (shift, bits) in KNOWN_BITS {
        assert_eq!(power_of_ten_bits(shift), bits, "k = {shift}");
    }
    assert_eq!(power_of_ten_bits(u32::MAX), 14_267_572_524);
    // a table clamped at 38 or 39 is wrong at 2^32 - 1
    assert_ne!(power_of_ten_bits(u32::MAX), 130);
}

/// The simplest fraction strictly between `a/b` and `c/d` (`0 < a/b < c/d`,
/// `a/b` not an integer), by continued fractions.
fn simplest_between(a: u128, b: u128, c: u128, d: u128) -> (u128, u128) {
    let whole = a / b;
    if (whole + 1) * d < c {
        return (whole + 1, 1);
    }
    assert!(!a.is_multiple_of(b), "the lower end is not an integer");
    let (p, q) = simplest_between(d, c - whole * d, b, a - whole * b);
    (whole * p + q, p)
}

#[test]
#[trace("TC-951", "FR-403-AC-9")]
fn the_log2_ten_approximations_share_a_floor_over_every_u32() {
    assert!((67..=94).contains(&LOG2_10_FRACTION));
    assert_eq!(LOG2_10_UPPER, LOG2_10_LOWER + 1);
    // floor(k L / 2^F) differs from floor(k (L+1) / 2^F) exactly when an
    // integer m has kL/2^F < m <= k(L+1)/2^F, that is, when the fraction m/k
    // lies in (L/2^F, (L+1)/2^F]. Any such fraction has a reduced
    // denominator of at most k, so the approximations share a floor for every
    // k up to u32::MAX when the least denominator in that interval exceeds
    // u32::MAX. The upper end is not the simplest fraction (its denominator is
    // a power of two far above the bound), so the open interval decides.
    let (low_n, high_n, scale) = (LOG2_10_LOWER, LOG2_10_UPPER, 1_u128 << LOG2_10_FRACTION);
    let (numerator, denominator) = simplest_between(low_n, scale, high_n, scale);
    // p x 2^F - L x q lies in (0, q) exactly when p/q is in (L/2^F, (L+1)/2^F);
    // the products exceed 128 bits but their difference is small, so the
    // wrapping difference is exact.
    let offset = (numerator.wrapping_mul(scale)).wrapping_sub(low_n.wrapping_mul(denominator));
    assert!(
        offset > 0 && offset < denominator,
        "the simplest fraction lies in the interval"
    );
    assert_eq!(denominator, 23_062_019_849_360);
    assert!(denominator > u128::from(u32::MAX));
    assert!(u128::from(u32::MAX) * LOG2_10_UPPER < u128::MAX);
}

#[test]
#[trace("TC-951", "FR-403-AC-8")]
fn digit_and_bit_counts_are_exact() {
    use super::operations::{bits_of, digits_of};
    assert_eq!((bits_of(0), digits_of(0)), (1, 1));
    for exponent in 0..=38_u32 {
        let power = 10_u128.pow(exponent);
        assert_eq!(digits_of(power), u64::from(exponent) + 1);
        if exponent > 0 {
            assert_eq!(digits_of(power - 1), u64::from(exponent));
        }
        assert_eq!(digits_of(power + 1), u64::from(exponent) + 1);
    }
    assert_eq!(digits_of(1_u128 << 127), 39);
    assert_eq!(bits_of(1_u128 << 127), 128);
    assert_eq!(bits_of(1), 1);
    assert_eq!(bits_of(255), 8);
    assert_eq!(bits_of(256), 9);
    let mut rng = Rng(7);
    for _ in 0..20_000 {
        let value = (u128::from(rng.next()) << 64 | u128::from(rng.next())) >> (rng.next() % 128);
        assert_eq!(
            Integer::from(digits_of(value)),
            Integer::from(value.checked_ilog10().map_or(1, |l| u64::from(l) + 1))
        );
    }
}

#[test]
#[trace("TC-951", "FR-403-AC-8")]
fn the_wide_product_is_exact() {
    use super::operations::widening_mul;
    let mut rng = Rng(11);
    let mut samples = vec![0_u128, 1, u128::MAX, 1 << 127, (1 << 64) - 1, 1 << 64];
    for _ in 0..2_000 {
        samples.push(u128::from(rng.next()) << 64 | u128::from(rng.next()));
        samples.push(u128::from(rng.next()));
    }
    for window in samples.windows(2) {
        let (a, b) = (window[0], window[1]);
        let (high, low) = widening_mul(a, b);
        let product = big(high).shifted_left(128).add(&big(low));
        assert_eq!(product, big(a).mul(&big(b)), "{a} x {b}");
    }
}

#[test]
#[trace("TC-951", "FR-403-AC-5", "FR-403-AC-12")]
fn the_gcd_takes_exactly_256_steps_and_handles_a_zero_operand() {
    // 252 steps are needed here (Behavior 16): the gcd is 1.
    let (n, d) = ((1_u128 << 126) - 1, 1_u128 << 126);
    assert_eq!(gcd256(n, d), 1);
    // after 128 steps the state is (2^124 - 1, 1) with g = 1; a sequence that
    // short reads the gcd 2^124 and reduces to the wrong pair
    let (u, v, g) = gcd_steps_128((n, d, 1));
    assert_eq!((u, v, g), ((1_u128 << 124) - 1, 1, 1));
    assert_eq!(g * (u + v), 1_u128 << 124);
    assert_ne!(g * (u + v), gcd256(n, d));
    // a zero operand leaves the state unchanged
    assert_eq!(gcd256(0, 12), 12);
    assert_eq!(gcd256(12, 0), 12);
    assert_eq!(gcd256(0, 1), 1);
    // halving an even operand while the other is zero would reach gcd 3
    assert_ne!(gcd256(0, 12), 3);
    assert_eq!(gcd256(1 << 127, 1 << 127), 1 << 127);
    assert_eq!(gcd256(1 << 127, 3), 1);
    let mut rng = Rng(99);
    for _ in 0..20_000 {
        let shift_a = rng.next() % 128;
        let shift_b = rng.next() % 128;
        let a = (u128::from(rng.next()) << 64 | u128::from(rng.next())) >> shift_a;
        let b = (u128::from(rng.next()) << 64 | u128::from(rng.next())) >> shift_b;
        if a == 0 && b == 0 {
            continue;
        }
        assert_eq!(gcd256(a, b), euclid_gcd(a, b), "{a} {b}");
    }
}

#[test]
#[trace("TC-951", "FR-403-AC-11")]
fn the_reference_rejects_wrong_decisions() {
    // Controls: the reference distinguishes the mutants of TC-951.
    let ty = NativeDecimalType::new(0, 100, 0, 2, RoundingMode::Exact).unwrap();
    let five = NativeDecimal::from_retained(5, 1);
    let add = decide(
        ref_type(&ty),
        ref_op(NativeDecimalOperation::Add(five, five)),
    );
    assert_eq!(
        add,
        Decision::Completed {
            retained: 100,
            scale: 2,
            loss: None
        }
    );
    assert_ne!(
        add,
        Decision::Completed {
            retained: 1,
            scale: 0,
            loss: None
        }
    );
    let nearest = NativeDecimalType::new(0, 1, 0, 0, RoundingMode::NearestEven).unwrap();
    let a = NativeDecimal::from_retained(1 << 126, 0);
    let b = NativeDecimal::from_retained((1 << 126) + 1, 0);
    assert_eq!(
        decide(
            ref_type(&nearest),
            ref_op(NativeDecimalOperation::Divide(a, b))
        ),
        Decision::Capacity(NativeDecimalCapacityQuantity::DoubledRemainder)
    );
}

/// `bits(10^k) = floor(k x log2(10)) + 1`, written apart from the kernel with
/// `log2(10)` bracketed above by the fixed-point constant `L + 1` over `2^90`.
fn ten_power_bits_reference(shift: u32) -> u64 {
    const UPPER: u128 = 4_112_347_796_288_069_798_443_794_288;
    ((u128::from(shift) * UPPER) >> 90) as u64 + 1
}

/// Every one of the 2^32 shifts, not a sample: the lower and upper
/// approximations share a floor, the product fits, and the kernel's
/// `bits(10^k)` equals the reference.
#[test]
#[trace("TC-951", "FR-403-AC-9", "FR-403-AC-14")]
fn bits_of_a_power_of_ten_matches_the_reference_for_every_u32_shift() {
    const THREADS: u64 = 16;
    const CHUNK: u64 = (1_u64 << 32) / THREADS;
    std::thread::scope(|scope| {
        for thread in 0..THREADS {
            scope.spawn(move || {
                for shift in thread * CHUNK..(thread + 1) * CHUNK {
                    let shift = shift as u32;
                    let k = u128::from(shift);
                    let lower = (k * LOG2_10_LOWER) >> LOG2_10_FRACTION;
                    let upper = (k * LOG2_10_UPPER) >> LOG2_10_FRACTION;
                    assert_eq!(lower, upper, "k = {shift}");
                    assert_eq!(
                        power_of_ten_bits(shift),
                        ten_power_bits_reference(shift),
                        "k = {shift}"
                    );
                    assert_eq!(
                        u128::from(power_of_ten_bits(shift)),
                        lower + 1,
                        "k = {shift}"
                    );
                }
            });
        }
    });
}

/// The constant `L` is `floor(log2(10) x 2^90)`: exact integer arithmetic on
/// 40 published decimal places of `log2(10)`, with both ends of that decimal
/// interval giving the same integer part, so the interval holds no integer
/// boundary. A constant one unit low or high fails here by name, which the
/// shift-by-shift test cannot see (the scheme absorbs a unit).
#[test]
#[trace("TC-951", "FR-403-AC-9", "FR-403-AC-14")]
fn the_log2_ten_constant_is_the_floor_of_the_true_value() {
    use num_bigint::BigUint;
    let digits = BigUint::parse_bytes(b"33219280948873623478703194294893901758648", 10).unwrap();
    // log2(10) = 3.3219280948873623478703194294893901758648..., truncated to
    // 40 decimal places: the true value lies in [digits, digits + 1) / 10^40.
    let scale = BigUint::from(10_u8).pow(40);
    let two_pow = BigUint::from(1_u8) << LOG2_10_FRACTION;
    let low = (&digits * &two_pow) / &scale;
    let high = ((&digits + 1_u8) * &two_pow) / &scale;
    assert_eq!(low, high, "the decimal interval holds an integer boundary");
    assert_eq!(low, BigUint::from(LOG2_10_LOWER));
}
