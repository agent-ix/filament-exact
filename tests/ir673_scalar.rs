// SPDX-License-Identifier: AGPL-3.0-or-later
//! Integer and rational value semantics through the caller's accounting cursor.

use filament_exact::accounting_v2::{EventDescriptor, EventKind, EventLocus, SelectedAccount};
use filament_exact::{
    evaluate_integer_arithmetic_v2, evaluate_rational_arithmetic_v2, order_numbers_v2,
    order_numbers_v2_grants, Integer, IntegerArithmetic, IntegerInterval, LimitKind,
    OrderedOperands, OrderingOperator, Outcome, Rational, RationalArithmetic, RationalDomain,
    Reservation, ReservationDenied, ScalarLimits, Undefined,
};

struct Permit;

impl Reservation for Permit {
    fn reserve(&mut self, _bytes: usize) -> Result<(), ReservationDenied> {
        Ok(())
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
        work_units: u64::MAX,
        result_units: u64::MAX,
        projection_bytes: u64::MAX,
    }
}

fn event(kind: EventKind, ordinal: u64) -> EventDescriptor {
    EventDescriptor {
        kind,
        stream_ordinal: ordinal,
        phase_block: None,
        locus: EventLocus::RoutePosition { route: 67, ordinal },
    }
}

fn new_account() -> SelectedAccount {
    SelectedAccount::new(limits(), event(EventKind::ScalarSize, 0)).unwrap()
}

fn n(value: i64) -> Integer {
    Integer::from(value)
}

fn r(numerator: i64, denominator: i64) -> Rational {
    Rational::new(n(numerator), n(denominator)).unwrap()
}

#[test]
fn integer_arithmetic_cursor_returns_exact_results() {
    let (a, b, c, d, negative) = (n(1000), n(999), n(255), n(255), n(-5));
    let cases = [
        (IntegerArithmetic::Add(&a, &b), n(1999)),
        (IntegerArithmetic::Subtract(&a, &b), n(1)),
        (IntegerArithmetic::Multiply(&c, &d), n(65025)),
        (IntegerArithmetic::Negate(&negative), n(5)),
    ];
    for (operation, expected) in cases {
        let mut account = new_account();
        let mut cursor = account.cursor();
        let actual =
            evaluate_integer_arithmetic_v2(operation, None, &mut cursor, event(EventKind::Span, 1))
                .expect("integer operation");
        assert_eq!(actual, expected);
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(1));
        assert_eq!(cursor.pending(), &event(EventKind::Span, 1));
    }
}

#[test]
fn rational_arithmetic_cursor_returns_exact_results() {
    let (a, b, c, d, e, f, negative) = (
        r(5, 7),
        r(4, 7),
        r(2, 3),
        r(3, 2),
        r(3, 4),
        r(5, 7),
        r(-5, 8),
    );
    let cases = [
        (RationalArithmetic::Add(&a, &b), r(9, 7)),
        (RationalArithmetic::Subtract(&a, &b), r(1, 7)),
        (RationalArithmetic::Multiply(&c, &d), r(1, 1)),
        (RationalArithmetic::Divide(&e, &f), r(21, 20)),
        (RationalArithmetic::Negate(&negative), r(5, 8)),
    ];
    for (operation, expected) in cases {
        let grants = filament_exact::rational_arithmetic_unretained_v2_grants(operation).unwrap();
        let mut account = new_account();
        let mut cursor = account.cursor();
        let actual = evaluate_rational_arithmetic_v2(
            operation,
            None,
            &mut cursor,
            event(EventKind::Span, grants + 1),
            &mut Permit,
        )
        .expect("rational operation");
        assert_eq!(actual, Outcome::Completed(expected));
        assert_eq!(cursor.pending(), &event(EventKind::Span, grants + 1));
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(1));
    }
}

#[test]
fn rational_cursor_keeps_undefined_and_domain_refusal_semantics() {
    let zero = r(0, 1);
    let numerator = r(1, 2);
    let mut account = new_account();
    let mut cursor = account.cursor();
    assert_eq!(
        evaluate_rational_arithmetic_v2(
            RationalArithmetic::Divide(&numerator, &zero),
            None,
            &mut cursor,
            event(EventKind::Span, 1),
            &mut Permit,
        )
        .unwrap(),
        Outcome::Undefined(Undefined::DivisionByZero)
    );
    assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
    assert_eq!(cursor.pending(), &event(EventKind::ScalarSize, 0));

    let target = RationalDomain::new(
        IntegerInterval::new(n(0), n(1)).unwrap(),
        IntegerInterval::new(n(1), n(2)).unwrap(),
    )
    .unwrap();
    let one = r(1, 1);
    let three = r(3, 1);
    let grants = filament_exact::rational_arithmetic_unretained_v2_grants(
        RationalArithmetic::Divide(&one, &three),
    )
    .unwrap();
    let mut account = new_account();
    let mut cursor = account.cursor();
    let refused = evaluate_rational_arithmetic_v2(
        RationalArithmetic::Divide(&one, &three),
        Some(&target),
        &mut cursor,
        event(EventKind::Span, grants + 1),
        &mut Permit,
    )
    .expect("domain refusal is a value outcome");
    assert_eq!(
        refused,
        Outcome::Refused(filament_exact::Refusal::RationalOutOfDomain {
            target: Box::new(target)
        })
    );
    assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
    assert_eq!(cursor.pending().kind, EventKind::ResultRetention);
    assert_eq!(cursor.pending().stream_ordinal, grants);
}

#[test]
fn scalar_ordering_cursor_matches_exact_order() {
    let left_integer = n(2);
    let right_integer = n(3);
    let operands = OrderedOperands::Integers(&left_integer, &right_integer);
    let grants = order_numbers_v2_grants(operands).unwrap();
    let mut account = new_account();
    let mut cursor = account.cursor();
    assert!(order_numbers_v2(
        OrderingOperator::Less,
        operands,
        &mut cursor,
        |ordinal| event(EventKind::Span, ordinal),
        &mut Permit,
    )
    .unwrap());
    assert_eq!(cursor.pending().stream_ordinal, grants);

    let left_rational = r(7, 3);
    let right_rational = r(5, 8);
    let operands = OrderedOperands::Rationals(&left_rational, &right_rational);
    let grants = order_numbers_v2_grants(operands).unwrap();
    let mut account = new_account();
    let mut cursor = account.cursor();
    assert!(!order_numbers_v2(
        OrderingOperator::Less,
        operands,
        &mut cursor,
        |ordinal| event(EventKind::Span, ordinal),
        &mut Permit,
    )
    .unwrap());
    assert_eq!(cursor.pending().stream_ordinal, grants);
}

#[test]
fn rational_constructor_reduces_sign_and_zero() {
    for (a, b, expected_numerator, expected_denominator) in [
        (4, 8, 1, 2),
        (-4, -8, 1, 2),
        (1, -2, -1, 2),
        (0, 5, 0, 1),
        (0, -5, 0, 1),
    ] {
        let value = r(a, b);
        assert_eq!(
            (value.numerator(), value.denominator()),
            (&n(expected_numerator), &n(expected_denominator))
        );
    }
}
