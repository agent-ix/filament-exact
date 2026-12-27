// SPDX-License-Identifier: AGPL-3.0-or-later
//! The native float carrier against the shipped `evaluate_ieee` and
//! `compare_ieee` and independent literals (FR-405, TC-953).
use filament_exact::{
    compare_ieee, compare_native_float, evaluate_ieee, evaluate_native_float, Bounds, Cancel,
    CancelCause, IeeeComparison, IeeeFlag, IeeeFlags, IeeeOperation, IeeeValue, IeeeWidth,
    IllTyped, IllTypedCause, LimitKind, NativeFloat, NativeFloatOperation, NativeFloatRefusal,
    NativeFloatResult, Needed, Outcome, Refusal, RoundingMode, Stop, ValueLimits,
};
use ix_trace_rs::trace;
use std::{fmt::Debug, hint::black_box, prelude::v1::*};

// ---- helpers -------------------------------------------------------------------

fn limits(value: u64) -> ValueLimits {
    ValueLimits {
        integer_bits: value,
        decimal_digits: value,
        scale_expansion: value,
        text_input_bytes: value,
        text_scalars: value,
        normalized_scalars: value,
        unit_edges: value,
        value_occurrences: value,
    }
}

fn generous() -> Bounds {
    Bounds::new(limits(u64::MAX), Cancel::new())
}

const WIDTHS: [IeeeWidth; 2] = [IeeeWidth::Binary32, IeeeWidth::Binary64];

fn nf(width: IeeeWidth, bits: u64) -> NativeFloat {
    NativeFloat::new(width, bits).expect("pattern fits the width")
}

fn sign_bit(width: IeeeWidth) -> u64 {
    1 << (width.bits() - 1)
}

/// The boundary patterns of TC-953, as independent literals, both signs.
fn boundary(width: IeeeWidth) -> Vec<u64> {
    let positive: Vec<u64> = match width {
        IeeeWidth::Binary32 => vec![
            0x0000_0000, // zero
            0x0000_0001, // smallest subnormal
            0x007F_FFFF, // largest subnormal
            0x0080_0000, // smallest normal
            0x7F7F_FFFF, // largest finite
            0x3F80_0000, // one
            0x3F80_0001, // next above one
            0x3F7F_FFFF, // next below one
            0x7F80_0000, // infinity
            0x7FC0_0000, // quiet NaN
            0x7F80_0001, // signalling NaN
            0x7FC0_0001, // NaN with a payload
            0x4000_0000, // two
            0x4040_0000, // three
            0x3F00_0000, // one half
            0x3400_0000, // 2^-23
            0x3380_0000, // 2^-24
            0x3440_0000, // 1.5 * 2^-23
            0x4B00_0000, // 2^23
            0x4B80_0000, // 2^24
            0x7F00_0000, // 2^127
            0x0100_0000, // 2^-126 * 2
        ],
        IeeeWidth::Binary64 => vec![
            0x0000_0000_0000_0000,
            0x0000_0000_0000_0001,
            0x000F_FFFF_FFFF_FFFF,
            0x0010_0000_0000_0000,
            0x7FEF_FFFF_FFFF_FFFF,
            0x3FF0_0000_0000_0000,
            0x3FF0_0000_0000_0001,
            0x3FEF_FFFF_FFFF_FFFF,
            0x7FF0_0000_0000_0000,
            0x7FF8_0000_0000_0000,
            0x7FF0_0000_0000_0001,
            0x7FF8_0000_0000_0001,
            0x4000_0000_0000_0000,
            0x4008_0000_0000_0000,
            0x3FE0_0000_0000_0000,
            0x3CB0_0000_0000_0000, // 2^-52
            0x3CA0_0000_0000_0000, // 2^-53
            0x3CB8_0000_0000_0000, // 1.5 * 2^-52
            0x4330_0000_0000_0000, // 2^52
            0x4340_0000_0000_0000, // 2^53
            0x7FE0_0000_0000_0000, // 2^1023
            0x0020_0000_0000_0000,
        ],
    };
    let sign = sign_bit(width);
    let mut all = positive.clone();
    all.extend(positive.iter().map(|bits| bits | sign));
    all
}

/// A deterministic xorshift generator.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// A pattern biased toward the interesting regions: any bits, small and
    /// large exponents, subnormals, and neighbours of a power of two.
    fn pattern(&mut self, width: IeeeWidth) -> u64 {
        let bits = u64::from(width.bits());
        let fraction_bits = if bits == 32 { 23 } else { 52 };
        let exponent_bits = bits - 1 - fraction_bits;
        let full = if bits == 32 {
            u64::from(u32::MAX)
        } else {
            u64::MAX
        };
        let raw = self.next() & full;
        let fraction = raw & ((1 << fraction_bits) - 1);
        let sign = (self.next() & 1) << (bits - 1);
        let ones = (1_u64 << exponent_bits) - 1;
        let bias = ones >> 1;
        let exponent = match self.next() % 8 {
            0 => 0,
            1 => ones,
            2 => bias + (self.next() % 9) - 4,
            3 => 1 + self.next() % 4,
            4 => ones - 1 - self.next() % 3,
            5 => bias + self.next() % (fraction_bits + 4),
            6 => bias - self.next() % (fraction_bits + 4),
            _ => self.next() % (ones + 1),
        };
        let fraction = match self.next() % 5 {
            0 => 0,
            1 => (1 << fraction_bits) - 1,
            2 => 1,
            3 => 1 << (fraction_bits - 1),
            _ => fraction,
        };
        sign | (exponent << fraction_bits) | fraction
    }
}

fn operations(width: IeeeWidth, operands: [u64; 3]) -> Vec<NativeFloatOperation> {
    let [a, b, c] = operands.map(|bits| nf(width, bits));
    vec![
        NativeFloatOperation::Negate(a),
        NativeFloatOperation::Add(a, b),
        NativeFloatOperation::Subtract(a, b),
        NativeFloatOperation::Multiply(a, b),
        NativeFloatOperation::Divide(a, b),
        NativeFloatOperation::SquareRoot(a),
        NativeFloatOperation::FusedMultiplyAdd(a, b, c),
    ]
}

fn owner_operation(operation: NativeFloatOperation) -> IeeeOperation {
    let v = NativeFloat::to_ieee_value;
    match operation {
        NativeFloatOperation::Negate(a) => IeeeOperation::Negate(v(a)),
        NativeFloatOperation::Add(a, b) => IeeeOperation::Add(v(a), v(b)),
        NativeFloatOperation::Subtract(a, b) => IeeeOperation::Subtract(v(a), v(b)),
        NativeFloatOperation::Multiply(a, b) => IeeeOperation::Multiply(v(a), v(b)),
        NativeFloatOperation::Divide(a, b) => IeeeOperation::Divide(v(a), v(b)),
        NativeFloatOperation::SquareRoot(a) => IeeeOperation::SquareRoot(v(a)),
        NativeFloatOperation::FusedMultiplyAdd(a, b, c) => {
            IeeeOperation::FusedMultiplyAdd(v(a), v(b), v(c))
        }
    }
}

type NativeOutcome = Result<Outcome<NativeFloatResult>, IllTyped>;

fn owner_outcome(
    operation: NativeFloatOperation,
    rounding: RoundingMode,
    bounds: &Bounds,
) -> NativeOutcome {
    evaluate_ieee(
        owner_operation(operation),
        rounding,
        bounds,
        &filament_exact::StorageBudget::new(filament_exact::StorageClass::Workspace, 1 << 30),
    )
    .map(|outcome| match outcome {
        Outcome::Completed(result) => {
            assert_eq!(result.provenance().rounding(), rounding);
            assert_eq!(result.provenance().width(), result.value().width());
            Outcome::Completed(NativeFloatResult {
                value: result.value().into(),
                flags: result.flags(),
                rounding: result.provenance().rounding(),
            })
        }
        Outcome::Stopped(record) => Outcome::Stopped(record),
    })
}

fn agree(
    operation: NativeFloatOperation,
    rounding: RoundingMode,
    limits: ValueLimits,
) -> NativeOutcome {
    let native = evaluate_native_float(operation, rounding, &Bounds::new(limits, Cancel::new()));
    let owner = owner_outcome(operation, rounding, &Bounds::new(limits, Cancel::new()));
    assert_eq!(native, owner, "{operation:?} {rounding:?}");
    native
}

/// Bound each admitted scalar by its width and one value occurrence.
fn check_ieee_value_limits<T: Debug + Eq>(
    width: IeeeWidth,
    context: impl Debug,
    evaluate: impl Fn(ValueLimits) -> Result<Outcome<T>, IllTyped>,
) {
    let ample = limits(u64::MAX);
    let width_bits = u64::from(width.bits());
    let exact = ValueLimits {
        integer_bits: width_bits,
        value_occurrences: 1,
        ..ample
    };
    let expected = evaluate(ample);
    assert!(
        matches!(
            &expected,
            Ok(Outcome::Completed(_) | Outcome::Stopped(Stop::Semantic(_)))
        ),
        "{context:?}: ample limits should admit evaluation, got {expected:?}",
    );
    assert_eq!(evaluate(exact), expected, "{context:?}: exact fit");
    for (limit, size, limited) in [
        (
            LimitKind::IntegerBits,
            width_bits,
            ValueLimits {
                integer_bits: width_bits - 1,
                ..exact
            },
        ),
        (
            LimitKind::ValueOccurrences,
            1,
            ValueLimits {
                value_occurrences: 0,
                ..exact
            },
        ),
    ] {
        assert_eq!(
            evaluate(limited),
            Ok(Outcome::Stopped(Stop::ValueLimit {
                limit,
                bound: size - 1,
                needed: Needed::Exact(size)
            })),
            "{context:?}: one below the exact {limit:?} bound",
        );
    }
}

fn grid_operations(width: IeeeWidth) -> Vec<NativeFloatOperation> {
    let grid = boundary(width);
    let mut all = Vec::new();
    for &a in &grid {
        all.extend(operations(width, [a, a, a])[..1].iter().copied());
        all.push(NativeFloatOperation::SquareRoot(nf(width, a)));
        for &b in &grid {
            all.extend(operations(width, [a, b, a])[1..5].iter().copied());
        }
    }
    // Fused multiply-add over the full boundary grid in all three operands.
    for &a in &grid {
        for &b in &grid {
            for &c in &grid {
                all.push(NativeFloatOperation::FusedMultiplyAdd(
                    nf(width, a),
                    nf(width, b),
                    nf(width, c),
                ));
            }
        }
    }
    all
}

// ---- AC-1, AC-2 -----------------------------------------------------------------

fn assert_copy<T: Copy>() {}

#[test]
#[trace("TC-953", "FR-405-AC-1")]
fn carrier_is_copy_without_drop_glue_and_round_trips_the_boundary() {
    assert_copy::<NativeFloat>();
    const { assert!(!std::mem::needs_drop::<NativeFloat>()) };
    for width in WIDTHS {
        for bits in boundary(width) {
            let carried = nf(width, bits);
            assert_eq!((carried.width(), carried.bits()), (width, bits));
            let owner: IeeeValue = carried.into();
            assert_eq!((owner.width(), owner.bits()), (width, bits));
            assert_eq!(NativeFloat::from(owner), carried);
        }
    }
}

#[test]
#[trace("TC-953", "FR-405-AC-2")]
fn constructor_refuses_out_of_width_and_equality_is_structural() {
    // A constructor with no `Bounds` in its signature.
    let _: fn(IeeeWidth, u64) -> Result<NativeFloat, NativeFloatRefusal> = NativeFloat::new;
    for bits in [1_u64 << 32, u64::from(u32::MAX) + 1, u64::MAX] {
        assert_eq!(
            NativeFloat::new(IeeeWidth::Binary32, bits),
            Err(NativeFloatRefusal::OutsideCarrierDomain)
        );
    }
    assert!(NativeFloat::new(IeeeWidth::Binary32, u64::from(u32::MAX)).is_ok());
    assert!(NativeFloat::new(IeeeWidth::Binary64, u64::MAX).is_ok());
    for width in WIDTHS {
        assert_ne!(nf(width, 0), nf(width, sign_bit(width)));
        let nan = if width == IeeeWidth::Binary32 {
            0x7F80_0000
        } else {
            0x7FF0_0000_0000_0000_u64
        };
        assert_ne!(nf(width, nan | 1), nf(width, nan | 2));
    }
    assert_ne!(nf(IeeeWidth::Binary32, 0), nf(IeeeWidth::Binary64, 0));
}

// ---- AC-3 -----------------------------------------------------------------------

#[test]
#[trace("TC-953", "FR-405-AC-3")]
fn every_operation_and_comparison_runs_and_cross_width_is_ill_typed_before_observing_bounds() {
    let (a, b) = (
        nf(IeeeWidth::Binary32, 0x3F80_0000),
        nf(IeeeWidth::Binary64, 0),
    );
    let cancel = Cancel::new();
    cancel.cancel(CancelCause::Requested);
    let bounds = Bounds::new(limits(0), cancel);
    for operation in [
        NativeFloatOperation::Add(a, b),
        NativeFloatOperation::Subtract(a, b),
        NativeFloatOperation::Multiply(a, b),
        NativeFloatOperation::Divide(a, b),
        NativeFloatOperation::FusedMultiplyAdd(a, a, b),
        NativeFloatOperation::FusedMultiplyAdd(b, a, a),
    ] {
        assert_eq!(
            evaluate_native_float(operation, RoundingMode::NearestEven, &bounds),
            Err(IllTyped {
                cause: IllTypedCause::DistinctIeeeWidths
            })
        );
    }
    for comparison in IeeeComparison::ALL {
        assert_eq!(
            compare_native_float(comparison, a, b, &bounds),
            Err(IllTyped {
                cause: IllTypedCause::DistinctIeeeWidths
            }),
        );
    }
    assert_eq!(bounds.cancel().tripped(), None);
    for width in WIDTHS {
        for operation in operations(width, [0x3F80_0000, 0x4000_0000, 0x4040_0000]) {
            let mut meter = generous();
            let outcome = evaluate_native_float(operation, RoundingMode::NearestEven, &mut meter);
            assert!(
                matches!(outcome, Ok(Outcome::Completed(_))),
                "{operation:?}"
            );
        }
        for comparison in IeeeComparison::ALL {
            let mut meter = generous();
            assert!(matches!(
                compare_native_float(comparison, nf(width, 1), nf(width, 2), &mut meter),
                Ok(Outcome::Completed(_))
            ));
        }
    }
}

// ---- AC-4, AC-5: independent literals -----------------------------------------------

fn run(operation: NativeFloatOperation, rounding: RoundingMode) -> Outcome<NativeFloatResult> {
    evaluate_native_float(operation, rounding, &mut generous()).expect("typed")
}

fn done(operation: NativeFloatOperation, rounding: RoundingMode) -> (u64, Vec<IeeeFlag>) {
    match run(operation, rounding) {
        Outcome::Completed(result) => (result.value.bits(), result.flags.iter().collect()),
        other => panic!("{operation:?} {rounding:?}: {other:?}"),
    }
}

fn b32(bits: u32) -> NativeFloat {
    NativeFloat::binary32(bits)
}

fn b64(bits: u64) -> NativeFloat {
    NativeFloat::binary64(bits)
}

use RoundingMode::{NearestAway, NearestEven, TowardNegative, TowardPositive, TowardZero};

#[test]
#[trace("TC-953", "FR-405-AC-4")]
fn tie_overflow_zero_sign_and_subnormal_results_equal_independent_literals() {
    use NativeFloatOperation::{Add, Divide, Multiply};
    // 1 + 2^-24 is the tie between 0x3F800000 (even) and 0x3F800001 (odd).
    let (one, tie) = (b32(0x3F80_0000), b32(0x3380_0000));
    assert_eq!(done(Add(one, tie), NearestEven).0, 0x3F80_0000);
    assert_eq!(done(Add(one, tie), NearestAway).0, 0x3F80_0001);
    assert_eq!(done(Add(one, tie), TowardZero).0, 0x3F80_0000);
    assert_eq!(done(Add(one, tie), TowardPositive).0, 0x3F80_0001);
    assert_eq!(done(Add(one, tie), TowardNegative).0, 0x3F80_0000);
    // 1 + 1.5 * 2^-23 ties between 0x3F800001 (odd) and 0x3F800002 (even).
    let upper = b32(0x3440_0000);
    assert_eq!(done(Add(one, upper), NearestEven).0, 0x3F80_0002);
    assert_eq!(done(Add(one, upper), NearestAway).0, 0x3F80_0002);
    // One unit off the tie in each direction.
    let below = b32(0x3380_0001);
    assert_eq!(done(Add(one, below), NearestEven).0, 0x3F80_0001);
    // Overflow: the largest finite plus itself, in each mode and sign.
    let max = b32(0x7F7F_FFFF);
    let negative_max = b32(0xFF7F_FFFF);
    for (mode, positive, negative) in [
        (NearestEven, 0x7F80_0000, 0xFF80_0000),
        (NearestAway, 0x7F80_0000, 0xFF80_0000),
        (TowardZero, 0x7F7F_FFFF, 0xFF7F_FFFF),
        (TowardPositive, 0x7F80_0000, 0xFF7F_FFFF),
        (TowardNegative, 0x7F7F_FFFF, 0xFF80_0000),
    ] {
        let (bits, flags) = done(Add(max, max), mode);
        assert_eq!(bits, positive, "{mode:?}");
        assert_eq!(flags, [IeeeFlag::Overflow, IeeeFlag::Inexact]);
        assert_eq!(done(Add(negative_max, negative_max), mode).0, negative);
    }
    assert!(done(Add(max, b32(0)), NearestEven).1.is_empty());
    // The exact-zero sum is +0 except toward negative.
    let minus_one = b32(0xBF80_0000);
    for mode in [NearestEven, NearestAway, TowardZero, TowardPositive] {
        assert_eq!(done(Add(one, minus_one), mode).0, 0);
    }
    assert_eq!(done(Add(one, minus_one), TowardNegative).0, 0x8000_0000);
    // The largest subnormal plus the smallest subnormal is the smallest
    // normal, exactly, without underflow.
    let (bits, flags) = done(Add(b32(0x007F_FFFF), b32(1)), NearestEven);
    assert_eq!((bits, flags), (0x0080_0000, vec![]));
    // A product below the subnormal range underflows to the sign of zero.
    let (bits, flags) = done(Multiply(b32(1), b32(0x3F00_0000)), NearestEven);
    assert_eq!(
        (bits, flags),
        (0, vec![IeeeFlag::Underflow, IeeeFlag::Inexact])
    );
    // Binary64: the same tie.
    let (one, tie) = (b64(0x3FF0_0000_0000_0000), b64(0x3CA0_0000_0000_0000));
    assert_eq!(done(Add(one, tie), NearestEven).0, 0x3FF0_0000_0000_0000);
    assert_eq!(done(Add(one, tie), NearestAway).0, 0x3FF0_0000_0000_0001);
    // Exact refuses with only the would-be flags: 1 / 3.
    match run(
        Divide(b32(0x3F80_0000), b32(0x4040_0000)),
        RoundingMode::Exact,
    ) {
        Outcome::Stopped(filament_exact::Stop::Semantic(
            filament_exact::SemanticStop::Refused(Refusal::IeeeNotExact { target, would_be }),
        )) => {
            assert_eq!(target, IeeeWidth::Binary32);
            assert_eq!(
                would_be,
                [IeeeFlag::Inexact].into_iter().collect::<IeeeFlags>()
            );
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        done(Divide(b32(0x3F80_0000), b32(0x4040_0000)), NearestEven).0,
        0x3EAA_AAAB
    );
    assert_eq!(
        done(Divide(b32(0x3F80_0000), b32(0x4040_0000)), TowardZero).0,
        0x3EAA_AAAA
    );
}

#[test]
#[trace("TC-953", "FR-405-AC-5")]
fn flags_and_nan_results_equal_independent_literals() {
    use NativeFloatOperation::{
        Add, Divide, FusedMultiplyAdd, Multiply, Negate, SquareRoot, Subtract,
    };
    let (inf, minus_inf) = (b32(0x7F80_0000), b32(0xFF80_0000));
    let (zero, one) = (b32(0), b32(0x3F80_0000));
    assert_eq!(
        done(Subtract(inf, inf), NearestEven),
        (0x7FC0_0000, vec![IeeeFlag::Invalid])
    );
    assert_eq!(
        done(Add(inf, minus_inf), NearestEven),
        (0x7FC0_0000, vec![IeeeFlag::Invalid])
    );
    assert_eq!(
        done(Multiply(inf, zero), NearestEven),
        (0x7FC0_0000, vec![IeeeFlag::Invalid])
    );
    assert_eq!(
        done(Divide(zero, zero), NearestEven),
        (0x7FC0_0000, vec![IeeeFlag::Invalid])
    );
    assert_eq!(
        done(Divide(one, zero), NearestEven),
        (0x7F80_0000, vec![IeeeFlag::DivideByZero])
    );
    assert_eq!(
        done(Divide(b32(0xBF80_0000), zero), NearestEven).0,
        0xFF80_0000
    );
    assert_eq!(
        done(SquareRoot(b32(0xBF80_0000)), NearestEven),
        (0x7FC0_0000, vec![IeeeFlag::Invalid])
    );
    assert_eq!(
        done(SquareRoot(b32(0x8000_0000)), NearestEven),
        (0x8000_0000, vec![])
    );
    assert_eq!(
        done(SquareRoot(b32(0x4080_0000)), NearestEven),
        (0x4000_0000, vec![])
    );
    assert_eq!(
        done(SquareRoot(b32(0x4000_0000)), NearestEven),
        (0x3FB5_04F3, vec![IeeeFlag::Inexact])
    );
    // A signalling NaN is quieted with its payload and raises invalid; a
    // quiet NaN raises nothing; the leftmost NaN decides.
    assert_eq!(
        done(Add(b32(0x7F80_0001), one), NearestEven),
        (0x7FC0_0001, vec![IeeeFlag::Invalid])
    );
    assert_eq!(
        done(Add(b32(0xFFC0_0005), one), NearestEven),
        (0xFFC0_0005, vec![])
    );
    assert_eq!(
        done(Add(b32(0x7FC0_0002), b32(0x7F80_0003)), NearestEven),
        (0x7FC0_0002, vec![IeeeFlag::Invalid])
    );
    // Negation is bitwise, raises no flag and keeps a signalling NaN as is.
    assert_eq!(
        done(Negate(b32(0x7F80_0001)), NearestEven),
        (0xFF80_0001, vec![])
    );
    assert_eq!(done(Negate(zero), NearestEven), (0x8000_0000, vec![]));
    // An exact subnormal sum raises nothing.
    assert!(done(Add(b32(1), b32(1)), NearestEven).1.is_empty());
    // Fused multiply-add rounds once: (1 + 2^-23)^2 - (1 + 2^-22).
    let a = b32(0x3F80_0001);
    let c = b32(0xBF80_0002);
    assert_eq!(done(FusedMultiplyAdd(a, a, c), NearestEven).0, 0x2880_0000);
    assert_eq!(
        done(
            Add(b32(done(Multiply(a, a), NearestEven).0 as u32), c),
            NearestEven
        )
        .0,
        0
    );
}

// ---- AC-4, AC-5, AC-6, AC-10: the host differential -----------------------------------

#[test]
#[trace("TC-953", "FR-405-AC-4")]
#[trace("TC-953", "FR-405-AC-5")]
#[trace("TC-953", "FR-405-AC-10")]
fn differential_on_the_boundary_grid_in_every_rounding_spelling() {
    for width in WIDTHS {
        for operation in grid_operations(width) {
            for rounding in RoundingMode::ALL {
                let _ = agree(operation, rounding, limits(u64::MAX));
            }
        }
    }
}

#[test]
#[trace("TC-953", "FR-405-AC-4")]
#[trace("TC-953", "FR-405-AC-5")]
#[trace("TC-953", "FR-405-AC-10")]
fn differential_on_biased_random_patterns() {
    for width in WIDTHS {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15 ^ u64::from(width.bits()));
        for _ in 0..40_000 {
            let operands = [rng.pattern(width), rng.pattern(width), rng.pattern(width)];
            for operation in operations(width, operands) {
                let rounding = RoundingMode::ALL[(rng.next() % 6) as usize];
                let _ = agree(operation, rounding, limits(u64::MAX));
            }
        }
    }
}

#[test]
#[trace("TC-953", "FR-405-AC-4")]
#[trace("TC-953", "FR-405-AC-10")]
fn differential_on_cancellation_and_ties_near_every_exponent() {
    for width in WIDTHS {
        let mut rng = Rng(0xD1B5_4A32_D192_ED03 ^ u64::from(width.bits()));
        let fraction_bits = if width == IeeeWidth::Binary32 { 23 } else { 52 };
        for _ in 0..20_000 {
            let a = rng.pattern(width);
            // Neighbours of `a`, its negation, and values that cancel against it.
            let near = |delta: i64| {
                (a as i64).wrapping_add(delta) as u64
                    & if width == IeeeWidth::Binary32 {
                        u64::from(u32::MAX)
                    } else {
                        u64::MAX
                    }
            };
            let others = [
                a ^ sign_bit(width),
                near(1),
                near(-1),
                near(1) ^ sign_bit(width),
                a & !((1 << fraction_bits) - 1),
            ];
            for b in others {
                for operation in [
                    NativeFloatOperation::Add(nf(width, a), nf(width, b)),
                    NativeFloatOperation::Subtract(nf(width, a), nf(width, b)),
                    NativeFloatOperation::Multiply(nf(width, a), nf(width, b)),
                    NativeFloatOperation::Divide(nf(width, a), nf(width, b)),
                    NativeFloatOperation::FusedMultiplyAdd(
                        nf(width, a),
                        nf(width, a),
                        nf(width, b),
                    ),
                    NativeFloatOperation::FusedMultiplyAdd(
                        nf(width, a),
                        nf(width, b),
                        nf(width, b ^ sign_bit(width)),
                    ),
                ] {
                    let _ = agree(
                        operation,
                        RoundingMode::ALL[(rng.next() % 6) as usize],
                        limits(u64::MAX),
                    );
                }
            }
        }
    }
}

#[test]
#[trace("TC-953", "FR-405-AC-6")]
fn charges_denials_and_incomplete_records_equal_the_owner_at_every_limit() {
    for width in WIDTHS {
        let grid = boundary(width);
        // Every boundary case: the full grid in the first two operands, the
        // third rotating through the grid, in every rounding spelling.
        for (i, &a) in grid.iter().enumerate() {
            for (j, &b) in grid.iter().enumerate() {
                let c = grid[(i + 2 * j + 1) % grid.len()];
                for operation in operations(width, [a, b, c]) {
                    for rounding in RoundingMode::ALL {
                        check_ieee_value_limits(width, (operation, rounding), |limits| {
                            agree(operation, rounding, limits)
                        });
                    }
                }
            }
        }
    }
}

#[test]
#[trace("TC-953", "FR-405-AC-6")]
fn comparisons_equal_the_owner_with_charges_on_the_grid_and_at_limits() {
    let storage =
        filament_exact::StorageBudget::new(filament_exact::StorageClass::Workspace, 1 << 30);
    for width in WIDTHS {
        let grid = boundary(width);
        for &a in &grid {
            for &b in &grid {
                for comparison in IeeeComparison::ALL {
                    check_ieee_value_limits(width, (comparison, a, b), |limits| {
                        let native = compare_native_float(
                            comparison,
                            nf(width, a),
                            nf(width, b),
                            &Bounds::new(limits, Cancel::new()),
                        );
                        let owner = compare_ieee(
                            comparison,
                            nf(width, a).to_ieee_value(),
                            nf(width, b).to_ieee_value(),
                            &Bounds::new(limits, Cancel::new()),
                            &storage,
                        );
                        assert_eq!(native, owner, "{comparison:?} {a:#x} {b:#x} {limits:?}");
                        native
                    });
                }
            }
        }
    }
}

#[test]
#[trace("TC-953", "FR-405-AC-3")]
#[trace("TC-953", "FR-405-AC-4")]
fn comparisons_equal_independent_literals() {
    let value =
        |comparison, x, y| match compare_native_float(comparison, b32(x), b32(y), &mut generous())
            .unwrap()
        {
            Outcome::Completed(value) => value,
            other => panic!("{other:?}"),
        };
    use IeeeComparison::{BitIdentical, NumericEqual, TotalOrder};
    assert!(value(NumericEqual, 0x8000_0000, 0));
    assert!(!value(NumericEqual, 0x7FC0_0000, 0x7FC0_0000));
    assert!(!value(BitIdentical, 0x8000_0000, 0));
    assert!(!value(BitIdentical, 0x7FC0_0000, 0x7FC0_0001));
    assert!(value(BitIdentical, 0x7FC0_0001, 0x7FC0_0001));
    assert!(value(TotalOrder, 0xFFC0_0000, 0x7FC0_0000));
    assert!(!value(TotalOrder, 0x7FC0_0000, 0xFFC0_0000));
    assert!(value(TotalOrder, 0x7FC0_0001, 0x7FC0_0002));
    assert!(!value(TotalOrder, 0x7FC0_0002, 0x7FC0_0001));
    // Negative NaNs order in reverse payload order.
    assert!(value(TotalOrder, 0xFFC0_0002, 0xFFC0_0001));
    assert!(!value(TotalOrder, 0xFFC0_0001, 0xFFC0_0002));
    assert!(value(TotalOrder, 0x8000_0000, 0));
    assert!(!value(TotalOrder, 0, 0x8000_0000));
    assert!(value(TotalOrder, 0x7F80_0000, 0x7F80_0001));
}

fn rust_f32(value: NativeFloat) -> f32 {
    f32::from_bits(black_box(
        u32::try_from(value.bits()).expect("binary32 bits"),
    ))
}

fn rust_f64(value: NativeFloat) -> f64 {
    f64::from_bits(black_box(value.bits()))
}

fn check_rust_nearest_even(width: IeeeWidth, operation: NativeFloatOperation) -> NativeFloatResult {
    use NativeFloatOperation::{Add, Divide, FusedMultiplyAdd, Multiply, SquareRoot, Subtract};

    let bits = match width {
        IeeeWidth::Binary32 => {
            let value = match operation {
                Divide(a, b) => rust_f32(a) / rust_f32(b),
                SquareRoot(a) => rust_f32(a).sqrt(),
                FusedMultiplyAdd(a, b, c) => rust_f32(a).mul_add(rust_f32(b), rust_f32(c)),
                _ => unreachable!("operation outside the binary32 controls"),
            };
            (!value.is_nan()).then_some(u64::from(value.to_bits()))
        }
        IeeeWidth::Binary64 => {
            let value = match operation {
                Add(a, b) => rust_f64(a) + rust_f64(b),
                Subtract(a, b) => rust_f64(a) - rust_f64(b),
                Multiply(a, b) => rust_f64(a) * rust_f64(b),
                Divide(a, b) => rust_f64(a) / rust_f64(b),
                SquareRoot(a) => rust_f64(a).sqrt(),
                FusedMultiplyAdd(a, b, c) => rust_f64(a).mul_add(rust_f64(b), rust_f64(c)),
                NativeFloatOperation::Negate(_) => {
                    unreachable!("negation is outside these controls")
                }
            };
            (!value.is_nan()).then_some(value.to_bits())
        }
    };
    let outcome = agree(operation, NearestEven, limits(u64::MAX));
    let Ok(Outcome::Completed(native)) = outcome else {
        panic!("{width:?} {operation:?}: {outcome:?}");
    };
    // Rust arithmetic exposes NaN classification. Exact owns result payloads and flags.
    let expected = (!native.value.to_ieee_value().is_nan()).then_some(native.value.bits());
    assert_eq!(bits, expected, "{width:?} {operation:?}");
    native
}

#[test]
#[trace("TC-953", "FR-405-AC-4", "FR-405-AC-5")]
fn rust_nearest_even_arithmetic_matches_exact_on_selected_boundaries() {
    use IeeeFlag::{DivideByZero, Inexact, Invalid, Overflow, Underflow};
    use NativeFloatOperation::{Add, Divide, FusedMultiplyAdd, Multiply, SquareRoot, Subtract};

    for (width, patterns) in [
        (
            IeeeWidth::Binary32,
            [
                0x3F00_0000,
                0x3F80_0000,
                0x4000_0000,
                0x7F80_0000,
                0x7FC0_0000,
                0x7F7F_FFFF,
            ],
        ),
        (
            IeeeWidth::Binary64,
            [
                0x3FE0_0000_0000_0000,
                0x3FF0_0000_0000_0000,
                0x4000_0000_0000_0000,
                0x7FF0_0000_0000_0000,
                0x7FF8_0000_0000_0000,
                0x7FEF_FFFF_FFFF_FFFF,
            ],
        ),
    ] {
        let [half, one, two, infinity, canonical_nan, max] = patterns.map(|bits| nf(width, bits));
        let zero = nf(width, 0);
        let negative_zero = nf(width, sign_bit(width));
        let negated = |value: NativeFloat| nf(width, value.bits() ^ sign_bit(width));
        let check = |operation| check_rust_nearest_even(width, operation);
        let distinguish = |correct, wrong| {
            assert_ne!(
                check(correct).value,
                check(wrong).value,
                "{width:?}: {correct:?} versus {wrong:?}",
            );
        };
        distinguish(Divide(two, one), Divide(two, two));
        distinguish(SquareRoot(one), SquareRoot(two));
        if width == IeeeWidth::Binary64 {
            distinguish(Add(one, two), Add(two, two));
            distinguish(Add(one, two), Add(two, half));
            distinguish(Subtract(two, one), Subtract(half, one));
            distinguish(Multiply(one, two), Multiply(two, two));
            distinguish(Multiply(one, two), Multiply(two, half));
        }
        for bits in boundary(width) {
            let x = nf(width, bits);
            for operation in [
                Divide(x, two),
                Divide(one, x),
                Divide(x, x),
                SquareRoot(x),
                FusedMultiplyAdd(x, half, x),
                FusedMultiplyAdd(one, x, negated(one)),
                FusedMultiplyAdd(one, half, x),
            ] {
                check(operation);
            }
            if width == IeeeWidth::Binary64 {
                for operation in [
                    Add(one, x),
                    Add(x, x),
                    Add(x, negated(x)),
                    Subtract(one, x),
                    Subtract(x, x),
                    Multiply(x, half),
                    Multiply(x, two),
                    Multiply(x, zero),
                ] {
                    check(operation);
                }
            }
        }

        let signaling = nf(width, infinity.bits() | 1);
        let payload = nf(width, canonical_nan.bits() | sign_bit(width) | 5);
        let cases: &[(NativeFloatOperation, NativeFloat, &[IeeeFlag])] = &[
            (Divide(one, zero), infinity, &[DivideByZero]),
            (Divide(nf(width, 1), two), zero, &[Underflow, Inexact]),
            (Divide(max, half), infinity, &[Overflow, Inexact]),
            (SquareRoot(negative_zero), negative_zero, &[]),
            (SquareRoot(negated(one)), canonical_nan, &[Invalid]),
            (
                SquareRoot(signaling),
                nf(width, canonical_nan.bits() | 1),
                &[Invalid],
            ),
            (
                FusedMultiplyAdd(zero, infinity, one),
                canonical_nan,
                &[Invalid],
            ),
            (FusedMultiplyAdd(one, two, payload), payload, &[]),
            (
                FusedMultiplyAdd(payload, signaling, one),
                payload,
                &[Invalid],
            ),
        ];
        for &(operation, value, flags) in cases {
            let owner = check(operation);
            assert_eq!(
                (owner.value, owner.flags),
                (value, flags.iter().copied().collect()),
                "{operation:?}"
            );
        }
    }
}

#[test]
#[trace("TC-953", "FR-405-AC-4")]
fn rust_nearest_even_checks_the_division_counterexample_and_fma_rounding() {
    use IeeeWidth::{Binary32, Binary64};
    use NativeFloatOperation::{Divide, FusedMultiplyAdd};

    // The known symbolic-division counterexample in CBMC has a different host quotient.
    let quotient = check_rust_nearest_even(Binary32, Divide(b32(0x8000_00A9), b32(0x9C87_3333)));
    assert_eq!(quotient.value.bits(), 0x1BA0_0000);
    assert_eq!(quotient.flags, [IeeeFlag::Inexact].into_iter().collect());

    // (1 + ulp)^2 - (1 + 2*ulp) leaves ulp^2 with a fused operation.
    // Materialize the separately rounded product before addition.
    let (a, c) = (b32(0x3F80_0001), b32(0xBF80_0002));
    let fused = check_rust_nearest_even(Binary32, FusedMultiplyAdd(a, a, c));
    assert_eq!(
        (fused.value.bits(), fused.flags),
        (0x2880_0000, IeeeFlags::EMPTY)
    );
    assert_eq!(
        (black_box(rust_f32(a) * rust_f32(a)) + rust_f32(c)).to_bits(),
        0
    );

    let (a, c) = (b64(0x3FF0_0000_0000_0001), b64(0xBFF0_0000_0000_0002));
    let fused = check_rust_nearest_even(Binary64, FusedMultiplyAdd(a, a, c));
    assert_eq!(
        (fused.value.bits(), fused.flags),
        (0x3970_0000_0000_0000, IeeeFlags::EMPTY)
    );
    assert_eq!(
        (black_box(rust_f64(a) * rust_f64(a)) + rust_f64(c)).to_bits(),
        0
    );
}

#[test]
#[trace("TC-953", "FR-405-AC-3")]
fn rust_float_comparisons_match_exact_on_boundary_pairs() {
    use IeeeComparison::{BitIdentical, NumericEqual, TotalOrder};

    let storage =
        filament_exact::StorageBudget::new(filament_exact::StorageClass::Workspace, 1 << 30);
    for width in WIDTHS {
        for bits in boundary(width) {
            for other in [bits, bits ^ sign_bit(width), bits ^ 1] {
                let (a, b) = (nf(width, bits), nf(width, other));
                let (equal, ordered, identical) = match width {
                    IeeeWidth::Binary32 => {
                        let (a, b) = (rust_f32(a), rust_f32(b));
                        (a == b, !a.total_cmp(&b).is_gt(), a.to_bits() == b.to_bits())
                    }
                    IeeeWidth::Binary64 => {
                        let (a, b) = (rust_f64(a), rust_f64(b));
                        (a == b, !a.total_cmp(&b).is_gt(), a.to_bits() == b.to_bits())
                    }
                };
                for (comparison, actual) in [
                    (NumericEqual, equal),
                    (TotalOrder, ordered),
                    (BitIdentical, identical),
                ] {
                    let bounds = generous();
                    let owner = compare_ieee(
                        comparison,
                        a.to_ieee_value(),
                        b.to_ieee_value(),
                        &bounds,
                        &storage,
                    );
                    assert_eq!(
                        compare_native_float(comparison, a, b, &bounds),
                        owner,
                        "{comparison:?} {a:?} {b:?}"
                    );
                    assert_eq!(
                        owner,
                        Ok(Outcome::Completed(actual)),
                        "{comparison:?} {a:?} {b:?}"
                    );
                }
            }
        }
    }
}

// ---- AC-8 ----------------------------------------------------------------------------------

// The `test-support` charge log allocates by design, so the window is measured
// on the production meter only.
#[test]
#[trace("TC-953", "FR-405-AC-8")]
fn the_native_operations_allocate_nothing_over_the_boundary_grid() {
    let mut cases = Vec::new();
    for width in WIDTHS {
        cases.extend(grid_operations(width));
    }
    let mut meter = generous();
    let info = allocation_counter::measure(|| {
        for operation in &cases {
            for rounding in RoundingMode::ALL {
                let _ = evaluate_native_float(*operation, rounding, &mut meter);
            }
        }
        for width in WIDTHS {
            for comparison in IeeeComparison::ALL {
                for a in [0_u64, 1, 2] {
                    let _ =
                        compare_native_float(comparison, nf(width, a), nf(width, 2), &mut meter);
                }
            }
        }
    });
    assert_eq!(info.count_total, 0);
}

// ---- Current test procedure and historical evidence -------------------------------------------

fn read_spec(path: &str) -> String {
    std::fs::read_to_string(format!("{}/{path}", env!("CARGO_MANIFEST_DIR")))
        .expect("spec readable")
}

const TC: &str = "spec/test-cases/TC-953-native-float-carrier-matches-owner-and-verifies.md";
const HISTORICAL_TC: &str = "docs/qualification/tc-953-historical-evidence.md";
const GIB: u64 = 1 << 30;

#[test]
#[trace("TC-953")]
fn current_tc953_names_the_tested_criteria() {
    let tc = read_spec(TC);
    let (_, tail) = tc
        .split_once("## Test Procedure\n")
        .expect("test procedure");
    let (procedure, _) = tail
        .split_once("## Expected Results\n")
        .expect("expected results");
    for criterion in [
        "AC-3", "AC-4", "AC-5", "AC-6", "AC-11", "AC-12", "AC-13", "AC-16",
    ] {
        let prefix = format!("- FR-405-{criterion}.");
        assert!(
            procedure.lines().any(|line| line.starts_with(&prefix)),
            "{prefix}"
        );
    }
}

/// (name in the spec, snake case in the harness id, rounds)
const OPERATIONS: [(&str, &str, bool); 10] = [
    ("Negate", "negate", false),
    ("Add", "add", true),
    ("Subtract", "subtract", true),
    ("Multiply", "multiply", true),
    ("Divide", "divide", true),
    ("SquareRoot", "square_root", true),
    ("FusedMultiplyAdd", "fused_multiply_add", true),
    ("NumericEqual", "numeric_equal", false),
    ("TotalOrder", "total_order", false),
    ("BitIdentical", "bit_identical", false),
];
const SPELLINGS: [&str; 3] = ["nearest_even", "exact", "directed"];

struct Row {
    operation: String,
    width: String,
    outcome: String,
    time: String,
    peak_cell: String,
    peak: u64,
    id: String,
}

/// The rows of a markdown table under `heading` in `text`: cells, trimmed of
/// backticks, with the header and separator rows dropped.
fn table_rows(text: &str, heading: &str) -> Vec<Vec<String>> {
    let section = text.split(heading).nth(1).expect("heading present");
    let section = section.split("\n#").next().unwrap();
    section
        .lines()
        .filter(|line| line.starts_with("| ") && !line.starts_with("| ---"))
        .skip(1)
        .map(|line| {
            line.trim()
                .trim_matches('|')
                .split('|')
                .map(|cell| cell.trim().trim_matches('`').to_owned())
                .collect()
        })
        .collect()
}

/// One row per executed harness: operation, width, spelling, outcome, time,
/// peak, harness id.
fn evidence_rows() -> Vec<Row> {
    table_rows(&read_spec(HISTORICAL_TC), "## Evidence record")
        .into_iter()
        .map(|cells| {
            assert_eq!(cells.len(), 7, "{cells:?}");
            Row {
                operation: cells[0].clone(),
                width: cells[1].clone(),
                outcome: cells[3].clone(),
                time: cells[4].clone(),
                peak_cell: cells[5].clone(),
                peak: cells[5]
                    .split(' ')
                    .next()
                    .unwrap()
                    .parse()
                    .expect("a byte count first"),
                id: cells[6].clone(),
            }
        })
        .collect()
}

/// The harness ids that FR-405 Behavior 19 requires for one combination: one
/// for an operation that does not round, one per spelling group otherwise.
fn expected_ids(snake: &str, rounds: bool, width: &str) -> Vec<String> {
    let prefix = if width == "Binary32" {
        "float32"
    } else {
        "float64"
    };
    if rounds {
        SPELLINGS
            .iter()
            .map(|spelling| format!("native_float_kani_proofs::{prefix}_{snake}_{spelling}"))
            .collect()
    } else {
        vec![format!("native_float_kani_proofs::{prefix}_{snake}")]
    }
}

#[test]
#[trace("TC-953", "FR-405-AC-11")]
#[trace("TC-953", "FR-405-AC-13")]
fn every_harness_of_every_operation_and_width_has_a_recorded_outcome_and_peak() {
    let rows = evidence_rows();
    let mut seen = 0;
    for width in ["Binary32", "Binary64"] {
        for (name, snake, rounds) in OPERATIONS {
            let mut ids: Vec<String> = rows
                .iter()
                .filter(|r| r.operation == name && r.width == width)
                .map(|r| r.id.clone())
                .collect();
            ids.sort();
            let mut expected = expected_ids(snake, rounds, width);
            expected.sort();
            assert_eq!(ids, expected, "{name} {width}");
            seen += ids.len();
        }
    }
    assert_eq!(seen, rows.len());
    for row in &rows {
        assert!(
            ["VERIFIED", "timeout", "memory exhaustion", "unreliable"]
                .contains(&row.outcome.as_str()),
            "{}",
            row.id
        );
        let above = row.peak > 16 * GIB;
        assert_eq!(
            row.peak_cell.contains("above the 16 GiB ceiling"),
            above,
            "{}: the row claims the ceiling status its number has",
            row.id
        );
        if row.outcome == "VERIFIED" {
            assert!(!above, "a VERIFIED peak is at most 16 GiB: {}", row.id);
            let seconds: f64 = row
                .time
                .split(' ')
                .next()
                .unwrap()
                .parse()
                .expect("seconds");
            assert!(seconds < 1800.0, "{}", row.id);
        } else if row.outcome == "timeout" {
            assert!(
                row.time.starts_with("600 s") || row.time.starts_with("1800 s"),
                "{}",
                row.id
            );
        }
    }
}

#[test]
#[trace("TC-953", "FR-405-AC-15")]
fn the_status_records_a_verdict_or_table_row_for_every_operation_and_width() {
    let fr = read_spec("spec/functional/FR-405-kani-tractable-native-float-carrier.md");
    let status = fr
        .split("## Status")
        .nth(1)
        .and_then(|s| s.split("## Dependencies").next())
        .unwrap();
    let rows = evidence_rows();
    for (name, _, _) in OPERATIONS {
        let line = status
            .lines()
            .find(|line| line.starts_with(&format!("| {name} |")))
            .unwrap_or_else(|| panic!("{name} missing from the Status"));
        let cells: Vec<_> = line.trim_matches('|').split('|').map(str::trim).collect();
        for (cell, width) in cells[1..].iter().zip(["Binary32", "Binary64"]) {
            // A combination is VERIFIED only when all of its harnesses are.
            let mut outcomes: Vec<&str> = rows
                .iter()
                .filter(|r| r.operation == name && r.width == width && r.outcome != "VERIFIED")
                .map(|r| r.outcome.as_str())
                .collect();
            outcomes.sort_unstable();
            outcomes.dedup();
            let expected = if outcomes.is_empty() {
                "VERIFIED".to_owned()
            } else {
                format!("table row: {}", outcomes.join(" + "))
            };
            assert_eq!(*cell, expected, "{name} {width}");
        }
    }
    assert!(status.contains("No Kani proof is claimed for a table-row combination"));
}

/// The number of `kani::cover!` properties TC-953 states for the harness `id`:
/// one for negation, two for a comparison, four for an arithmetic harness (the
/// operand NaN, the NaN result, the numeric result and the numeric result that
/// completes) and six for a fused multiply-add harness (two more for the
/// regions it decides by rule).
fn cover_count(id: &str) -> usize {
    if id.ends_with("_negate") {
        1
    } else if ["_numeric_equal", "_total_order", "_bit_identical"]
        .iter()
        .any(|s| id.ends_with(s))
    {
        2
    } else if id.contains("_fused_multiply_add_") {
        6
    } else {
        assert!(
            ["_nearest_even", "_exact", "_directed"]
                .iter()
                .any(|s| id.ends_with(s)),
            "{id}"
        );
        4
    }
}

#[test]
#[trace("TC-953", "FR-405-AC-12")]
fn every_verified_harness_has_reached_covers_and_a_failing_harness_mutant() {
    let tc = read_spec(HISTORICAL_TC);
    let table = table_rows(&tc, "### Vacuity and harness mutants");
    let script = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/scripts/ir1446_native_float_mutants.py"
    ))
    .expect("mutant script readable");
    let verified: Vec<String> = evidence_rows()
        .into_iter()
        .filter(|r| r.outcome == "VERIFIED")
        .map(|r| r.id)
        .collect();
    let mut recorded: Vec<String> = table.iter().map(|cells| cells[0].clone()).collect();
    recorded.sort();
    let mut expected = verified.clone();
    expected.sort();
    assert_eq!(recorded, expected, "one vacuity row per VERIFIED harness");
    for cells in &table {
        assert_eq!(cells.len(), 4, "{cells:?}");
        // "k of k": every cover property of the harness was reached.
        let counts: Vec<&str> = cells[1].split(" of ").collect();
        assert_eq!(counts.len(), 2, "{cells:?}");
        let covers = cover_count(&cells[0]);
        assert!(covers > 0, "{cells:?}");
        assert_eq!(
            counts[0].parse::<usize>().unwrap(),
            covers,
            "{cells:?}: reached covers"
        );
        assert_eq!(counts[1].parse::<usize>().unwrap(), covers, "{cells:?}");
        // Each mutant is a named, re-runnable edit of the script, and it failed.
        let mutants: Vec<&str> = cells[2].split(',').map(str::trim).collect();
        for mutant in &mutants {
            assert!(script.contains(&format!("m(\"{mutant}\"")), "{cells:?}");
        }
        assert_eq!(cells[3], "FAILED", "{cells:?}");
        // A strict `Exact` harness also fails the numeric-path mutants (a
        // kernel that refuses every finite result, one that returns the
        // rounded value), not only a mutant of the NaN path.
        if cells[0].ends_with("_exact") {
            assert!(mutants.contains(&"exact-refuses-everything"), "{cells:?}");
            // The two rows whose returns-rounded run gave no verdict at the
            // cap are recorded as such in TC-953 and list only the first.
            let no_verdict = [
                "native_float_kani_proofs::float32_square_root_exact",
                "native_float_kani_proofs::float64_multiply_exact",
            ];
            if no_verdict.contains(&cells[0].as_str()) {
                assert!(!mutants.contains(&"exact-returns-rounded"), "{cells:?}");
            } else {
                assert!(mutants.contains(&"exact-returns-rounded"), "{cells:?}");
            }
        }
    }
}

#[test]
#[ignore = "builds 50 scratch copies of the crate; run explicitly"]
#[trace("TC-953", "FR-405-AC-10")]
fn every_mutant_of_the_native_bodies_fails_the_step_it_names() {
    let status = std::process::Command::new("python3")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/scripts/ir1446_native_float_mutants.py"
        ))
        .status()
        .expect("python3 runs");
    assert!(status.success());
}

#[test]
#[ignore = "runs Kani on a scratch copy per VERIFIED harness; run under the authorized runner"]
#[trace("TC-953", "FR-405-AC-12")]
fn every_harness_mutant_fails_its_harness_under_kani() {
    let status = std::process::Command::new("python3")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/scripts/ir1446_native_float_kani_mutants.py"
        ))
        // The caller's runner, or a bound of its own: a mutant that makes the
        // solver hang must not run without a limit.
        .env(
            "KANI_RUNNER",
            std::env::var("KANI_RUNNER").unwrap_or_else(|_| "timeout 1800".to_owned()),
        )
        .status()
        .expect("python3 runs");
    assert!(status.success());
}

#[test]
#[trace("TC-953", "FR-405-AC-16")]
fn every_harness_holds_its_outcome_in_manually_drop_and_reads_it_by_reference() {
    let source = read_spec("src/native_float/kani_proofs.rs");
    // Only the Negate harness binds the outcome by value: negation always
    // completes, so its refusal arm is never built and there is no drop glue
    // to unwind. Every other harness of an operation holds it in `ManuallyDrop`.
    assert_eq!(
        source
            .matches("let outcome = evaluate_native_float(")
            .count(),
        1,
        "only the Negate harness binds the outcome by value"
    );
    // The arithmetic, fused, square root and divide macros hold it in
    // `ManuallyDrop` and hand `check` a reference.
    let held = source
        .matches("let outcome = core::mem::ManuallyDrop::new(evaluate_native_float(")
        .count();
    assert_eq!(held, 4, "arithmetic, fused, square root and divide macros");
    assert_eq!(source.matches("check(rounding, &*outcome,").count(), 4);
}

#[test]
#[trace("TC-953", "FR-405-AC-16")]
fn the_tool_fault_rows_name_harnesses_that_exist_and_are_not_kernel_failures() {
    let tc = read_spec(HISTORICAL_TC);
    let rows = table_rows(&tc, "### Tool faults");
    assert_eq!(rows.len(), 2);
    let source = read_spec("src/native_float/kani_proofs.rs");
    for cells in &rows {
        assert_eq!(cells.len(), 4, "{cells:?}");
        let id = cells[0].strip_prefix("native_float_kani_proofs::").unwrap();
        assert!(source.contains(&format!("fn {id}()")), "{id}");
        assert_eq!(cells[1], "FAILED", "{cells:?}");
        assert!(cells[2].contains("model"), "{cells:?}");
    }
}
