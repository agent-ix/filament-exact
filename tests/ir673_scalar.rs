// SPDX-License-Identifier: AGPL-3.0-or-later
//! Public scalar boundary and direct atom evidence for IR-673.

use std::num::NonZeroU64;

use filament_exact::{
    evaluate_integer_arithmetic as integer_op, evaluate_rational_arithmetic as rational_op,
    order_numbers, ChargePoint, InjectedDenial, Integer, IntegerArithmetic, IntegerInterval,
    LimitKind, Bounds, OrderedOperands, OrderingOperator, Outcome, Rational, RationalArithmetic,
    RationalDomain, Refusal, ValueLimits, Undefined,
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

fn denied<T>(
    outcome: Outcome<T>,
    meter: &Bounds,
    point: ChargePoint,
    prior: &[ChargePoint],
    bits: u64,
    consumed: u64,
    next: u64,
) {
    let Outcome::Incomplete(incomplete) = outcome else {
        panic!("expected Incomplete")
    };
    assert_eq!(
        (
            incomplete.charge_point,
            incomplete.limit_kind,
            incomplete.limit,
            incomplete.consumed,
            incomplete.next_charge
        ),
        (
            point,
            LimitKind::IntegerBits,
            bits,
            consumed,
            Integer::from(next)
        )
    );
    assert_eq!(
        meter
            .admitted_charges()
            .iter()
            .map(|charge| charge.point)
            .collect::<Vec<_>>(),
        prior
    );
    let _ = prior;
    assert_eq!(meter.consumed(LimitKind::IntegerBits), consumed);
    assert_eq!(meter.consumed(LimitKind::ResultUnits), 0);
}

fn assert_exact_counters(meter: &Bounds, expected: [u64; 10]) {
    for (kind, amount) in LimitKind::ALL.into_iter().zip(expected) {
        assert_eq!(meter.consumed(kind), amount, "{kind:?}");
    }
}





/// Trace: TC-910, FR-362-AC-12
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

/// Trace: TC-910, FR-362-AC-13
#[test]
fn rational_domain_refuses_denominator_outside_interval() {
    let target = domain(0, 1, 1, 2);
    assert!(!target.contains(&r(1, 3)));
    let mut m = meter();
    assert_eq!(
        rational_op(
            RationalArithmetic::Divide(&r(1, 1), &r(3, 1)),
            Some(&target),
            &mut m
        ),
        Outcome::Stopped(filament_exact::Stop::Semantic(filament_exact::SemanticStop::Refused(Refusal::RationalOutOfDomain {
            target: Box::new(target.clone())
        })))
    );
    assert_eq!(
        rational_op(
            RationalArithmetic::Divide(&r(1, 1), &r(3, 1)),
            None,
            &mut meter()
        )
        .completed(),
        Some(r(1, 3))
    );
}
