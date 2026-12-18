// SPDX-License-Identifier: AGPL-3.0-or-later
//! Rational normalization on the cursor without result retention.
//!
//! The work counts are derived by hand from the `RationalGcd` envelope, not
//! read from the implementation. For operands of at most `b` bits the compute
//! blocks are `ceil(64 (b + 1)^3 / 256)` and the capacity is
//! `(2b + 2)(16 D + 16) + 8 L + 8 (L + 1)` bytes with `L = ceil(b / 32)` limbs
//! and `D = ceil(L / 2)` digits, in blocks of 512 bytes.
//!
//! `12/18` has `b = 5`: 54 compute blocks and 408 bytes (one capacity block),
//! 55 work grants. `6/8` has `b = 4`: 32 compute blocks and 344 bytes, 33
//! grants. `0/5` has `b = 3`: 16 compute blocks and 280 bytes, 17 grants.
//! `3 * 2^20 / 2^39` has `b = 40`: `L = 2`, `D = 1`, 82 * 32 + 16 + 24 = 2,664
//! bytes (6 capacity blocks) and `ceil(41^3 / 4) = 17,231` compute blocks:
//! 17,237 grants.

use std::cell::Cell;

use filament_exact::accounting_v2::{
    AdmissionResult, BulkPhase, Counter, Cursor, EventDescriptor, EventKind, EventLocus,
    GrantRequest, PreflightOutcome, PreflightStop, SelectedAccount,
};
use filament_exact::{
    normalize_rational_unretained_v2, normalize_rational_unretained_v2_grants,
    normalize_rational_unretained_v2_with_funding, Cancel, CancelCause, Integer, IntegerInterval,
    LimitKind, Outcome, Rational, RationalDomain, RationalV2Error, Refusal, Reservation,
    ReservationDenied, ScalarLimits, Undefined, V2Funded, ValueFundingRequest,
};
use ix_trace_rs::trace;
use num_bigint::BigInt;
use num_traits::One;

struct Permit;

impl Reservation for Permit {
    fn reserve(&mut self, _bytes: usize) -> Result<(), ReservationDenied> {
        Ok(())
    }
}

fn event(kind: EventKind, ordinal: u64, block: Option<u64>) -> EventDescriptor {
    EventDescriptor {
        kind,
        stream_ordinal: ordinal,
        phase_block: block,
        locus: EventLocus::RoutePosition {
            route: 9,
            ordinal: 0,
        },
    }
}

/// The owner's next event: its own result retention at `ordinal`.
fn owner(ordinal: u64) -> EventDescriptor {
    event(EventKind::ResultRetention, ordinal, None)
}

fn start() -> EventDescriptor {
    event(EventKind::BulkCapacity(BulkPhase::RationalGcd), 0, Some(0))
}

fn limits(work: u64) -> ScalarLimits {
    ScalarLimits {
        integer_bits: u64::MAX,
        decimal_digits: u64::MAX,
        scale_expansion: u64::MAX,
        text_input_bytes: u64::MAX,
        text_scalars: u64::MAX,
        normalized_scalars: u64::MAX,
        unit_edges: u64::MAX,
        value_occurrences: u64::MAX,
        work_units: work,
        result_units: u64::MAX,
        projection_bytes: u64::MAX,
    }
}

fn consumed(cursor: &Cursor<'_>, kind: LimitKind) -> u64 {
    cursor.snapshot().consumed(kind).expect("counter")
}

fn integer(value: i64) -> Integer {
    Integer::from(value)
}

fn reference(numerator: &Integer, denominator: &Integer) -> Rational {
    Rational::new(numerator.clone(), denominator.clone()).expect("nonzero denominator")
}

fn completed(outcome: Outcome<Rational>) -> Rational {
    outcome.completed().expect("completed value")
}

fn normalize(
    numerator: &Integer,
    denominator: &Integer,
    limits: ScalarLimits,
    grants: u64,
) -> (Result<Outcome<Rational>, RationalV2Error>, SelectedAccount) {
    let mut account = SelectedAccount::new(limits, start()).expect("account");
    let result = normalize_rational_unretained_v2(
        numerator,
        denominator,
        None,
        &mut account.cursor(),
        owner(grants),
        &mut Permit,
    );
    (result, account)
}

#[test]
#[trace("FR-418-AC-2")]
fn grants_are_hand_pinned_and_the_last_ends_at_the_owner() {
    let (twelve, eighteen) = (integer(12), integer(18));
    assert_eq!(
        normalize_rational_unretained_v2_grants(&twelve, &eighteen),
        Ok(55)
    );
    let (result, mut account) = normalize(&twelve, &eighteen, limits(55), 55);
    assert_eq!(completed(result.unwrap()), reference(&twelve, &eighteen));
    let cursor = account.cursor();
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 55);
    assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);
    assert_eq!(consumed(&cursor, LimitKind::IntegerBits), 5);
    assert_eq!(cursor.pending(), &owner(55));

    for (numerator, denominator, grants) in [(6, 8, 33), (0, 5, 17), (-6, -8, 33)] {
        let (numerator, denominator) = (integer(numerator), integer(denominator));
        assert_eq!(
            normalize_rational_unretained_v2_grants(&numerator, &denominator),
            Ok(grants)
        );
        let (result, mut account) = normalize(&numerator, &denominator, limits(grants), grants);
        assert_eq!(
            completed(result.unwrap()),
            reference(&numerator, &denominator)
        );
        assert_eq!(consumed(&account.cursor(), LimitKind::WorkUnits), grants);
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn the_last_work_grant_is_denied_one_short_and_admitted_exactly() {
    let (twelve, eighteen) = (integer(12), integer(18));
    let (short, mut account) = normalize(&twelve, &eighteen, limits(54), 55);
    let Err(RationalV2Error::Admission(AdmissionResult::Denied(denial))) = short else {
        panic!("54 W cannot pay 55 grants");
    };
    assert_eq!(
        denial.event.kind,
        EventKind::BulkCompute(BulkPhase::RationalGcd)
    );
    assert_eq!(denial.event.phase_block, Some(53));
    assert_eq!(denial.event.stream_ordinal, 54);
    assert_eq!(denial.denied.counter, Counter::Work);
    let cursor = account.cursor();
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 54);
    assert_eq!(cursor.pending().stream_ordinal, 54);

    // 3 * 2^20 / 2^39: six capacity blocks then 17,231 compute blocks.
    let numerator = Integer::from_big(BigInt::from(3) << 20_usize);
    let denominator = Integer::from_big(BigInt::one() << 39_usize);
    assert_eq!(
        normalize_rational_unretained_v2_grants(&numerator, &denominator),
        Ok(17_237)
    );
    let (exact, mut account) = normalize(&numerator, &denominator, limits(17_237), 17_237);
    assert_eq!(
        completed(exact.unwrap()),
        Rational::new(integer(3), Integer::from_big(BigInt::one() << 19_usize)).unwrap()
    );
    assert_eq!(consumed(&account.cursor(), LimitKind::IntegerBits), 40);
    assert_eq!(account.cursor().pending(), &owner(17_237));
    let (short, _) = normalize(&numerator, &denominator, limits(17_236), 17_237);
    let Err(RationalV2Error::Admission(AdmissionResult::Denied(denial))) = short else {
        panic!("one W short must deny the last grant");
    };
    assert_eq!(denial.event.stream_ordinal, 17_236);
    assert_eq!(denial.event.phase_block, Some(17_230));
}

#[test]
#[trace("FR-418-AC-2")]
fn the_size_gate_rides_on_the_first_grant_and_one_short_denies_before_any_work() {
    let (twelve, eighteen) = (integer(12), integer(18));
    let mut exact = limits(55);
    exact.integer_bits = 5;
    assert!(normalize(&twelve, &eighteen, exact, 55).0.is_ok());

    let mut short = limits(55);
    short.integer_bits = 4;
    let (failure, mut account) = normalize(&twelve, &eighteen, short, 55);
    let Err(RationalV2Error::Preflight(PreflightStop::Denied(denial))) = failure else {
        panic!("one bit short is denied by the size gate");
    };
    assert_eq!(denial.denied.counter, Counter::Size(LimitKind::IntegerBits));
    assert_eq!(denial.denied.next, 5);
    let cursor = account.cursor();
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 0);
    assert_eq!(cursor.pending().stream_ordinal, 0);
}

#[test]
#[trace("FR-418-AC-2")]
fn a_zero_denominator_is_undefined_before_any_grant() {
    let (one, zero) = (integer(1), integer(0));
    assert_eq!(normalize_rational_unretained_v2_grants(&one, &zero), Ok(0));
    let (result, mut account) = normalize(&one, &zero, limits(0), 0);
    assert_eq!(
        result.unwrap(),
        Outcome::Undefined(Undefined::DivisionByZero)
    );
    let cursor = account.cursor();
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 0);
    assert_eq!(consumed(&cursor, LimitKind::IntegerBits), 0);
    assert_eq!(cursor.pending(), &start());
}

#[test]
#[trace("FR-418-AC-2")]
fn a_result_outside_the_domain_is_refused_after_all_grants_with_no_result() {
    let (twelve, eighteen) = (integer(12), integer(18));
    let domain = RationalDomain::new(
        IntegerInterval::new(integer(0), integer(0)).unwrap(),
        IntegerInterval::new(integer(1), integer(10)).unwrap(),
    )
    .unwrap();
    let mut account = SelectedAccount::new(limits(55), start()).expect("account");
    let mut cursor = account.cursor();
    let outcome = normalize_rational_unretained_v2(
        &twelve,
        &eighteen,
        Some(&domain),
        &mut cursor,
        owner(55),
        &mut Permit,
    )
    .expect("a refusal is a value");
    assert!(matches!(
        outcome,
        Outcome::Refused(Refusal::RationalOutOfDomain { .. })
    ));
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 55);
    assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);
    assert_eq!(cursor.pending(), &owner(55));
}

#[test]
#[trace("FR-418-AC-2")]
fn the_pending_kind_is_not_compared_and_the_retaining_entry_adds_one_result() {
    let (six, eight) = (integer(6), integer(8));
    for first in [
        event(EventKind::Span, 0, None),
        owner(0),
        event(EventKind::ScalarSize, 0, None),
    ] {
        let mut account = SelectedAccount::new(limits(33), first).expect("account");
        let value = normalize_rational_unretained_v2(
            &six,
            &eight,
            None,
            &mut account.cursor(),
            owner(33),
            &mut Permit,
        )
        .unwrap();
        assert_eq!(completed(value), reference(&six, &eight));
        assert_eq!(consumed(&account.cursor(), LimitKind::WorkUnits), 33);
    }

    // Only the ordinal is checked.
    let mut account = SelectedAccount::new(limits(33), start()).expect("account");
    let failure = normalize_rational_unretained_v2(
        &six,
        &eight,
        None,
        &mut account.cursor(),
        owner(7),
        &mut Permit,
    );
    assert!(matches!(
        failure,
        Err(RationalV2Error::Preflight(PreflightStop::Invalid(_)))
    ));

    // The retaining normalization pays the same grants and one result.
    let mut account = SelectedAccount::new(limits(33), start()).expect("account");
    let mut cursor = account.cursor();
    let value = Rational::new_v2(
        &six,
        &eight,
        &mut cursor,
        event(EventKind::Span, 34, None),
        &mut Permit,
    )
    .unwrap();
    assert_eq!(value, reference(&six, &eight));
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 33);
    assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 1);
}

#[test]
#[trace("FR-418-AC-2")]
fn the_owner_retains_a_normalized_value_once() {
    let (six, eight) = (integer(6), integer(8));
    let mut account = SelectedAccount::new(limits(33), start()).expect("account");
    let mut cursor = account.cursor();
    let value =
        normalize_rational_unretained_v2(&six, &eight, None, &mut cursor, owner(33), &mut Permit)
            .unwrap();
    assert_eq!(completed(value), reference(&six, &eight));
    assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);
    let pending = cursor.pending().clone();
    let PreflightOutcome::Ready(token) = cursor.preflight(GrantRequest {
        event: pending,
        next_pending: event(EventKind::Span, 34, None),
        work: 0,
        results: 1,
        projection: 0,
        sizes: Vec::new(),
    }) else {
        panic!("the owner's retention preflights");
    };
    assert!(matches!(cursor.commit(token), AdmissionResult::Granted(_)));
    assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 1);
}

#[test]
#[trace("FR-418-AC-2")]
fn cancellation_stops_before_any_grant() {
    let (twelve, eighteen) = (integer(12), integer(18));
    let cancel = Cancel::new();
    cancel.cancel(CancelCause::Requested);
    let mut account = SelectedAccount::new(limits(55), start())
        .expect("account")
        .with_cancel(cancel);
    let failure = normalize_rational_unretained_v2(
        &twelve,
        &eighteen,
        None,
        &mut account.cursor(),
        owner(55),
        &mut Permit,
    );
    assert!(matches!(
        failure,
        Err(RationalV2Error::Preflight(PreflightStop::Cancelled(_)))
    ));
    assert_eq!(consumed(&account.cursor(), LimitKind::WorkUnits), 0);
}

#[test]
#[trace("FR-418-AC-2")]
fn native_funding_refusal_returns_the_callers_error_unchanged() {
    let (six, eight) = (integer(6), integer(8));
    let requests = Cell::new(0_u64);
    let mut account = SelectedAccount::new(limits(33), start()).expect("account");
    let value = normalize_rational_unretained_v2_with_funding(
        &six,
        &eight,
        None,
        &mut account.cursor(),
        owner(33),
        &mut |_request: ValueFundingRequest| -> Result<(), &'static str> {
            requests.set(requests.get() + 1);
            Ok(())
        },
    )
    .expect("funded");
    assert_eq!(completed(value), reference(&six, &eight));
    assert!(requests.get() > 0);

    let seen = Cell::new(0_u64);
    let mut account = SelectedAccount::new(limits(33), start()).expect("account");
    let mut cursor = account.cursor();
    let result = normalize_rational_unretained_v2_with_funding(
        &six,
        &eight,
        None,
        &mut cursor,
        owner(33),
        &mut |_request: ValueFundingRequest| -> Result<(), &'static str> {
            seen.set(seen.get() + 1);
            if seen.get() == requests.get() {
                Err("caller refused")
            } else {
                Ok(())
            }
        },
    );
    assert_eq!(result, Err(V2Funded::Funding("caller refused")));
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 33);
    assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);
}

#[test]
#[trace("FR-418-AC-2")]
fn normalization_agrees_with_the_reference_for_signs_and_large_parts() {
    let wide = Integer::from_big((BigInt::one() << 100_usize) - 7);
    let cases = [
        (integer(-6), integer(8)),
        (integer(6), integer(-8)),
        (integer(-6), integer(-8)),
        (integer(0), integer(-5)),
        (integer(7), integer(1)),
        (wide.clone(), integer(14)),
        (Integer::from_big(BigInt::from(1) << 60_usize), wide),
    ];
    for (numerator, denominator) in cases {
        let grants = normalize_rational_unretained_v2_grants(&numerator, &denominator).unwrap();
        let (result, _) = normalize(&numerator, &denominator, limits(grants), grants);
        assert_eq!(
            completed(result.unwrap()),
            reference(&numerator, &denominator)
        );
    }
}
