// SPDX-License-Identifier: AGPL-3.0-or-later
//! Exact integer results checked against independent BigInt arithmetic.

use core::str::FromStr;
use std::prelude::v1::*;

use crate::{Bounds, Cancel, Integer, NonZeroInteger, ValueLimits};
use ix_trace_rs::trace;
use num_bigint::BigInt;
use num_integer::Integer as _;
use num_traits::Signed;

const SPELLINGS: &[&str] = &[
    "0",
    "1",
    "-1",
    "7",
    "-12",
    "170141183460469231731687303715884105727",
    "-170141183460469231731687303715884105728",
    "170141183460469231731687303715884105728",
    "-170141183460469231731687303715884105729",
    "340282366920938463463374607431768211456",
    "-1606938044258990275541962092341162602522202993782792835301376",
    "1606938044258990275541962092341162602522202993782792835301376",
    "123456789012345678901234567890123456789012345678901234567890123456789012345678901234567890",
    "-98765432109876543210987654321098765432109876543210987654321098765432109876543210",
];

fn bounds(cancel: Cancel) -> Bounds {
    Bounds::new(
        ValueLimits {
            integer_bits: 20_000,
            decimal_digits: 6_000,
            scale_expansion: 6_000,
            text_input_bytes: 6_000,
            text_scalars: 6_000,
            normalized_scalars: 6_000,
            unit_edges: 1,
            value_occurrences: 1,
        },
        cancel,
    )
}

fn check_pair(left: &Integer, right: &Integer, a: &BigInt, b: &BigInt) {
    assert_eq!(left.add_limbs(right, None).unwrap().as_big(), &(a + b));
    assert_eq!(left.sub_limbs(right, None).unwrap().as_big(), &(a - b));
    let product = left.mul_limbs(right, None).unwrap();
    assert_eq!(product.as_big(), &(a * b));
    assert_eq!(left.gcd_limbs(right, None).unwrap().as_big(), &a.gcd(b));
    if let Ok(divisor) = NonZeroInteger::try_from(right) {
        assert_eq!(&product.exact_div_limbs(divisor, None).unwrap(), left);
        let (actual_q, actual_r) = left.div_mod_floor_limbs(divisor, None).unwrap();
        let (q, r) = a.div_mod_floor(b);
        assert_eq!(actual_q.as_big(), &q);
        assert_eq!(actual_r.as_big(), &r);
    }
}

#[test]
#[trace(
    "TC-943",
    "FR-396-AC-1",
    "FR-396-AC-2",
    "FR-396-AC-3",
    "FR-396-AC-4",
    "FR-396-AC-5",
    "FR-396-AC-6",
    "FR-396-AC-7",
    "FR-396-AC-9",
    "FR-396-AC-11"
)]
fn integer_boundaries_agree_with_independent_arithmetic() {
    let bounds = bounds(Cancel::new());
    for spelling in SPELLINGS {
        let left = Integer::parse_canonical(spelling, &bounds).unwrap();
        let a = BigInt::from_str(spelling).unwrap();
        assert_eq!(left.as_big(), &a);
        assert_eq!(left.abs_limbs(None).unwrap().as_big(), &a.abs());
        for other in SPELLINGS {
            let right = Integer::parse_canonical(other, &bounds).unwrap();
            let b = BigInt::from_str(other).unwrap();
            assert_eq!(left.cmp(&right), a.cmp(&b));
            check_pair(&left, &right, &a, &b);
        }
    }
    for spelling in ["", "01", "-0", " 1", "1.", "1e2", "+1"] {
        assert!(matches!(
            Integer::parse_canonical(spelling, &bounds),
            Err(crate::Stop::Semantic(crate::SemanticStop::IntegerSpelling))
        ));
    }
}

#[test]
#[trace("TC-943", "FR-396-AC-8")]
fn wide_integer_limb_and_split_boundaries_agree_with_oracle() {
    let bounds = bounds(Cancel::new());
    let mut seed = 51_u64;
    let mut spelling = |digits: usize| {
        let mut text = String::from("1");
        for _ in 1..digits {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            text.push(char::from(b'0' + ((seed >> 32) % 10) as u8));
        }
        text
    };
    for digits in [19, 20, 38, 39, 40, 300, 616, 617, 618, 3000] {
        let a = spelling(digits);
        let b = format!("-{}", spelling(digits + 1));
        let left = Integer::parse_canonical(&a, &bounds).unwrap();
        let right = Integer::parse_canonical(&b, &bounds).unwrap();
        check_pair(&left, &right, &a.parse().unwrap(), &b.parse().unwrap());
    }
}

#[test]
#[trace("TC-943", "FR-396-AC-10", "FR-421-AC-1")]
fn powers_and_inline_arithmetic_do_not_poll() {
    let cancel = Cancel::observing(|| panic!("inline arithmetic polled cancellation"));
    let bounds = bounds(cancel);
    for base in [0_i64, 1, -1, 2, -3] {
        for exponent in [0_i64, 1, 2, 3, 5, -3] {
            let result = Integer::from(base)
                .pow(&Integer::from(exponent), &bounds)
                .unwrap();
            assert_eq!(
                result.as_big(),
                &BigInt::from(base).pow(exponent.unsigned_abs() as u32)
            );
        }
    }
    let left =
        crate::Rational::from_parts(&Integer::from(2_i64), &Integer::from(3_i64), &bounds).unwrap();
    let right =
        crate::Rational::from_parts(&Integer::from(1_i64), &Integer::from(3_i64), &bounds).unwrap();
    let sum = crate::evaluate_rational_arithmetic(
        crate::RationalArithmetic::Add(&left, &right),
        None,
        &bounds,
    )
    .completed()
    .unwrap();
    assert_eq!(sum.numerator(), &Integer::one());
    assert_eq!(sum.denominator(), &Integer::one());
    let left = crate::Decimal::from_coefficient(Integer::from(2_i64), 0, &bounds).unwrap();
    let right = crate::Decimal::from_coefficient(Integer::one(), 0, &bounds).unwrap();
    let target = crate::DecimalType::from_bounds(
        Integer::zero(),
        Integer::from(10_i64),
        0,
        0,
        crate::RoundingMode::Exact,
        &bounds,
    )
    .unwrap()
    .unwrap();
    let sum = crate::evaluate_decimal(
        crate::DecimalOperation::Add(&left, &right),
        &target,
        &bounds,
    )
    .completed()
    .unwrap();
    assert_eq!(
        sum.value().representation().coefficient(),
        &Integer::from(3_i64)
    );
}
