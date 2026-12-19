// SPDX-License-Identifier: AGPL-3.0-or-later
//! Public scalar boundary and direct atom evidence for IR-673.

use ix_trace_rs::trace;
use std::prelude::v1::*;

use filament_exact::{
    evaluate_integer_arithmetic as integer_op, evaluate_rational_arithmetic as rational_op,
    order_numbers, Bounds, Integer, IntegerArithmetic, IntegerInterval, LimitKind, OrderedOperands,
    OrderingOperator, Outcome, Rational, RationalArithmetic, RationalDomain, Refusal, Undefined,
    ValueLimits,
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

fn meter() -> Bounds {
    Bounds::new(limits(), filament_exact::Cancel::new())
}

fn n(v: i64) -> Integer {
    Integer::from(v)
}

fn r(a: i64, b: i64) -> Rational {
    Rational::new(n(a), n(b)).unwrap()
}

fn interval(a: i64, b: i64) -> IntegerInterval {
    IntegerInterval::new(n(a), n(b)).unwrap()
}

fn domain(a: i64, b: i64, c: i64, d: i64) -> RationalDomain {
    RationalDomain::new(interval(a, b), interval(c, d)).unwrap()
}

#[trace("FR-362-AC-12", "TC-910")]
#[test]
fn rational_constructor_reduces_sign_and_zero() {
    for (a, b, c, d) in [
        (4, 8, 1, 2),
        (-4, -8, 1, 2),
        (1, -2, -1, 2),
        (0, 5, 0, 1),
        (0, -5, 0, 1),
    ] {
        let value = r(a, b);
        assert_eq!((value.numerator(), value.denominator()), (&n(c), &n(d)));
    }
}

#[trace("FR-362-AC-13", "TC-910")]
#[test]
fn rational_domain_refuses_denominator_outside_interval() {
    let target = domain(0, 1, 1, 2);
    assert!(!target.contains(&r(1, 3)));
    let mut m = meter();
    assert_eq!(
        rational_op(
            RationalArithmetic::Divide(&r(1, 1), &r(3, 1)),
            Some(&target),
            &mut m,
            &filament_exact::StorageBudget::new(filament_exact::StorageClass::Workspace, 1 << 30)
        ),
        Outcome::Stopped(filament_exact::Stop::Semantic(
            filament_exact::SemanticStop::Refused(Refusal::RationalOutOfDomain {
                target: crate::StorageBox::new(target.clone())
            })
        ))
    );
    assert_eq!(
        rational_op(
            RationalArithmetic::Divide(&r(1, 1), &r(3, 1)),
            None,
            &mut meter(),
            &filament_exact::StorageBudget::new(filament_exact::StorageClass::Workspace, 1 << 30)
        )
        .completed(),
        Some(r(1, 3))
    );
}
