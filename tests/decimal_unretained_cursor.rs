// SPDX-License-Identifier: AGPL-3.0-or-later
//! Decimal conversion and rounding on the caller's cursor, without the
//! result retention (FR-418-AC-2, FR-418-AC-4).
//!
//! `integer_to_decimal_unretained_v2_with_funding` and
//! `round_decimal_unretained_v2_with_funding` run the chain of the retaining
//! entries up to, and not including, the final retention grant. No result unit
//! is consumed; the Decimal is built on the caller's channel after the last
//! grant, and the owner retains once at the ordinal the cursor is pending at.
//!
//! Every ordinal below is derived by hand from the ordinary grants:
//!
//! - the census of a one-limb integer is two grants, an exact copy, a power of
//!   ten, an arithmetic step and an integer order one each, and a division pair
//!   three;
//! - the retaining routes end with one retention grant, and a scale reduction
//!   first counts the digits of the rounded coefficient (a census, two
//!   grants) to size that retention.
//!
//! So on completion the unretained scale-up and widening chains end exactly
//! one ordinal before the retaining ones, and the unretained scale reduction
//! ends three before, the census and the retention. A refusal never reaches
//! either and ends at the same ordinal.

use std::cell::RefCell;

use filament_exact::accounting_v2::{
    AdmissionResult, Counter, Cursor, DenialRecord, EventDescriptor, EventKind, EventLocus,
    PreflightStop, SelectedAccount,
};
use filament_exact::{
    integer_to_decimal_unretained_v2_with_funding, integer_to_decimal_v2_with_funding,
    round_decimal_unretained_v2_with_funding, round_decimal_v2_with_funding, Cancel, CancelCause,
    Decimal, DecimalResult, DecimalType, DecimalV2Error, DivisionV2Error, Integer,
    IntegerPowV2Error, IntegerSeamV2Error, IntegerV2Error, LimitKind, OrderNumbersV2Error, Outcome,
    RoundingMode, ScalarLimits, V2Funded, ValueFundingRequest,
};
use ix_trace_rs::trace;
use num_bigint::BigInt;
use num_traits::Pow;

fn start() -> EventDescriptor {
    EventDescriptor {
        kind: EventKind::ScalarSize,
        stream_ordinal: 0,
        phase_block: None,
        locus: EventLocus::RoutePosition {
            route: 9,
            ordinal: 0,
        },
    }
}

/// The owner's next event, of a kind the entries never compare.
fn owner(ordinal: u64) -> EventDescriptor {
    EventDescriptor {
        kind: EventKind::Span,
        stream_ordinal: ordinal,
        ..start()
    }
}

fn unlimited() -> ScalarLimits {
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

fn with(f: impl FnOnce(&mut ScalarLimits)) -> ScalarLimits {
    let mut limits = unlimited();
    f(&mut limits);
    limits
}

fn int(value: i64) -> Integer {
    Integer::from(value)
}

fn ten_to(exponent: u32) -> Integer {
    Integer::from_big(BigInt::from(10).pow(exponent))
}

fn decimal(coefficient: i64, scale: u32) -> Decimal {
    Decimal::new(int(coefficient), scale)
}

fn target(
    lower: i64,
    upper: i64,
    min_scale: u64,
    max_scale: u64,
    rounding: RoundingMode,
) -> DecimalType {
    DecimalType::new(int(lower), int(upper), min_scale, max_scale, rounding).unwrap()
}

const MODES: [RoundingMode; 6] = [
    RoundingMode::Exact,
    RoundingMode::TowardZero,
    RoundingMode::TowardPositive,
    RoundingMode::TowardNegative,
    RoundingMode::NearestEven,
    RoundingMode::NearestAway,
];

/// What a run left behind.
#[derive(Debug, Eq, PartialEq)]
struct Paid {
    work: u64,
    results: u64,
    expansion: u64,
    pending: u64,
}

#[derive(Clone, Default)]
struct Script {
    limits: Option<ScalarLimits>,
    pre_cancelled: bool,
    /// Cancel the cursor while this native request is shown.
    cancel_at: Option<usize>,
    /// Refuse this native request.
    refuse_at: Option<usize>,
}

impl Script {
    fn limits(limits: ScalarLimits) -> Self {
        Self {
            limits: Some(limits),
            ..Self::default()
        }
    }
}

type Failure = V2Funded<&'static str, DecimalV2Error>;

struct Run {
    result: Result<Outcome<DecimalResult>, Failure>,
    paid: Paid,
    requests: Vec<ValueFundingRequest>,
}

/// One conversion: an integer widened to a target, or a Decimal rounded to one.
enum Case<'a> {
    Widen(&'a Integer, &'a DecimalType),
    Round(&'a Decimal, &'a DecimalType),
}

fn go(case: &Case<'_>, retain: bool, script: &Script) -> Run {
    let cancel = Cancel::new();
    if script.pre_cancelled {
        cancel.cancel(CancelCause::Deadline);
    }
    let mut account = SelectedAccount::new(script.limits.unwrap_or_else(unlimited), start())
        .expect("a size event opens an account")
        .with_cancel(cancel.clone());
    let seen = RefCell::new(Vec::new());
    let mut before = |request: ValueFundingRequest| {
        let index = {
            let mut seen = seen.borrow_mut();
            seen.push(request);
            seen.len() - 1
        };
        if script.cancel_at == Some(index) {
            cancel.cancel(CancelCause::Requested);
        }
        if script.refuse_at == Some(index) {
            Err("refused")
        } else {
            Ok(())
        }
    };
    let mut cursor: Cursor<'_> = account.cursor();
    let result = match (case, retain) {
        (Case::Widen(value, ty), true) => {
            integer_to_decimal_v2_with_funding(value, ty, &mut cursor, owner, &mut before)
        }
        (Case::Widen(value, ty), false) => integer_to_decimal_unretained_v2_with_funding(
            value,
            ty,
            &mut cursor,
            owner,
            &mut before,
        ),
        (Case::Round(value, ty), true) => {
            round_decimal_v2_with_funding(value, ty, &mut cursor, owner, &mut before)
        }
        (Case::Round(value, ty), false) => {
            round_decimal_unretained_v2_with_funding(value, ty, &mut cursor, owner, &mut before)
        }
    };
    let consumed = |kind| cursor.snapshot().consumed(kind).expect("counter");
    let paid = Paid {
        work: consumed(LimitKind::WorkUnits),
        results: consumed(LimitKind::ResultUnits),
        expansion: consumed(LimitKind::ScaleExpansion),
        pending: cursor.pending().stream_ordinal,
    };
    Run {
        result,
        paid,
        requests: seen.take(),
    }
}

fn plain(case: &Case<'_>, retain: bool) -> Run {
    go(case, retain, &Script::default())
}

fn completed(run: Run) -> DecimalResult {
    match run.result {
        Ok(Outcome::Completed(result)) => result,
        other => panic!("expected a completed Decimal, got {other:?}"),
    }
}

fn pair(result: &DecimalResult) -> (Integer, u32) {
    let representation = result.value().representation();
    (representation.coefficient().clone(), representation.scale())
}

/// Why a run stopped.
#[derive(Debug)]
enum Halt {
    Denied(DenialRecord),
    Cancelled,
    Other,
}

fn preflight(stop: &PreflightStop) -> Halt {
    match stop {
        PreflightStop::Denied(record) => Halt::Denied(record.clone()),
        PreflightStop::Cancelled(_) => Halt::Cancelled,
        PreflightStop::Invalid(_) => Halt::Other,
    }
}

fn admission(result: &AdmissionResult) -> Halt {
    match result {
        AdmissionResult::Denied(record) => Halt::Denied(record.clone()),
        AdmissionResult::Cancelled(_) => Halt::Cancelled,
        _ => Halt::Other,
    }
}

fn halt(error: &DecimalV2Error) -> Halt {
    use DecimalV2Error as D;
    match error {
        D::Preflight(stop) => preflight(stop),
        D::Admission(result) => admission(result),
        D::IntegerSeam(IntegerSeamV2Error::Preflight(stop)) => preflight(stop),
        D::IntegerSeam(IntegerSeamV2Error::Admission(result)) => admission(result),
        D::IntegerSeam(IntegerSeamV2Error::CancellationObserved) => Halt::Cancelled,
        D::IntegerArithmetic(IntegerV2Error::Preflight(stop)) => preflight(stop),
        D::IntegerArithmetic(IntegerV2Error::Admission(result)) => admission(result),
        D::IntegerArithmetic(IntegerV2Error::CancellationObserved) => Halt::Cancelled,
        D::IntegerPower(IntegerPowV2Error::Preflight(stop)) => preflight(stop),
        D::IntegerPower(IntegerPowV2Error::Admission(result)) => admission(result),
        D::IntegerPower(IntegerPowV2Error::CancellationObserved) => Halt::Cancelled,
        D::IntegerDivision(DivisionV2Error::Preflight(stop)) => preflight(stop),
        D::IntegerDivision(DivisionV2Error::Admission(result)) => admission(result),
        D::IntegerDivision(DivisionV2Error::CancellationObserved) => Halt::Cancelled,
        D::NumericOrdering(OrderNumbersV2Error::Integer(IntegerV2Error::Preflight(stop))) => {
            preflight(stop)
        }
        D::NumericOrdering(OrderNumbersV2Error::Integer(IntegerV2Error::Admission(result))) => {
            admission(result)
        }
        D::NumericOrdering(OrderNumbersV2Error::Integer(IntegerV2Error::CancellationObserved)) => {
            Halt::Cancelled
        }
        _ => Halt::Other,
    }
}

/// The denial of a run: counter, limit, amount consumed before, requested
/// amount and the ordinal of the denied event.
fn denial(run: &Run) -> (Counter, u64, u64, u64, u64) {
    let Err(V2Funded::Accounting(error)) = &run.result else {
        panic!("expected an accounting stop, got {:?}", run.result);
    };
    let Halt::Denied(record) = halt(error) else {
        panic!("expected a denial, got {error:?}");
    };
    (
        record.denied.counter,
        record.denied.limit,
        record.denied.consumed,
        record.denied.next,
        record.event.stream_ordinal,
    )
}

fn is_cancelled(run: &Run) -> bool {
    matches!(
        &run.result,
        Err(V2Funded::Accounting(error)) if matches!(halt(error), Halt::Cancelled)
    )
}

/// An outcome as comparable text: value, scale and loss, or the refusal.
fn shown(run: &Run) -> String {
    format!("{:?}", run.result)
}

// ---------------------------------------------------------------------------
// Differential against the retaining entries
// ---------------------------------------------------------------------------

/// The decimals the grid rounds: both signs, ties and non-ties at every
/// reduction, zero, and values already at or below the target's scale.
fn grid_values() -> Vec<Decimal> {
    let mut values = Vec::new();
    for coefficient in [0, 5, -5, 15, -15, 25, -25, 1234, -1234, 7_654_321] {
        for scale in 0..=4 {
            values.push(decimal(coefficient, scale));
        }
    }
    values
}

/// Targets with every scale shape: growth, no change, reduction, a range of
/// scales, bounds that admit everything and bounds that exclude most values.
fn grid_targets() -> Vec<DecimalType> {
    let mut targets = Vec::new();
    for (min, max) in [(0, 0), (1, 1), (2, 2), (3, 3), (0, 3), (2, 4)] {
        for mode in MODES {
            targets.push(target(-10_000_000_000, 10_000_000_000, min, max, mode));
            targets.push(target(-20, 20, min, max, mode));
        }
    }
    targets
}

/// Over values x targets x modes the unretained rounding is the retaining one
/// without its retention grant. A completed scale growth or no-change ends one
/// ordinal before it and a completed reduction three before, the census and
/// the retention; a refusal ends at the same ordinal; no run consumes a result
/// unit and the retaining ones consume one on completion only.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn round_unretained_is_the_retaining_chain_minus_its_retention() {
    let (mut grew, mut reduced, mut refused) = (0, 0, 0);
    for value in grid_values() {
        for ty in grid_targets() {
            let case = Case::Round(&value, &ty);
            let kept = plain(&case, true);
            let bare = plain(&case, false);
            let what = format!("{value:?} -> {ty:?}");
            assert_eq!(bare.paid.results, 0, "{what}");
            assert_eq!(
                (bare.paid.work, bare.paid.expansion),
                (kept.paid.work, kept.paid.expansion),
                "{what}"
            );
            match &kept.result {
                Ok(Outcome::Completed(_)) => {
                    assert_eq!(shown(&bare), shown(&kept), "{what}");
                    assert_eq!(kept.paid.results, 1, "{what}");
                    if ty.max_scale() >= value.representation().scale() {
                        assert_eq!(bare.requests, kept.requests, "{what}");
                        assert_eq!(bare.paid.pending + 1, kept.paid.pending, "{what}");
                        grew += 1;
                    } else {
                        assert_eq!(bare.paid.pending + 3, kept.paid.pending, "{what}");
                        reduced += 1;
                    }
                }
                _ => {
                    assert_eq!(shown(&bare), shown(&kept), "{what}");
                    assert_eq!(bare.paid, kept.paid, "{what}");
                    assert_eq!(bare.requests, kept.requests, "{what}");
                    refused += 1;
                }
            }
        }
    }
    assert!(
        grew > 100 && reduced > 100 && refused > 100,
        "{grew} {reduced} {refused}"
    );
}

/// Widening an integer to every target shape ends exactly one ordinal before
/// the retaining entry, with the same value, requests, work and expansion.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn widen_unretained_is_the_retaining_chain_minus_its_retention() {
    for value in [0, 1, -1, 12, -12, 999_999, -1_234_567_890] {
        for (min, max) in [(0, 0), (1, 1), (2, 2), (5, 5), (3, 6)] {
            let ty = target(-10, 10, min, max, RoundingMode::Exact);
            let value = int(value);
            let case = Case::Widen(&value, &ty);
            let kept = plain(&case, true);
            let bare = plain(&case, false);
            let what = format!("{value:?} -> scale {min}");
            assert_eq!(shown(&bare), shown(&kept), "{what}");
            assert_eq!(bare.requests, kept.requests, "{what}");
            assert_eq!(bare.paid.pending + 1, kept.paid.pending, "{what}");
            assert_eq!(
                (bare.paid.work, bare.paid.expansion),
                (kept.paid.work, kept.paid.expansion),
                "{what}"
            );
            assert_eq!((bare.paid.results, kept.paid.results), (0, 1), "{what}");
        }
    }
}

/// The bulk cases: 10^3000 widened to scale two and 10^1000 rounded up to
/// scale two. The retaining chains end at ordinals 223 and 36 with 218 and 29
/// work units; the unretained ones pay the same work and end at 222 and 35.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn bulk_growth_pays_the_same_work_and_ends_one_ordinal_earlier() {
    let grid = target(0, 1, 2, 2, RoundingMode::Exact);
    let value = ten_to(3000);
    let bare = plain(&Case::Widen(&value, &grid), false);
    assert_eq!(
        bare.paid,
        Paid {
            work: 218,
            results: 0,
            expansion: 2,
            pending: 222
        }
    );
    assert_eq!(pair(&completed(bare)), (ten_to(3002), 2));

    let wide = DecimalType::new(
        Integer::zero().sub(&ten_to(1003)),
        ten_to(1003),
        2,
        2,
        RoundingMode::Exact,
    )
    .unwrap();
    let value = Decimal::new(ten_to(1000), 0);
    let bare = plain(&Case::Round(&value, &wide), false);
    assert_eq!(
        bare.paid,
        Paid {
            work: 29,
            results: 0,
            expansion: 2,
            pending: 35
        }
    );
    assert_eq!(pair(&completed(bare)), (ten_to(1002), 2));
    let kept = plain(&Case::Round(&value, &wide), true);
    assert_eq!((kept.paid.work, kept.paid.pending), (29, 36));
}

// ---------------------------------------------------------------------------
// Hand-pinned ordinals
// ---------------------------------------------------------------------------

/// 3 widened to `(300, 2)`: census (0, 1), size grant (2), `10^2` (3), the
/// product (4), then the owner's event at ordinal 5, where the retaining
/// entry's retention would be.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn widening_ends_at_the_ordinal_of_the_owners_retention() {
    let grid = target(0, 10, 2, 2, RoundingMode::Exact);
    let three = int(3);
    let bare = plain(&Case::Widen(&three, &grid), false);
    assert_eq!(
        bare.paid,
        Paid {
            work: 0,
            results: 0,
            expansion: 2,
            pending: 5
        }
    );
    assert_eq!(pair(&completed(bare)), (int(300), 2));
}

/// 12 at scale zero grown to `(1200, 2)`: census (0, 1), size grant (2),
/// `10^2` (3), `12 x 100` (4), the two bound orders (5, 6), and the owner's
/// retention at 7.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn scale_growth_ends_after_the_domain_check() {
    let grid = target(-2000, 2000, 2, 2, RoundingMode::Exact);
    let value = decimal(12, 0);
    let bare = plain(&Case::Round(&value, &grid), false);
    assert_eq!(
        bare.paid,
        Paid {
            work: 0,
            results: 0,
            expansion: 2,
            pending: 7
        }
    );
    let result = completed(bare);
    assert_eq!(pair(&result), (int(1200), 2));
    assert!(result.loss().is_none());
}

/// 12.00 reduced exactly to 12.0: census (0, 1), size grant (2), `10^1` (3),
/// the floor pair (4, 5, 6), the two orders (7, 8). The retaining entry then
/// counts the digits of 120 (9, 10) and retains (11); this one stops at 9.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn scale_reduction_makes_neither_the_digit_census_nor_the_retention() {
    let grid = target(-2000, 2000, 1, 1, RoundingMode::Exact);
    let value = decimal(1200, 2);
    let bare = plain(&Case::Round(&value, &grid), false);
    assert_eq!(bare.paid.pending, 9);
    assert_eq!(bare.paid.results, 0);
    let result = completed(bare);
    assert_eq!(pair(&result), (int(120), 1));
    assert!(result.loss().is_none());
    let kept = plain(&Case::Round(&value, &grid), true);
    assert_eq!(kept.paid.pending, 12);
}

/// A refusal ends where the retaining entry's does: 1.5 rounded exactly to
/// scale zero is refused after the floor pair and its remainder, and neither
/// route retains.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn a_refusal_ends_at_the_same_ordinal_with_no_result_unit() {
    let strict = target(-100, 100, 0, 0, RoundingMode::Exact);
    let value = decimal(15, 1);
    let bare = plain(&Case::Round(&value, &strict), false);
    let kept = plain(&Case::Round(&value, &strict), true);
    assert!(
        matches!(bare.result, Ok(Outcome::Refused(_))),
        "{bare:?}",
        bare = shown(&bare)
    );
    assert_eq!(bare.paid, kept.paid);
    assert_eq!(bare.paid.results, 0);
}

// ---------------------------------------------------------------------------
// Result units
// ---------------------------------------------------------------------------

/// With no result unit the unretained entries complete, and the retaining one
/// is denied on its retention: widening's is ordinal 5 for 12 into scale two.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn no_result_unit_is_needed_by_the_unretained_entries() {
    let none = Script::limits(with(|l| l.result_units = 0));
    let grid = target(-10_000, 10_000, 2, 2, RoundingMode::Exact);

    let twelve = int(12);
    let case = Case::Widen(&twelve, &grid);
    let bare = go(&case, false, &none);
    assert_eq!((bare.paid.results, bare.paid.pending), (0, 5));
    assert_eq!(pair(&completed(bare)), (int(1200), 2));
    let kept = go(&case, true, &none);
    assert_eq!(denial(&kept), (Counter::Results, 0, 0, 1, 5));

    let value = decimal(12, 0);
    let case = Case::Round(&value, &grid);
    let bare = go(&case, false, &none);
    assert_eq!(bare.paid.results, 0);
    assert_eq!(pair(&completed(bare)), (int(1200), 2));
    assert!(matches!(
        go(&case, true, &none).result,
        Err(V2Funded::Accounting(DecimalV2Error::Admission(_)))
            | Err(V2Funded::Accounting(DecimalV2Error::Preflight(_)))
    ));

    // A reduction also completes: 1.25 to scale one rounds to 1.2 with a loss.
    let value = decimal(125, 2);
    let reduce = target(-1000, 1000, 1, 1, RoundingMode::NearestEven);
    let case = Case::Round(&value, &reduce);
    let bare = go(&case, false, &none);
    let result = completed(bare);
    assert_eq!(pair(&result), (int(12), 1));
    assert!(result.loss().is_some());
}

// ---------------------------------------------------------------------------
// Funding refusal and cancellation at every request
// ---------------------------------------------------------------------------

fn requests_cases() -> Vec<(&'static str, Integer, Decimal, DecimalType)> {
    vec![
        (
            "growth",
            int(12),
            decimal(12, 0),
            target(-2000, 2000, 2, 2, RoundingMode::Exact),
        ),
        (
            "reduction",
            int(7),
            decimal(1275, 3),
            target(-2000, 2000, 1, 1, RoundingMode::NearestAway),
        ),
    ]
}

fn each_case(mut check: impl FnMut(&str, &Case<'_>)) {
    for (name, integer, value, ty) in requests_cases() {
        check(name, &Case::Widen(&integer, &ty));
        check(name, &Case::Round(&value, &ty));
    }
}

/// A refusal at each native request, the last being the Decimal's own
/// allocation, returns the caller's error unchanged, shows no later request,
/// consumes no result unit and keeps the grants made so far.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn a_refusal_at_every_request_returns_the_callers_error_and_keeps_grants() {
    each_case(|name, case| {
        let all = plain(case, false);
        assert!(all.result.is_ok(), "{name}");
        let total = all.requests.len();
        assert!(total > 3, "{name}: {total} requests");
        let mut previous = 0;
        for refuse_at in 0..total {
            let script = Script {
                refuse_at: Some(refuse_at),
                ..Script::default()
            };
            let run = go(case, false, &script);
            assert!(
                matches!(run.result, Err(V2Funded::Funding("refused"))),
                "{name} {refuse_at}: {:?}",
                run.result
            );
            assert_eq!(
                run.requests,
                all.requests[..=refuse_at],
                "{name} {refuse_at}"
            );
            assert_eq!(run.paid.results, 0, "{name} {refuse_at}");
            assert!(run.paid.pending >= previous, "grants only accumulate");
            previous = run.paid.pending;
        }
        // The last request builds the Decimal, after every grant the chain makes.
        assert_eq!(
            previous, all.paid.pending,
            "{name}: the build follows the last grant"
        );
    });
}

/// Cancellation fired while request `k` is shown is observed at the chain's
/// next poll, which is the next grant or provider seam, not the next request:
/// the census shows its requests between two polls. So the chain stops with the
/// cancellation after a prefix of the requests that is at least `k + 1` long,
/// and the retaining entry, whose chain is the same up to that point, shows
/// exactly the same requests. No result unit is consumed. The Decimal's own
/// allocation is the last request and nothing is polled after it: the chain
/// completes with all its grants.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn cancellation_at_every_request_stops_at_the_next_poll() {
    each_case(|name, case| {
        let all = plain(case, false);
        let total = all.requests.len();
        let mut previous = 0;
        let mut built = 0;
        for fire_at in 0..total {
            let script = Script {
                cancel_at: Some(fire_at),
                ..Script::default()
            };
            let run = go(case, false, &script);
            assert_eq!(run.paid.results, 0, "{name} {fire_at}");
            if matches!(run.result, Ok(Outcome::Completed(_))) {
                // Only the Decimal's own allocation is left: nothing polls
                // between its requests, and every grant is already paid.
                assert_eq!(run.paid, all.paid, "{name} {fire_at}");
                assert_eq!(run.requests, all.requests, "{name} {fire_at}");
                built += 1;
                continue;
            }
            assert_eq!(built, 0, "{name} {fire_at}: the build is a suffix");
            assert!(is_cancelled(&run), "{name} {fire_at}: {:?}", run.result);
            assert!(run.requests.len() > fire_at, "{name} {fire_at}");
            assert_eq!(
                run.requests,
                all.requests[..run.requests.len()],
                "{name} {fire_at}"
            );
            assert!(run.requests.len() >= previous, "{name} {fire_at}");
            previous = run.requests.len();
            let kept = go(case, true, &script);
            assert!(is_cancelled(&kept), "{name} {fire_at}");
            assert_eq!(kept.requests, run.requests, "{name} {fire_at}");
            assert_eq!(kept.paid, run.paid, "{name} {fire_at}");
        }
    });
}

/// A cursor cancelled before the call consumes nothing on either entry: no
/// request is shown, no grant made, and nothing is paid.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn a_cancelled_cursor_consumes_nothing() {
    each_case(|name, case| {
        let script = Script {
            pre_cancelled: true,
            ..Script::default()
        };
        let run = go(case, false, &script);
        assert!(is_cancelled(&run), "{name}: {:?}", run.result);
        assert!(run.requests.is_empty(), "{name}");
        assert_eq!(
            run.paid,
            Paid {
                work: 0,
                results: 0,
                expansion: 0,
                pending: 0
            },
            "{name}"
        );
    });
}
