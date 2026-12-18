// SPDX-License-Identifier: AGPL-3.0-or-later
//! The domain refusal of the unretained rational routes runs on the caller's
//! native channel: the membership test and the copy of the domain into the
//! refusal target are shown to `before` once, in order, after a cancellation
//! poll, and the grants are already paid.
//!
//! The refused value is `5/2` (or `5/6`) against numerator `[-1, 1]` and
//! denominator `[1, 3]`. The membership of `5`: `-1` against `5` differs in
//! sign (one `Work`), `5` against `1` is a `Work` and, over one limb, one
//! more (3 in all), and the numerator interval fails so the denominator is
//! never tested. The target copy is the domain's `Work`; each interval's
//! `Work`, then for each bound a `Work` and `InitializeInteger { 0, 1 }`; and
//! the box's `Work` and a `Reserve` of the domain's size.

use filament_exact::accounting_v2::{EventDescriptor, EventKind, EventLocus, SelectedAccount};
use filament_exact::{
    evaluate_rational_arithmetic_unretained_v2_with_funding,
    evaluate_rational_pow_unretained_v2_with_funding, normalize_rational_unretained_v2_grants,
    normalize_rational_unretained_v2_with_funding, rational_arithmetic_unretained_v2_grants,
    rational_pow_unretained_v2_grants, Cancel, CancelCause, Integer, IntegerInterval, LimitKind,
    Outcome, Rational, RationalArithmetic, RationalArithmeticV2Error, RationalDomain,
    RationalPowV2Error, RationalV2Error, Refusal, ScalarLimits, V2Funded, ValueFundingRequest,
};
use ix_trace_rs::trace;

fn event(kind: EventKind, ordinal: u64) -> EventDescriptor {
    EventDescriptor {
        kind,
        stream_ordinal: ordinal,
        phase_block: None,
        locus: EventLocus::RoutePosition {
            route: 9,
            ordinal: 0,
        },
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

fn domain() -> RationalDomain {
    RationalDomain::new(
        IntegerInterval::new(Integer::from(-1_i64), Integer::from(1_i64)).unwrap(),
        IntegerInterval::new(Integer::one(), Integer::from(3_i64)).unwrap(),
    )
    .unwrap()
}

fn ratio(numerator: i64, denominator: i64) -> Rational {
    Rational::new(Integer::from(numerator), Integer::from(denominator)).expect("nonzero")
}

const WORK: ValueFundingRequest = ValueFundingRequest::Work { units: 1 };
const INIT: ValueFundingRequest = ValueFundingRequest::InitializeInteger {
    previous_limbs32: 0,
    initialized_limbs32: 1,
};

/// The requests of the domain check of a value whose numerator is `5`.
fn domain_phase() -> Vec<ValueFundingRequest> {
    vec![
        // Membership: -1 against 5, then 5 against 1 and its one limb.
        WORK,
        WORK,
        WORK,
        // The domain, its numerator interval and each bound.
        WORK,
        WORK,
        WORK,
        INIT,
        WORK,
        INIT,
        // The denominator interval and each bound.
        WORK,
        WORK,
        INIT,
        WORK,
        INIT,
        // The box.
        WORK,
        ValueFundingRequest::Reserve {
            bytes: core::mem::size_of::<RationalDomain>(),
        },
    ]
}

/// How a route ended.
#[derive(Debug, Eq, PartialEq)]
enum Ended {
    Refused,
    Completed,
    Funding(&'static str),
    Cancelled,
    Other(String),
}

/// One route under one funding script: the requests it showed, how it ended
/// and the pending ordinal and the grants it was planned for.
struct Run {
    seen: Vec<ValueFundingRequest>,
    ended: Ended,
    pending: u64,
    grants: u64,
}

type Route = fn(
    Option<&RationalDomain>,
    &Cancel,
    &mut Vec<ValueFundingRequest>,
    Option<usize>,
    Option<usize>,
) -> (Ended, u64, u64);

/// Run `route` showing each request to a script that refuses the request at
/// `refuse_at` and cancels while showing the one at `cancel_at`.
fn run(
    route: Route,
    domain: Option<&RationalDomain>,
    refuse_at: Option<usize>,
    cancel_at: Option<usize>,
) -> Run {
    let mut seen = Vec::new();
    let (ended, pending, grants) = route(domain, &Cancel::new(), &mut seen, refuse_at, cancel_at);
    Run {
        seen,
        ended,
        pending,
        grants,
    }
}

fn script<'a>(
    seen: &'a mut Vec<ValueFundingRequest>,
    cancel: &'a Cancel,
    refuse_at: Option<usize>,
    cancel_at: Option<usize>,
) -> impl FnMut(ValueFundingRequest) -> Result<(), &'static str> + 'a {
    move |request| {
        let index = seen.len();
        seen.push(request);
        if cancel_at == Some(index) {
            cancel.cancel(CancelCause::Deadline);
        }
        if refuse_at == Some(index) {
            Err("caller refused")
        } else {
            Ok(())
        }
    }
}

fn normalize_route(
    domain: Option<&RationalDomain>,
    cancel: &Cancel,
    seen: &mut Vec<ValueFundingRequest>,
    refuse_at: Option<usize>,
    cancel_at: Option<usize>,
) -> (Ended, u64, u64) {
    let (numerator, denominator) = (Integer::from(10_i64), Integer::from(4_i64));
    let grants = normalize_rational_unretained_v2_grants(&numerator, &denominator).unwrap();
    let mut account = SelectedAccount::new(limits(), event(EventKind::ScalarSize, 0))
        .unwrap()
        .with_cancel(cancel.clone());
    let mut cursor = account.cursor();
    let mut before = script(seen, cancel, refuse_at, cancel_at);
    let result = normalize_rational_unretained_v2_with_funding(
        &numerator,
        &denominator,
        domain,
        &mut cursor,
        event(EventKind::ResultRetention, grants),
        &mut before,
    );
    let ended = match result {
        Ok(Outcome::Refused(Refusal::RationalOutOfDomain { .. })) => Ended::Refused,
        Ok(Outcome::Completed(_)) => Ended::Completed,
        Err(V2Funded::Funding(error)) => Ended::Funding(error),
        Err(V2Funded::Accounting(RationalV2Error::CancellationObserved)) => Ended::Cancelled,
        other => Ended::Other(format!("{other:?}")),
    };
    (ended, cursor.pending().stream_ordinal, grants)
}

fn arithmetic_route(
    domain: Option<&RationalDomain>,
    cancel: &Cancel,
    seen: &mut Vec<ValueFundingRequest>,
    refuse_at: Option<usize>,
    cancel_at: Option<usize>,
) -> (Ended, u64, u64) {
    let (half, third) = (ratio(1, 2), ratio(1, 3));
    let operation = RationalArithmetic::Add(&half, &third);
    let grants = rational_arithmetic_unretained_v2_grants(operation).unwrap();
    let mut account = SelectedAccount::new(limits(), event(EventKind::ScalarSize, 0))
        .unwrap()
        .with_cancel(cancel.clone());
    let mut cursor = account.cursor();
    let mut before = script(seen, cancel, refuse_at, cancel_at);
    let result = evaluate_rational_arithmetic_unretained_v2_with_funding(
        operation,
        domain,
        &mut cursor,
        event(EventKind::ResultRetention, grants),
        &mut before,
    );
    let ended = match result {
        Ok(Outcome::Refused(Refusal::RationalOutOfDomain { .. })) => Ended::Refused,
        Ok(Outcome::Completed(_)) => Ended::Completed,
        Err(V2Funded::Funding(error)) => Ended::Funding(error),
        Err(V2Funded::Accounting(RationalArithmeticV2Error::Normalization(
            RationalV2Error::CancellationObserved,
        ))) => Ended::Cancelled,
        other => Ended::Other(format!("{other:?}")),
    };
    (ended, cursor.pending().stream_ordinal, grants)
}

fn pow_route(
    domain: Option<&RationalDomain>,
    cancel: &Cancel,
    seen: &mut Vec<ValueFundingRequest>,
    refuse_at: Option<usize>,
    cancel_at: Option<usize>,
) -> (Ended, u64, u64) {
    let (base, exponent) = (ratio(5, 2), Integer::one());
    let grants = rational_pow_unretained_v2_grants(&base, &exponent).unwrap();
    let mut account = SelectedAccount::new(limits(), event(EventKind::ScalarSize, 0))
        .unwrap()
        .with_cancel(cancel.clone());
    let mut cursor = account.cursor();
    let mut before = script(seen, cancel, refuse_at, cancel_at);
    let result = evaluate_rational_pow_unretained_v2_with_funding(
        &base,
        &exponent,
        domain,
        &mut cursor,
        event(EventKind::ResultRetention, grants),
        &mut before,
    );
    let ended = match result {
        Ok(Outcome::Refused(Refusal::RationalOutOfDomain { .. })) => Ended::Refused,
        Ok(Outcome::Completed(_)) => Ended::Completed,
        Err(V2Funded::Funding(error)) => Ended::Funding(error),
        Err(V2Funded::Accounting(RationalPowV2Error::CancellationObserved)) => Ended::Cancelled,
        other => Ended::Other(format!("{other:?}")),
    };
    (ended, cursor.pending().stream_ordinal, grants)
}

const ROUTES: [(&str, Route); 3] = [
    ("normalize", normalize_route),
    ("arithmetic", arithmetic_route),
    ("pow", pow_route),
];

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn a_domain_refusal_shows_the_membership_and_target_copy_requests_after_the_kernel() {
    let domain = domain();
    for (name, route) in ROUTES {
        let base = run(route, None, None, None);
        assert_eq!(base.ended, Ended::Completed, "{name}");
        let refused = run(route, Some(&domain), None, None);
        assert_eq!(refused.ended, Ended::Refused, "{name}");
        assert_eq!(
            &refused.seen[..base.seen.len()],
            &base.seen[..],
            "{name}: the kernel's requests are unchanged"
        );
        assert_eq!(
            &refused.seen[base.seen.len()..],
            &domain_phase()[..],
            "{name}: membership then the target copy"
        );
        assert_eq!(refused.pending, refused.grants, "{name}: every grant made");
    }
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn a_member_shows_the_membership_requests_and_no_copy() {
    // 5/2 and 5/6 are members of numerator [-5, 5], denominator [1, 6].
    let wide = RationalDomain::new(
        IntegerInterval::new(Integer::from(-5_i64), Integer::from(5_i64)).unwrap(),
        IntegerInterval::new(Integer::one(), Integer::from(6_i64)).unwrap(),
    )
    .unwrap();
    for (name, route) in ROUTES {
        let base = run(route, None, None, None);
        let member = run(route, Some(&wide), None, None);
        assert_eq!(member.ended, Ended::Completed, "{name}");
        let extra = &member.seen[base.seen.len()..];
        assert!(!extra.is_empty(), "{name}: membership is shown");
        assert!(
            extra.iter().all(|request| *request == WORK),
            "{name}: comparisons only, no copy: {extra:?}"
        );
    }
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn a_refusal_at_each_domain_request_returns_the_callers_error_with_grants_paid() {
    let domain = domain();
    for (name, route) in ROUTES {
        let base = run(route, None, None, None).seen.len();
        for offset in 0..domain_phase().len() {
            let refused = run(route, Some(&domain), Some(base + offset), None);
            assert_eq!(
                refused.ended,
                Ended::Funding("caller refused"),
                "{name} request {offset}"
            );
            assert_eq!(refused.seen.len(), base + offset + 1, "{name} {offset}");
            assert_eq!(refused.pending, refused.grants, "{name}: grants paid");
        }
    }
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn cancellation_between_the_membership_and_the_copy_stops_before_the_copy() {
    let domain = domain();
    for (name, route) in ROUTES {
        let base = run(route, None, None, None).seen.len();
        // Cancelled while the last membership request is shown: the copy's
        // first request is never shown.
        let cancelled = run(route, Some(&domain), None, Some(base + 2));
        assert_eq!(cancelled.ended, Ended::Cancelled, "{name}");
        assert_eq!(cancelled.seen.len(), base + 3, "{name}");
        assert_eq!(cancelled.pending, cancelled.grants, "{name}: grants paid");
        // Cancelled while the copy runs: no later request is shown.
        let during = run(route, Some(&domain), None, Some(base + 5));
        assert_eq!(during.ended, Ended::Cancelled, "{name}");
        assert_eq!(during.seen.len(), base + 6, "{name}");
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn the_consumed_limits_are_untouched_by_the_domain_phase() {
    // The domain check pays no logical event: W and R are those of the grants.
    let domain = domain();
    let mut seen = Vec::new();
    let mut account = SelectedAccount::new(limits(), event(EventKind::ScalarSize, 0)).unwrap();
    let mut cursor = account.cursor();
    let (numerator, denominator) = (Integer::from(10_i64), Integer::from(4_i64));
    let grants = normalize_rational_unretained_v2_grants(&numerator, &denominator).unwrap();
    let cancel = Cancel::new();
    let mut before = script(&mut seen, &cancel, None, None);
    let outcome = normalize_rational_unretained_v2_with_funding(
        &numerator,
        &denominator,
        Some(&domain),
        &mut cursor,
        event(EventKind::ResultRetention, grants),
        &mut before,
    )
    .expect("refusal is a value");
    assert!(matches!(outcome, Outcome::Refused(_)));
    let consumed = |kind| cursor.snapshot().consumed(kind).expect("counter");
    assert_eq!(consumed(LimitKind::WorkUnits), grants);
    assert_eq!(consumed(LimitKind::ResultUnits), 0);
}
