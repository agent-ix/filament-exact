// SPDX-License-Identifier: AGPL-3.0-or-later
//! Integer representation refinement observations (FR-371).

use core::num::{NonZeroU32, NonZeroU64};
use ix_trace_rs::trace;
use num_bigint::BigInt;
use std::{str::FromStr, string::ToString};

use filament_exact::Charge;
use filament_exact::{
    evaluate_integer_arithmetic, order_numbers, ChargePoint, InjectedDenial, Integer,
    IntegerArithmetic, IntegerInterval, LimitKind, Bounds, OrderedOperands, OrderingOperator,
    Outcome, ValueLimits,
};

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

/// Trace: FR-371-AC-4
#[test]
fn fitting_integer_operations_and_cached_source_clone_allocate_nothing() {
    let left = Integer::from(123_i128);
    let right = Integer::from(456_i128);
    let domain = IntegerInterval::signed_twos_complement(NonZeroU32::new(16).unwrap());
    let _ = left.as_big();

    let mut observed = None;
    let allocations = allocation_counter::measure(|| {
        let cloned = left.clone();
        observed = Some((
            left.add(&right),
            left.sub(&right),
            left.mul(&right),
            left.neg(),
            cloned,
            left.magnitude_bits(),
            Integer::from(7_i128).to_u64(),
            domain.contains(&left),
        ));
    });
    assert_eq!(allocations.bytes_total, 0);
    let observed = observed.expect("measurement completed");
    assert_eq!(observed.0, Integer::from(579_i128));
    assert_eq!(observed.1, Integer::from(-333_i128));
    assert_eq!(observed.2, Integer::from(56_088_i128));
    assert_eq!(observed.3, Integer::from(-123_i128));
    assert_eq!(observed.4, left);
    assert_eq!(observed.5, 7);
    assert_eq!(observed.6, Some(7));
    assert!(observed.7);
}

/// Trace: FR-371-AC-1, FR-371-AC-4
#[test]
fn inline_signed_bounds_refine_the_explicit_128_bit_domain() {
    let domain = IntegerInterval::signed_twos_complement(NonZeroU32::new(128).unwrap());
    let lower = Integer::from(i128::MIN);
    let upper = Integer::from(i128::MAX);
    assert!(domain.contains(&lower));
    assert!(domain.contains(&upper));
    assert_eq!(domain.admit(lower.clone()).unwrap().value(), &lower);
    assert_eq!(domain.admit(upper.clone()).unwrap().value(), &upper);

    let above = Integer::from_big(upper.as_big() + 1_u8);
    assert_eq!(domain.admit(above), Err(filament_exact::OutOfDomain));
}

/// Trace: FR-371-AC-1
#[test]
fn construction_boundaries_and_sampled_arithmetic_match_independent_oracles() {
    for (value, spelling) in [
        (i128::MIN, "-170141183460469231731687303715884105728"),
        (i128::MAX, "170141183460469231731687303715884105727"),
        (-1, "-1"),
        (0, "0"),
        (1, "1"),
    ] {
        let primitive = Integer::from(value);
        let parsed = Integer::from_str(spelling).unwrap();
        let from_big = Integer::from_big(BigInt::from(value));
        assert_eq!(primitive.to_string(), spelling);
        assert_eq!(parsed, primitive);
        assert_eq!(from_big, primitive);
    }

    for noncanonical in ["", "-", "+1", "01", "-0", " 1", "1 "] {
        assert!(Integer::from_str(noncanonical).is_err(), "{noncanonical:?}");
    }

    let min = Integer::from(i128::MIN);
    let max = Integer::from(i128::MAX);
    assert!(min.is_negative());
    assert_eq!(min.magnitude_bits(), 128);
    assert_eq!(max.magnitude_bits(), 127);
    assert_eq!(Integer::zero().to_u64(), Some(0));
    assert_eq!(Integer::one().to_u64(), Some(1));
    assert_eq!(min.to_u64(), None);
    let min_squared = Integer::from(i64::MIN).mul(&Integer::from(i64::MIN));
    assert_eq!(
        min_squared.to_string(),
        "85070591730234615865843651857942052864"
    );
    assert_eq!(
        max.add(&Integer::one()).to_string(),
        "170141183460469231731687303715884105728"
    );
    assert_eq!(
        min.sub(&Integer::one()).to_string(),
        "-170141183460469231731687303715884105729"
    );
    assert_eq!(
        min.neg().to_string(),
        "170141183460469231731687303715884105728"
    );

    let two_to_200 = Integer::from_big(BigInt::from(1_u8) << 200_u32);
    let left = two_to_200.add(&Integer::from(123_i64));
    let right = two_to_200.add(&Integer::from(42_i64));
    assert_eq!(left.sub(&right).to_string(), "81");

    // Xorshift32 is deterministic and keeps every reference operation in i64,
    // making checked i128 arithmetic an independent oracle for fitting cases.
    let mut sample = 0x6d2b_79f5_u32;
    for _ in 0..128 {
        sample ^= sample << 13;
        sample ^= sample >> 17;
        sample ^= sample << 5;
        let left = i64::from(sample as i32);
        sample ^= sample << 13;
        sample ^= sample >> 17;
        sample ^= sample << 5;
        let right = i64::from(sample as i32);
        let left_integer = Integer::from(left as i128);
        let right_integer = Integer::from(right as i128);

        for (actual, expected) in [
            (
                left_integer.add(&right_integer),
                i128::from(left).checked_add(i128::from(right)),
            ),
            (
                left_integer.sub(&right_integer),
                i128::from(left).checked_sub(i128::from(right)),
            ),
            (
                left_integer.mul(&right_integer),
                i128::from(left).checked_mul(i128::from(right)),
            ),
        ] {
            if let Some(expected) = expected {
                assert_eq!(actual, Integer::from(expected));
            }
        }
        if let Some(expected) = i128::from(left).checked_neg() {
            assert_eq!(left_integer.neg(), Integer::from(expected));
        }

        let spelling = left.to_string();
        assert_eq!(Integer::from_str(&spelling).unwrap(), left_integer);
        assert_eq!(Integer::from_big(BigInt::from(left)), left_integer);
    }
}

#[test]
#[trace("FR-371-AC-2")]
fn structural_comparisons_match_independent_bigint_order_across_all_storage_pairs() {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let mut cases = Vec::new();
    for value in [i64::MIN, -1, 0, 1, i64::MAX] {
        cases.push((Integer::from(value), BigInt::from(value)));
        cases.push((Integer::from(i128::from(value)), BigInt::from(value)));
    }
    for value in [i128::MIN, i128::MAX] {
        cases.push((Integer::from(value), BigInt::from(value)));
    }
    for expected in [
        BigInt::from(i128::MIN) - 1_u8,
        BigInt::from(i128::MAX) + 1_u8,
        -(BigInt::from(1_u8) << 200_u32),
        BigInt::from(1_u8) << 200_u32,
    ] {
        cases.push((Integer::from_big(expected.clone()), expected));
    }
    for materialized in [false, true] {
        if materialized {
            for (actual, expected) in &cases {
                assert_eq!(actual.as_big(), expected);
            }
        }
        for (left, left_reference) in &cases {
            assert_eq!(left.cmp(left), core::cmp::Ordering::Equal);
            for (right, right_reference) in &cases {
                let expected = left_reference.cmp(right_reference);
                assert_eq!(left.cmp(right), expected);
                assert_eq!(left.partial_cmp(right), Some(expected));
                assert_eq!(left == right, left_reference == right_reference);
                assert_eq!(right.cmp(left), expected.reverse());
            }
        }
        for (actual, expected) in &cases {
            let cloned = actual.clone();
            assert_eq!(&cloned, actual);
            assert_eq!(cloned.as_big(), expected);
            let mut actual_hash = DefaultHasher::new();
            let mut reference_hash = DefaultHasher::new();
            actual.hash(&mut actual_hash);
            expected.hash(&mut reference_hash);
            assert_eq!(actual_hash.finish(), reference_hash.finish());
            assert_eq!(actual.to_string(), expected.to_string());
            assert_eq!(format!("{actual:?}"), format!("Integer({expected:?})"));
        }
    }
}

// Resource diagnostic for mixed comparisons, not an assertion that AC-4
// already promises allocation-free comparisons for every Large input.
#[test]
#[trace("FR-371-AC-2")]
fn mixed_large_inline_comparisons_do_not_allocate_inline_bigint_images() {
    for reference in [
        BigInt::from(i128::MIN) - 1_u8,
        BigInt::from(i128::MAX) + 1_u8,
        -(BigInt::from(1_u8) << 200_u32),
        BigInt::from(1_u8) << 200_u32,
    ] {
        let large = Integer::from_big(reference.clone());
        for (inline, inline_reference) in [
            (Integer::from(i64::MIN), BigInt::from(i64::MIN)),
            (Integer::from(i64::MAX), BigInt::from(i64::MAX)),
            (Integer::from(i128::MIN), BigInt::from(i128::MIN)),
            (Integer::from(i128::MAX), BigInt::from(i128::MAX)),
        ] {
            let expected = inline_reference.cmp(&reference);
            let mut observed = None;
            let allocations = allocation_counter::measure(|| {
                observed = Some((
                    inline == large,
                    large == inline,
                    inline.cmp(&large),
                    large.cmp(&inline),
                ));
            });
            assert_eq!(allocations.count_total, 0);
            assert_eq!(allocations.bytes_total, 0);
            let (left_equal, right_equal, left_order, right_order) = observed.unwrap();
            assert!(!left_equal);
            assert!(!right_equal);
            assert_eq!(left_order, expected);
            assert_eq!(right_order, expected.reverse());
        }
    }
}

#[test]
#[trace("FR-371-AC-1", "FR-371-AC-2")]
fn mixed_constructor_pairs_preserve_arithmetic_and_public_observations() {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    for left in [i64::MIN, -1, 0, 1, i64::MAX] {
        let narrow = Integer::from(left);
        let wide = Integer::from(i128::from(left));
        let parsed = Integer::from_str(&left.to_string()).unwrap();
        let from_big = Integer::from_big(BigInt::from(left));
        for materialized in [false, true] {
            if materialized {
                assert_eq!(narrow.as_big(), &BigInt::from(left));
                assert_eq!(wide.as_big(), &BigInt::from(left));
            }
            for a in [&narrow, &wide, &parsed, &from_big] {
                assert_eq!(a, &narrow);
                assert_eq!(a.cmp(&wide), core::cmp::Ordering::Equal);
                assert_eq!(a.to_string(), left.to_string());
                assert_eq!(format!("{a:?}"), format!("{narrow:?}"));
                let mut actual = DefaultHasher::new();
                let mut reference = DefaultHasher::new();
                a.hash(&mut actual);
                BigInt::from(left).hash(&mut reference);
                assert_eq!(actual.finish(), reference.finish());
                let cloned = a.clone();
                assert_eq!(cloned.as_big(), &BigInt::from(left));
                for right in [i64::MIN, -1, 0, 1, i64::MAX] {
                    for b in [Integer::from(right), Integer::from(i128::from(right))] {
                        let (left, right) = (i128::from(left), i128::from(right));
                        for (result, expected) in [
                            (a.add(&b), left.checked_add(right)),
                            (a.sub(&b), left.checked_sub(right)),
                            (a.mul(&b), left.checked_mul(right)),
                            (a.neg(), left.checked_neg()),
                        ] {
                            assert_eq!(result, Integer::from(expected.unwrap()));
                        }
                    }
                }
            }
        }
    }
}

#[test]
#[trace("FR-371-AC-4")]
fn mixed_inline_operations_and_materialized_source_clones_allocate_nothing() {
    for left in [Integer::from(i64::MIN), Integer::from(i128::from(i64::MIN))] {
        for right in [Integer::from(i64::MAX), Integer::from(i128::from(i64::MAX))] {
            let _ = left.as_big();
            let _ = right.as_big();
            let mut observed = None;
            let allocations = allocation_counter::measure(|| {
                observed = Some((
                    left.add(&right),
                    left.sub(&right),
                    left.mul(&right),
                    left.neg(),
                    left.clone(),
                    right.clone(),
                ));
            });
            assert_eq!(allocations.count_total, 0);
            assert_eq!(allocations.bytes_total, 0);
            let (add, sub, mul, neg, left_clone, right_clone) = observed.unwrap();
            let (a, b) = (i128::from(i64::MIN), i128::from(i64::MAX));
            assert_eq!(add, Integer::from(a.checked_add(b).unwrap()));
            assert_eq!(sub, Integer::from(a.checked_sub(b).unwrap()));
            assert_eq!(mul, Integer::from(a.checked_mul(b).unwrap()));
            assert_eq!(neg, Integer::from(a.checked_neg().unwrap()));
            assert_eq!(left_clone, left);
            assert_eq!(right_clone, right);
        }
    }
}

#[test]
#[trace("FR-371-AC-1")]
fn signed_i64_extremes_refine_all_four_widened_operations() {
    let values = [i64::MIN, i64::MIN + 1, -1, 0, 1, i64::MAX - 1, i64::MAX];
    for left in values {
        let left_integer = Integer::from(left);
        let left_reference = i128::from(left);
        assert_eq!(
            left_integer.neg(),
            Integer::from(left_reference.checked_neg().unwrap())
        );
        for right in values {
            let right_integer = Integer::from(right);
            let right_reference = i128::from(right);
            for (actual, expected) in [
                (
                    left_integer.add(&right_integer),
                    left_reference.checked_add(right_reference),
                ),
                (
                    left_integer.sub(&right_integer),
                    left_reference.checked_sub(right_reference),
                ),
                (
                    left_integer.mul(&right_integer),
                    left_reference.checked_mul(right_reference),
                ),
            ] {
                assert_eq!(
                    actual,
                    Integer::from(expected.unwrap()),
                    "left={left}, right={right}"
                );
            }
        }
    }
    let min = Integer::from(i64::MIN);
    assert_eq!(
        min.mul(&min).to_string(),
        "85070591730234615865843651857942052864"
    );
    assert_eq!(min.neg().to_string(), "9223372036854775808");
}

#[test]
#[trace("FR-371-AC-1")]
fn failed_width_guards_retain_full_i128_and_arbitrary_precision_results() {
    let values = [
        i128::from(i64::MIN) - 1,
        i128::from(i64::MIN),
        -1,
        0,
        1,
        i128::from(i64::MAX),
        i128::from(i64::MAX) + 1,
        i128::MIN,
        i128::MAX,
    ];
    for left in values {
        let left_integer = Integer::from(left);
        let left_reference = BigInt::from(left);
        assert_eq!(left_integer.neg().as_big(), &(-&left_reference));
        for right in values {
            let right_integer = Integer::from(right);
            let right_reference = BigInt::from(right);
            for (actual, expected) in [
                (
                    left_integer.add(&right_integer),
                    &left_reference + &right_reference,
                ),
                (
                    left_integer.sub(&right_integer),
                    &left_reference - &right_reference,
                ),
                (
                    left_integer.mul(&right_integer),
                    &left_reference * &right_reference,
                ),
            ] {
                assert_eq!(actual.as_big(), &expected, "left={left}, right={right}");
            }
        }
    }
    let large = Integer::from_big(BigInt::from(1_u8) << 200_u32);
    let small = Integer::from(i64::MIN);
    let reference = (BigInt::from(1_u8) << 200_u32) + BigInt::from(i64::MIN);
    assert_eq!(large.add(&small).as_big(), &reference);
    assert_eq!(small.add(&large).as_big(), &reference);
    assert_eq!(large.add(&small).sub(&large), small);
}

#[test]
#[trace("FR-371-AC-4")]
fn widened_i64_extreme_operations_request_no_allocations() {
    for left in [i64::MIN, -1, 0, 1, i64::MAX] {
        let left_integer = Integer::from(left);
        for right in [i64::MIN, -1, 0, 1, i64::MAX] {
            let right_integer = Integer::from(right);
            let mut observed = None;
            let allocations = allocation_counter::measure(|| {
                observed = Some((
                    left_integer.add(&right_integer),
                    left_integer.sub(&right_integer),
                    left_integer.mul(&right_integer),
                    left_integer.neg(),
                ));
            });
            assert_eq!(allocations.count_total, 0, "left={left}, right={right}");
            assert_eq!(allocations.bytes_total, 0, "left={left}, right={right}");
            let (add, sub, mul, neg) = observed.unwrap();
            let (left, right) = (i128::from(left), i128::from(right));
            assert_eq!(add, Integer::from(left.checked_add(right).unwrap()));
            assert_eq!(sub, Integer::from(left.checked_sub(right).unwrap()));
            assert_eq!(mul, Integer::from(left.checked_mul(right).unwrap()));
            assert_eq!(neg, Integer::from(left.checked_neg().unwrap()));
        }
    }
}

#[test]
#[trace("FR-371-AC-1")]
fn canonical_parsing_preserves_native_boundaries_and_arbitrary_precision() {
    for (spelling, expected) in [
        ("-170141183460469231731687303715884105728", i128::MIN),
        ("170141183460469231731687303715884105727", i128::MAX),
        ("-9223372036854775808", i128::from(i64::MIN)),
        ("9223372036854775807", i128::from(i64::MAX)),
        ("-1", -1),
        ("0", 0),
        ("1", 1),
    ] {
        let parsed = Integer::from_str(spelling).unwrap();
        assert_eq!(parsed, Integer::from(expected));
        assert_eq!(parsed.as_big(), &BigInt::from(expected));
        assert_eq!(parsed.to_string(), spelling);
    }

    let positive_overflow = Integer::from_str("170141183460469231731687303715884105728").unwrap();
    let negative_overflow = Integer::from_str("-170141183460469231731687303715884105729").unwrap();
    assert_eq!(
        positive_overflow.sub(&Integer::one()),
        Integer::from(i128::MAX)
    );
    assert_eq!(
        negative_overflow.add(&Integer::one()),
        Integer::from(i128::MIN)
    );

    for (spelling, expected) in [
        (
            "170141183460469231731687303715884105728",
            BigInt::from(1_u8) << 127_u32,
        ),
        (
            "-170141183460469231731687303715884105729",
            -(BigInt::from(1_u8) << 127_u32) - 1_u8,
        ),
        (
            "1267650600228229401496703205376",
            BigInt::from(1_u8) << 100_u32,
        ),
        (
            "1606938044258990275541962092341162602522202993782792835301376",
            BigInt::from(1_u8) << 200_u32,
        ),
        (
            "-1606938044258990275541962092341162602522202993782792835301376",
            -(BigInt::from(1_u8) << 200_u32),
        ),
    ] {
        let parsed = Integer::from_str(spelling).unwrap();
        assert_eq!(parsed.as_big(), &expected);
        assert_eq!(parsed.to_string(), spelling);
    }

    for spelling in [
        "",
        "-",
        "+1",
        "+0",
        "00",
        "01",
        "-0",
        "-01",
        " 1",
        "1 ",
        "1\n",
        "1_000",
        "1.0",
        "1e3",
        "--1",
        "١",
        "１",
        "−1",
        "+170141183460469231731687303715884105728",
        "01606938044258990275541962092341162602522202993782792835301376",
    ] {
        assert_eq!(
            Integer::from_str(spelling),
            Err(filament_exact::NonCanonicalInteger),
            "{spelling:?}"
        );
    }
}

// Resource diagnostic for canonical construction, beyond AC-1's value contract;
// AC-4's existing allocation promise covers primitive/arithmetic paths.
#[test]
#[trace("FR-371-AC-1")]
fn fitting_canonical_parsing_requests_no_allocations() {
    for (spelling, expected) in [
        ("0", 0),
        ("-1", -1),
        ("1", 1),
        ("-9223372036854775808", i128::from(i64::MIN)),
        ("9223372036854775807", i128::from(i64::MAX)),
        ("-170141183460469231731687303715884105728", i128::MIN),
        ("170141183460469231731687303715884105727", i128::MAX),
    ] {
        let mut parsed = None;
        let allocations = allocation_counter::measure(|| {
            parsed = Some(Integer::from_str(spelling));
        });
        assert_eq!(allocations.count_total, 0, "{spelling}");
        assert_eq!(allocations.bytes_total, 0, "{spelling}");
        assert_eq!(parsed.unwrap().unwrap(), Integer::from(expected));
    }
}

#[test]
#[trace("FR-371-AC-2")]
fn parsed_values_keep_observations_and_borrows_across_materialization_and_clone() {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    for value in [i128::MIN, -1, 0, 1, i128::MAX] {
        let spelling = value.to_string();
        let parsed = Integer::from_str(&spelling).unwrap();
        let routes = [
            Integer::from(value),
            Integer::from_big(BigInt::from(value)),
            Integer::from(value).add(&Integer::zero()),
        ];
        let before_clone = parsed.clone();
        // Display and native equality/order do not require BigInt observation.
        assert_eq!(parsed.to_string(), spelling);
        for other in &routes {
            assert_eq!(&parsed, other);
            assert_eq!(parsed.cmp(other), core::cmp::Ordering::Equal);
        }
        let borrowed = parsed.as_big();
        assert_eq!(borrowed, &BigInt::from(value));
        assert!(core::ptr::eq(borrowed, parsed.as_big()));
        let after_clone = parsed.clone();
        for other in routes.iter().chain([&before_clone, &after_clone]) {
            let mut parsed_hash = DefaultHasher::new();
            let mut other_hash = DefaultHasher::new();
            parsed.hash(&mut parsed_hash);
            other.hash(&mut other_hash);
            assert_eq!(parsed_hash.finish(), other_hash.finish());
            assert_eq!(format!("{parsed:?}"), format!("{other:?}"));
            assert_eq!(other.to_string(), spelling);
            assert_eq!(other.as_big(), borrowed);
        }
        drop(after_clone);
        drop(before_clone);
        assert_eq!(borrowed, &BigInt::from(value));
        assert!(core::ptr::eq(borrowed, parsed.as_big()));
    }
}





fn assert_metered_counters(
    meter: &Bounds,
    integer_bits: u64,
    occurrences: u64,
) {
    for kind in LimitKind::ALL {
        let expected = match kind {
            LimitKind::IntegerBits => integer_bits,
            LimitKind::ValueOccurrences => occurrences,
            LimitKind::WorkUnits => work_units,
            LimitKind::ResultUnits => result_units,
            _ => 0,
        };
        assert_eq!(meter.consumed(kind), expected, "{kind:?}");
    }
}

fn assert_points(meter: &Bounds, expected: &[ChargePoint]) {
    assert_eq!(
        meter
            .admitted_charges()
            .iter()
            .map(|charge| charge.point)
            .collect::<Vec<_>>(),
        expected
    );
}

fn assert_points(_meter: &Bounds, _expected: &[ChargePoint]) {}
