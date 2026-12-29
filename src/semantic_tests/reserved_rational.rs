// SPDX-License-Identifier: AGPL-3.0-or-later
//! Canonical rational construction checked against independent BigInt arithmetic.

use crate::{Integer, Rational, RationalError, ZeroDenominator};
use ix_trace_rs::trace;
use num_bigint::BigInt;
use num_integer::Integer as _;
use num_traits::{One, Signed};
use std::prelude::v1::*;

fn integer(value: &BigInt) -> Integer {
    value.to_string().parse().expect("canonical fixture")
}

fn check_oracle(numerator: &BigInt, denominator: &BigInt) {
    let (n, d) = (integer(numerator), integer(denominator));
    let value = Rational::reduce_parts(&n, &d, None).expect("admitted nonzero denominator");
    let divisor = numerator.gcd(denominator);
    let signed_divisor = if denominator.is_negative() {
        -divisor
    } else {
        divisor
    };
    let expected_n = numerator / &signed_divisor;
    let expected_d = denominator / &signed_divisor;
    assert_eq!(value.numerator().as_big(), &expected_n);
    assert_eq!(value.denominator().as_big(), &expected_d);
    assert!(value.denominator().as_big().is_positive());
    assert_eq!(
        value.numerator().as_big().gcd(value.denominator().as_big()),
        BigInt::one()
    );
    assert_eq!(
        value.numerator().as_big() * denominator,
        numerator * value.denominator().as_big()
    );
    assert_eq!(Rational::new(n, d).expect("legacy constructor"), value);
}

#[test]
#[trace("FR-416-AC-1", "FR-416-AC-2")]
fn rational_reduction_preserves_exact_value_and_canonical_parts() {
    let wide = (BigInt::one() << 257_u32) + 1_u8;
    for numerator in [
        BigInt::from(0),
        BigInt::from(12),
        -&wide * 90_u8,
        &wide * 12_u8,
    ] {
        assert_eq!(
            Rational::reduce_parts(&integer(&numerator), &Integer::zero(), None),
            Err(RationalError::ZeroDenominator(ZeroDenominator))
        );
        for denominator in [
            BigInt::from(1),
            BigInt::from(-8),
            &wide * 42_u8,
            -&wide * 150_u8,
        ] {
            check_oracle(&numerator, &denominator);
        }
    }
}

#[test]
#[trace("FR-416-AC-4")]
fn rational_reduction_preserves_failure_details() {
    use crate::{CancelCause, IntegerError, PhysicalStop, SemanticStop, Stop, Undefined};

    let finish = crate::rational::finish_reduction;
    assert_eq!(
        finish(Err(IntegerError::Allocation { requested: 64 }.into())),
        Err(Stop::Physical(PhysicalStop::Allocation {
            requested_bytes: 64
        }))
    );
    assert_eq!(
        finish(Err(IntegerError::Cancelled(CancelCause::Deadline).into())),
        Err(Stop::Cancelled {
            cause: CancelCause::Deadline
        })
    );
    assert_eq!(
        finish(Rational::reduce_parts(
            &Integer::one(),
            &Integer::zero(),
            None
        )),
        Err(Stop::Semantic(SemanticStop::Undefined(
            Undefined::DivisionByZero
        )))
    );
}
