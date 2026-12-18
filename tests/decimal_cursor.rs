// SPDX-License-Identifier: AGPL-3.0-or-later
//! Decimal conversion, rounding and grid membership on the caller's cursor.
//!
//! Every event count and amount below is derived by hand from the schedule
//! rules, not read from the schedule functions. The ordinary operations each
//! make the grants these routes name:
//!
//! - the census of a one-limb integer: two size grants, no work;
//! - an exact copy, a power of ten, an arithmetic step and an integer order:
//!   one size grant each; a division pair: three (the gate and the two member
//!   domains); the retention: one;
//! - a bulk multiply of `l` limbs by one limb pays `ceil(4a / 512)`,
//!   `ceil(a / 256)`, `ceil(l / 256)` and `ceil(a / 256)` blocks for
//!   `a = l + 2`, one work unit each.
//!
//! A census of `b` bits in `l` limbs of which the top has `t` bits is bulk
//! above 256 updates, `2 + 2l + ceil(30103 (l t + 16 l (l - 1)) / 900000)`,
//! and then pays `ceil(updates / 256)` compute blocks and `ceil(bytes / 512)`
//! capacity blocks, one W each, even when the bytes alone are under 512.

use std::cell::RefCell;
use std::cmp::Ordering;
use std::time::{Duration, Instant};

use filament_exact::accounting_v2::{
    AdmissionResult, Counter, Cursor, DenialRecord, EventDescriptor, EventKind, EventLocus,
    PreflightStop, SelectedAccount,
};
use filament_exact::{
    decimal_to_rational_v2_with_funding, integer_to_decimal_v2_with_funding,
    round_decimal_v2_with_funding, Cancel, CancelCause, Decimal, DecimalResult, DecimalType,
    DecimalV2Error, Integer, IntegerPowV2Error, IntegerSeamV2Error, IntegerV2Error, LimitKind,
    Outcome, Rational, RationalV2Error, Refusal, RoundingMode, ScalarLimits, V2Funded,
    ValueFundingRequest,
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

fn rational(numerator: i64, denominator: i64) -> Rational {
    Rational::new(int(numerator), int(denominator)).unwrap()
}

/// What a run left behind.
#[derive(Debug, Eq, PartialEq)]
struct Paid {
    work: u64,
    results: u64,
    expansion: u64,
    pending: u64,
}

#[derive(Default)]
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

struct Run<T> {
    result: Result<T, V2Funded<&'static str, DecimalV2Error>>,
    paid: Paid,
    requests: usize,
    largest_reserve: usize,
}

fn run<T>(
    script: Script,
    body: impl FnOnce(
        &mut Cursor<'_>,
        &mut dyn FnMut(ValueFundingRequest) -> Result<(), &'static str>,
    ) -> Result<T, V2Funded<&'static str, DecimalV2Error>>,
) -> Run<T> {
    let cancel = Cancel::new();
    if script.pre_cancelled {
        cancel.cancel(CancelCause::Deadline);
    }
    let mut account = SelectedAccount::new(script.limits.unwrap_or_else(unlimited), start())
        .expect("a size event opens an account")
        .with_cancel(cancel.clone());
    let seen = RefCell::new((0_usize, 0_usize));
    let mut before = |request: ValueFundingRequest| {
        let mut seen = seen.borrow_mut();
        let index = seen.0;
        seen.0 += 1;
        if let ValueFundingRequest::Reserve { bytes } = request {
            seen.1 = seen.1.max(bytes);
        }
        if script.cancel_at == Some(index) {
            cancel.cancel(CancelCause::Requested);
        }
        if script.refuse_at == Some(index) {
            Err("refused")
        } else {
            Ok(())
        }
    };
    let mut cursor = account.cursor();
    let result = body(&mut cursor, &mut before);
    let consumed = |kind| cursor.snapshot().consumed(kind).expect("counter");
    let paid = Paid {
        work: consumed(LimitKind::WorkUnits),
        results: consumed(LimitKind::ResultUnits),
        expansion: consumed(LimitKind::ScaleExpansion),
        pending: cursor.pending().stream_ordinal,
    };
    let (requests, largest_reserve) = *seen.borrow();
    Run {
        result,
        paid,
        requests,
        largest_reserve,
    }
}

fn round(value: &Decimal, target: &DecimalType, script: Script) -> Run<Outcome<DecimalResult>> {
    run(script, |cursor, before| {
        round_decimal_v2_with_funding(value, target, cursor, owner, &mut |r| before(r))
    })
}

fn widen(value: &Integer, target: &DecimalType, script: Script) -> Run<Outcome<DecimalResult>> {
    run(script, |cursor, before| {
        integer_to_decimal_v2_with_funding(value, target, cursor, owner, &mut |r| before(r))
    })
}

fn to_rational(value: &Decimal, script: Script) -> Run<Outcome<Rational>> {
    run(script, |cursor, before| {
        decimal_to_rational_v2_with_funding(value, cursor, owner, &mut |r| before(r))
    })
}

fn contains(grid: &DecimalType, value: &Rational, script: Script) -> Run<bool> {
    run(script, |cursor, before| {
        grid.contains_rational_exact_v2_with_funding(value, cursor, owner, &mut |r| before(r))
    })
}

fn completed(outcome: Outcome<DecimalResult>) -> DecimalResult {
    match outcome {
        Outcome::Completed(result) => result,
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
        D::RationalNormalization(RationalV2Error::Preflight(stop)) => preflight(stop),
        D::RationalNormalization(RationalV2Error::Admission(result)) => admission(result),
        D::RationalNormalization(RationalV2Error::CancellationObserved) => Halt::Cancelled,
        _ => Halt::Other,
    }
}

/// The denial of a run: counter, limit, amount consumed before, requested
/// amount and the ordinal of the denied event.
fn denial<T: core::fmt::Debug>(run: &Run<T>) -> (Counter, u64, u64, u64, u64) {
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

fn assert_cancelled<T: core::fmt::Debug>(run: &Run<T>) {
    let Err(V2Funded::Accounting(error)) = &run.result else {
        panic!("expected an accounting stop, got {:?}", run.result);
    };
    assert!(
        matches!(halt(error), Halt::Cancelled),
        "expected a cancellation, got {error:?}"
    );
}

fn with(f: impl FnOnce(&mut ScalarLimits)) -> ScalarLimits {
    let mut limits = unlimited();
    f(&mut limits);
    limits
}

const MODES: [RoundingMode; 6] = [
    RoundingMode::Exact,
    RoundingMode::TowardZero,
    RoundingMode::TowardPositive,
    RoundingMode::TowardNegative,
    RoundingMode::NearestEven,
    RoundingMode::NearestAway,
];

// ---------------------------------------------------------------------------
// Rounding modes
// ---------------------------------------------------------------------------

/// Round `(coefficient, 1)` to scale zero under every non-exact mode. The
/// expected integers are the FR-365 tie table for plus and minus one half and
/// the mathematical rounding of the other tenths.
#[test]
#[trace("FR-418-AC-2")]
fn every_mode_rounds_tenths_in_both_signs() {
    use RoundingMode::{NearestAway, NearestEven, TowardNegative, TowardPositive, TowardZero};
    let table: &[(RoundingMode, i64, i64)] = &[
        (TowardZero, 5, 0),
        (TowardZero, -5, 0),
        (TowardZero, 6, 0),
        (TowardZero, -6, 0),
        (TowardZero, 14, 1),
        (TowardZero, -14, -1),
        (TowardPositive, 5, 1),
        (TowardPositive, -5, 0),
        (TowardPositive, 4, 1),
        (TowardPositive, -4, 0),
        (TowardPositive, 11, 2),
        (TowardPositive, -11, -1),
        (TowardNegative, 5, 0),
        (TowardNegative, -5, -1),
        (TowardNegative, 4, 0),
        (TowardNegative, -4, -1),
        (TowardNegative, 11, 1),
        (TowardNegative, -11, -2),
        (NearestEven, 5, 0),
        (NearestEven, -5, 0),
        (NearestEven, 15, 2),
        (NearestEven, -15, -2),
        (NearestEven, 25, 2),
        (NearestEven, -25, -2),
        (NearestEven, 4, 0),
        (NearestEven, 6, 1),
        (NearestEven, -4, 0),
        (NearestEven, -6, -1),
        (NearestAway, 5, 1),
        (NearestAway, -5, -1),
        (NearestAway, 15, 2),
        (NearestAway, -15, -2),
        (NearestAway, 25, 3),
        (NearestAway, -25, -3),
        (NearestAway, 4, 0),
        (NearestAway, 6, 1),
        (NearestAway, -4, 0),
        (NearestAway, -6, -1),
    ];
    for &(mode, coefficient, expected) in table {
        let grid = target(-10, 10, 0, 0, mode);
        let run = round(&decimal(coefficient, 1), &grid, Script::default());
        let result = completed(run.result.expect("an ordinary rounding completes"));
        assert_eq!(
            pair(&result),
            (int(expected), 0),
            "{mode:?} of {coefficient}/10"
        );
        let loss = result.loss().expect("a discarded fraction leaves a loss");
        assert_eq!(loss.exact(), rational(coefficient, 10), "{mode:?}");
        assert_eq!(loss.rounded_coefficient(), &int(expected));
        assert_eq!(loss.rounded_scale(), 0);
        assert_eq!(loss.mode(), mode);
        assert_eq!(run.paid.results, 1, "one retained Decimal");
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn exact_mode_refuses_any_discarded_fraction_and_keeps_exact_values() {
    for coefficient in [5, -5, 1, -1, 123] {
        let grid = target(-1000, 1000, 0, 0, RoundingMode::Exact);
        let run = round(&decimal(coefficient, 1), &grid, Script::default());
        assert!(
            matches!(
                run.result,
                Ok(Outcome::Refused(Refusal::InexactDecimal { .. }))
            ),
            "{coefficient}/10: {:?}",
            run.result
        );
        assert_eq!(run.paid.results, 0, "a refusal retains no result");
    }
    for coefficient in [50, -50, 0, 120] {
        let grid = target(-1000, 1000, 0, 0, RoundingMode::Exact);
        let run = round(&decimal(coefficient, 1), &grid, Script::default());
        let result = completed(run.result.unwrap());
        assert_eq!(pair(&result), (int(coefficient / 10), 0));
        assert!(result.loss().is_none(), "an exact value has no loss");
        assert_eq!(run.paid.results, 1);
    }
}

/// 1.25 to scale one under nearest-even: 12.5 tenths is a tie and 12 is even.
///
/// Events: census of 125 (0, 1), the size grant (2), `10^1` (3), the floor
/// division pair (4, 5, 6), `5 × 2` (7), the order of 10 against 10 (8), the
/// loss copy (9), the ladder for two over a limit of two: a pair (10, 11, 12)
/// that leaves a remainder and the same entry again (13, 14, 15); for five a
/// pair that divides (16, 17, 18) and, as the next width of two exceeds the
/// remaining one, the entry again (19, 20, 21); the rounded copy (22); the two
/// bound orders (23, 24); the census of 12 (25, 26); the retention (27).
#[test]
#[trace("FR-418-AC-2")]
fn an_ordinary_rounding_with_a_loss_pays_no_work_and_one_result() {
    let input = decimal(125, 2);
    let grid = target(-1000, 1000, 1, 1, RoundingMode::NearestEven);
    let expected = Paid {
        work: 0,
        results: 1,
        expansion: 0,
        pending: 28,
    };
    let run = round(&input, &grid, Script::default());
    assert_eq!(run.paid, expected);
    let result = completed(run.result.unwrap());
    assert_eq!(pair(&result), (int(12), 1));
    assert_eq!(result.loss().unwrap().exact(), rational(5, 4));

    // The loss does not depend on work: with no work unit left the route
    // completes with the same value, loss and ordinals.
    let run = round(&input, &grid, Script::limits(with(|l| l.work_units = 0)));
    assert_eq!(run.paid, expected);
    assert_eq!(completed(run.result.unwrap()), result);
}

// ---------------------------------------------------------------------------
// Domain and nonrepresentable targets
// ---------------------------------------------------------------------------

/// 15 does not fit `-10..=10`: the refusal comes after the lower order (4)
/// and the upper order (5), before any retention.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-7")]
fn a_value_outside_the_bounds_is_refused_and_retains_nothing() {
    let grid = target(-10, 10, 0, 0, RoundingMode::NearestEven);
    let run = round(&decimal(15, 0), &grid, Script::default());
    assert!(matches!(
        run.result,
        Ok(Outcome::Refused(Refusal::DecimalOutOfDomain { .. }))
    ));
    assert_eq!(
        run.paid,
        Paid {
            work: 0,
            results: 0,
            expansion: 0,
            pending: 6
        }
    );
    // Below the lower bound the refusal follows the first order alone.
    let run = round(&decimal(-15, 0), &grid, Script::default());
    assert!(matches!(
        run.result,
        Ok(Outcome::Refused(Refusal::DecimalOutOfDomain { .. }))
    ));
    assert_eq!(run.paid.pending, 5);
    assert_eq!(run.paid.results, 0);
}

/// A rounding can leave the bounds: 9.5 rounds away to 10, outside `-9..=9`.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-7")]
fn a_rounded_value_outside_the_bounds_is_refused() {
    let grid = target(-9, 9, 0, 0, RoundingMode::NearestAway);
    let run = round(&decimal(95, 1), &grid, Script::default());
    assert!(matches!(
        run.result,
        Ok(Outcome::Refused(Refusal::DecimalOutOfDomain { .. }))
    ));
    assert_eq!(run.paid.results, 0);
    let run = round(&decimal(94, 1), &grid, Script::default());
    assert_eq!(pair(&completed(run.result.unwrap())), (int(9), 0));
}

/// QSpec-FR-140 admits the normalized `(c, s)` at `s* = max(s, smin)`, not at
/// `smax`. Over `0..=10` with scales `0..=1`, 3 (stored as 30 at scale one)
/// is the coefficient 3 at scale zero and is a member; 10.0 is 10, a member;
/// 15.0 is 15, not.
///
/// For 3: census (0, 1), size grant (2), `10^1` (3), `3 × 10` (4); the
/// trailing zeros: a copy (5), the pair for two (6, 7, 8) that divides, a copy
/// (9) and the pair for five (10, 11, 12) that divides, `10^1` (13) and the
/// exact division pair (14, 15, 16); the orders of 3 against 0 and 10 (17,
/// 18); the retention (19).
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-7")]
fn membership_is_judged_at_the_membership_scale_of_the_normalized_pair() {
    let grid = target(0, 10, 0, 1, RoundingMode::Exact);
    let run = round(&decimal(3, 0), &grid, Script::default());
    assert_eq!(run.paid.pending, 20);
    assert_eq!(run.paid.results, 1);
    assert_eq!(pair(&completed(run.result.unwrap())), (int(30), 1));

    let run = round(&decimal(100, 1), &grid, Script::default());
    assert_eq!(pair(&completed(run.result.unwrap())), (int(100), 1));
    let run = round(&decimal(150, 1), &grid, Script::default());
    assert!(matches!(
        run.result,
        Ok(Outcome::Refused(Refusal::DecimalOutOfDomain { .. }))
    ));
    // Negative coefficients take the same route.
    let signed = target(-10, 10, 0, 1, RoundingMode::Exact);
    let run = round(&decimal(-100, 1), &signed, Script::default());
    assert_eq!(pair(&completed(run.result.unwrap())), (int(-100), 1));
    let run = round(&decimal(-110, 1), &signed, Script::default());
    assert!(matches!(
        run.result,
        Ok(Outcome::Refused(Refusal::DecimalOutOfDomain { .. }))
    ));
}

/// Integer-to-Decimal makes no domain judgement: the consumer admits the
/// target. 3 widens to `(300, 2)` for a target that holds only `0..=10`.
///
/// Events: census (0, 1), size grant (2), `10^2` (3), `3 × 100` (4),
/// retention (5).
#[test]
#[trace("FR-418-AC-2")]
fn integer_to_decimal_scales_and_leaves_the_domain_to_the_consumer() {
    let grid = target(0, 10, 2, 2, RoundingMode::Exact);
    let run = widen(&int(3), &grid, Script::default());
    assert_eq!(
        run.paid,
        Paid {
            work: 0,
            results: 1,
            expansion: 2,
            pending: 6
        }
    );
    assert_eq!(pair(&completed(run.result.unwrap())), (int(300), 2));

    // Scale zero copies: census (0, 1), size grant (2), copy (3), retention (4).
    let flat = target(-10, 10, 0, 0, RoundingMode::Exact);
    let run = widen(&int(-7), &flat, Script::default());
    assert_eq!(run.paid.pending, 5);
    assert_eq!(pair(&completed(run.result.unwrap())), (int(-7), 0));

    // Zero keeps its coefficient at the widened scale.
    let run = widen(&int(0), &grid, Script::default());
    assert_eq!(run.paid.pending, 6);
    assert_eq!(pair(&completed(run.result.unwrap())), (int(0), 2));
}

// ---------------------------------------------------------------------------
// Scale growth and reduction
// ---------------------------------------------------------------------------

/// 12 at scale zero grows to `(1200, 2)`: census (0, 1), size grant (2),
/// `10^2` (3), `12 × 100` (4), the two bound orders (5, 6), retention (7).
#[test]
#[trace("FR-418-AC-2")]
fn round_scale_growth_is_ordinary_for_small_values() {
    let grid = target(-2000, 2000, 2, 2, RoundingMode::Exact);
    let run = round(&decimal(12, 0), &grid, Script::default());
    assert_eq!(
        run.paid,
        Paid {
            work: 0,
            results: 1,
            expansion: 2,
            pending: 8
        }
    );
    let result = completed(run.result.unwrap());
    assert_eq!(pair(&result), (int(1200), 2));
    assert!(result.loss().is_none());
}

/// 12.00 reduces exactly to 12.0: census (0, 1), size grant (2), `10^1` (3),
/// the floor pair (4, 5, 6), the two orders (7, 8), the census of 120 (9, 10),
/// retention (11). A zero remainder leaves no loss.
#[test]
#[trace("FR-418-AC-2")]
fn round_scale_reduction_of_an_exact_value_has_no_loss() {
    let grid = target(-2000, 2000, 1, 1, RoundingMode::Exact);
    let run = round(&decimal(1200, 2), &grid, Script::default());
    assert_eq!(run.paid.pending, 12);
    assert_eq!(run.paid.results, 1);
    let result = completed(run.result.unwrap());
    assert_eq!(pair(&result), (int(120), 1));
    assert!(result.loss().is_none());
}

/// 10^3000 at scale zero grows to scale two. The census is 9966 bits in 312
/// limbs: 52701 updates and 1336 bytes, so 3 capacity and 206 compute blocks
/// (209 work units) in 211 grants. The size grant follows (211), `10^2` is
/// ordinary (212), and the multiply of 312 limbs by one limb is
/// `a = 314`, `l = 312`: `ceil(1256 / 512) = 3`, `ceil(314 / 256) = 2`,
/// `ceil(312 / 256) = 2` and `2` blocks, 9 work units at ordinals 213 to 221.
/// Retention is 222.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn a_bulk_scale_growth_names_the_providers_continuation() {
    let grid = target(0, 1, 2, 2, RoundingMode::Exact);
    let value = ten_to(3000);
    let run = widen(&value, &grid, Script::default());
    assert_eq!(
        run.paid,
        Paid {
            work: 218,
            results: 1,
            expansion: 2,
            pending: 223
        }
    );
    let result = completed(run.result.unwrap());
    assert_eq!(result.value().representation().scale(), 2);
    assert_eq!(result.value().representation().coefficient(), &ten_to(3002));
}

/// The one-short work limit stops on the last multiply block, ordinal 221,
/// with 217 units paid.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn a_bulk_scale_growth_one_work_unit_short_stops_on_its_last_block() {
    let grid = target(0, 1, 2, 2, RoundingMode::Exact);
    let value = ten_to(3000);
    let run = widen(&value, &grid, Script::limits(with(|l| l.work_units = 217)));
    assert_eq!(
        denial(&run),
        (Counter::Work, 217, 217, 1, 221),
        "{:?}",
        run.result
    );
    assert_eq!(run.paid.work, 217);
    assert_eq!(run.paid.results, 0);
    assert_eq!(run.paid.pending, 221);

    let run = widen(&value, &grid, Script::limits(with(|l| l.work_units = 218)));
    assert!(matches!(run.result, Ok(Outcome::Completed(_))));
}

/// Round grows 10^1000 to scale two. The census is 3322 bits in 104 limbs:
/// 6034 updates and 448 bytes. The envelope is bulk by its updates, so it pays
/// one W per started 512 bytes of its full capacity, `ceil(448 / 512) = 1`,
/// and one per started 256 updates, `ceil(6034 / 256) = 24`: 25 W in 27 grants
/// (0 to 26). The size grant is 27, `10^2` is ordinary (28), and the multiply
/// (`a = 106`, `l = 104`, 424 bytes) is `1 + 1 + 1 + 1` blocks at 29 to 32. A
/// bound of 10^1003 keeps both orders ordinary (33, 34). Retention is 35.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn a_bulk_round_expansion_pays_the_multiply_blocks_once() {
    let wide = DecimalType::new(
        Integer::zero().sub(&ten_to(1003)),
        ten_to(1003),
        2,
        2,
        RoundingMode::Exact,
    )
    .unwrap();
    let value = Decimal::new(ten_to(1000), 0);
    let run = round(&value, &wide, Script::default());
    assert_eq!(
        run.paid,
        Paid {
            work: 29,
            results: 1,
            expansion: 2,
            pending: 36
        }
    );
    assert_eq!(
        completed(run.result.unwrap())
            .value()
            .representation()
            .coefficient(),
        &ten_to(1002)
    );
    let run = round(&value, &wide, Script::limits(with(|l| l.work_units = 28)));
    assert_eq!(denial(&run), (Counter::Work, 28, 28, 1, 32));
}

/// A scale reduction whose floor division is bulk, with the owner naming only
/// its own next event: `3^100` (159 bits, 5 limbs, 48 digits) at scale 40
/// rounded toward zero to scale 38. Five limbs make `D = 3` digits, so a
/// division is `3 × 10 + 36 × 5 + 64 = 274` updates over `16 × 3 + 8 × 5 + 24 =
/// 112` bytes: two compute blocks, 2 W, in a pair of `2 + 3 = 5` grants.
///
/// Events: census (0, 1), size grant (2), `10^2` (3), the floor pair by 100
/// (4 to 8, 2 W) with remainder 1, the loss copy (9), the ladder for two over
/// a limit of 40: a pair that leaves a remainder (10 to 14) and again (15 to
/// 19), for five the same (20 to 29), the rounded copy (30), the two orders
/// (31, 32), the census of the quotient (33, 34) and the retention (35). Five
/// divisions pay 10 W.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn a_bulk_scale_reduction_takes_only_the_ordinal_of_an_opaque_owner_descriptor() {
    let power = BigInt::from(3).pow(100_u32);
    let wide = Integer::from_big(BigInt::from(10).pow(50_u32));
    let ty = DecimalType::new(
        Integer::zero().sub(&wide),
        wide,
        38,
        38,
        RoundingMode::TowardZero,
    )
    .unwrap();
    let value = Decimal::new(Integer::from_big(power.clone()), 40);
    let run = round(&value, &ty, Script::default());
    assert_eq!(
        run.paid,
        Paid {
            work: 10,
            results: 1,
            expansion: 0,
            pending: 36
        }
    );
    let result = completed(run.result.unwrap());
    assert_eq!(pair(&result), (Integer::from_big(&power / 100), 38));
    let loss = result.loss().unwrap();
    assert_eq!(
        loss.exact(),
        Rational::new(Integer::from_big(power), ten_to(40)).unwrap()
    );
}

/// Scale reduction of a coefficient shorter than the excess forms no power of
/// ten: 1 at scale 200000 rounded toward positive to scale zero completes
/// under a 4096-bit limit, as does the largest scale.
///
/// Events: census (0, 1), size grant (2), `0 + 1` (3), the loss copy (4), the
/// ladder for two over a limit of the input scale: a pair (5, 6, 7) with a
/// remainder and again (8, 9, 10), for five the same (11 to 16), the rounded
/// copy (17), the two orders (18, 19), the census of 1 (20, 21), retention
/// (22).
#[test]
#[trace("FR-418-AC-2")]
fn a_scale_reduction_beyond_the_digits_forms_no_power_of_ten() {
    let grid = target(-10, 10, 0, 0, RoundingMode::TowardPositive);
    let limits = with(|l| l.integer_bits = 4096);
    let run = round(&decimal(1, 200_000), &grid, Script::limits(limits));
    assert_eq!(run.paid.pending, 23, "{:?}", run.result);
    assert_eq!(run.paid.results, 1);
    let result = completed(run.result.unwrap());
    assert_eq!(pair(&result), (int(1), 0));
    assert_eq!(result.loss().unwrap().exact_numerator(), &int(1));

    let started = Instant::now();
    let run = round(&decimal(1, u32::MAX), &grid, Script::default());
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(run.largest_reserve < 4096, "no large allocation is asked");
    assert_eq!(pair(&completed(run.result.unwrap())), (int(1), 0));

    // A negative value below the excess floors to minus one before it rounds.
    let toward_negative = target(-10, 10, 0, 0, RoundingMode::TowardNegative);
    let run = round(&decimal(-1, 200_000), &toward_negative, Script::default());
    assert_eq!(pair(&completed(run.result.unwrap())), (int(-1), 0));
    let nearest = target(-10, 10, 0, 0, RoundingMode::NearestEven);
    let run = round(&decimal(-1, 200_000), &nearest, Script::default());
    assert_eq!(pair(&completed(run.result.unwrap())), (int(0), 0));
}

// ---------------------------------------------------------------------------
// Size denials come before any power of ten
// ---------------------------------------------------------------------------

/// Widening 1 by 100 places: the size grant (ordinal 2, after the census at 0
/// and 1) carries `ScaleExpansion = 100`, `IntegerBits = 1 + 333 = 334` (10^100
/// has 333 bits) and `DecimalDigits = 1 + 100 = 101`. Each is exact at its
/// amount and denied one short, with the census as the only thing paid, and
/// nothing larger than the census is reserved.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn widening_admits_each_size_before_a_power_of_ten_exists() {
    let grid = target(-10, 10, 100, 100, RoundingMode::Exact);
    let value = int(1);
    let cases: [(LimitKind, u64, fn(&mut ScalarLimits, u64)); 3] = [
        (LimitKind::ScaleExpansion, 100, |l, v| l.scale_expansion = v),
        (LimitKind::IntegerBits, 334, |l, v| l.integer_bits = v),
        (LimitKind::DecimalDigits, 101, |l, v| l.decimal_digits = v),
    ];
    for (kind, needed, set) in cases {
        let run = widen(&value, &grid, Script::limits(with(|l| set(l, needed - 1))));
        // The census paid one bit and one digit of the value 1.
        let consumed = u64::from(kind != LimitKind::ScaleExpansion);
        assert_eq!(
            denial(&run),
            (Counter::Size(kind), needed - 1, consumed, needed, 2),
            "{kind:?}: {:?}",
            run.result
        );
        assert_eq!(run.paid.pending, 2, "{kind:?}: only the census is paid");
        assert_eq!(run.paid.results, 0);
        assert!(run.largest_reserve < 256, "{kind:?}: no power was formed");

        let run = widen(&value, &grid, Script::limits(with(|l| set(l, needed))));
        assert!(
            matches!(run.result, Ok(Outcome::Completed(_))),
            "{kind:?}: {:?}",
            run.result
        );
    }
}

/// Round with expansion has the same first grant: 12 at scale zero to scale
/// 100 needs `IntegerBits = 4 + 333 = 337`, `DecimalDigits = 2 + 100 = 102`
/// and `ScaleExpansion = 100` at ordinal 2.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn round_expansion_admits_each_size_before_a_power_of_ten_exists() {
    let grid = target(-10, 10, 100, 100, RoundingMode::Exact);
    let value = decimal(12, 0);
    let run = round(
        &value,
        &grid,
        Script::limits(with(|l| l.decimal_digits = 101)),
    );
    assert_eq!(
        denial(&run),
        (Counter::Size(LimitKind::DecimalDigits), 101, 2, 102, 2)
    );
    let run = round(
        &value,
        &grid,
        Script::limits(with(|l| l.integer_bits = 336)),
    );
    assert_eq!(
        denial(&run),
        (Counter::Size(LimitKind::IntegerBits), 336, 4, 337, 2)
    );
    let run = round(
        &value,
        &grid,
        Script::limits(with(|l| l.scale_expansion = 99)),
    );
    assert_eq!(
        denial(&run),
        (Counter::Size(LimitKind::ScaleExpansion), 99, 0, 100, 2)
    );
    assert_eq!(run.paid.pending, 2);
    assert!(run.largest_reserve < 256);
}

/// The largest scale is denied promptly and allocates nothing of its size, on
/// every route that expands or divides by a power of ten.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn the_largest_scale_is_denied_before_anything_is_allocated() {
    let huge = u64::from(u32::MAX);
    let digits = with(|l| l.decimal_digits = 64);
    let grid = target(-10, 10, huge, huge, RoundingMode::Exact);

    let started = Instant::now();
    let run = widen(&int(1), &grid, Script::limits(digits));
    assert_eq!(
        denial(&run),
        (Counter::Size(LimitKind::DecimalDigits), 64, 1, 1 + huge, 2)
    );
    assert!(run.largest_reserve < 256);

    let run = round(&decimal(1, 0), &grid, Script::limits(digits));
    assert_eq!(
        denial(&run),
        (Counter::Size(LimitKind::DecimalDigits), 64, 1, 1 + huge, 2)
    );
    assert!(run.largest_reserve < 256);

    let run = to_rational(&decimal(1, u32::MAX), Script::limits(digits));
    assert_eq!(
        denial(&run),
        (Counter::Size(LimitKind::DecimalDigits), 64, 1, 1 + huge, 2)
    );
    assert!(run.largest_reserve < 256);

    // Only the scale expansion limited: it alone denies the first grant.
    let expansion = with(|l| l.scale_expansion = 1000);
    let run = to_rational(&decimal(1, u32::MAX), Script::limits(expansion));
    assert_eq!(
        denial(&run),
        (Counter::Size(LimitKind::ScaleExpansion), 1000, 0, huge, 2)
    );
    assert!(started.elapsed() < Duration::from_secs(5));
}

// ---------------------------------------------------------------------------
// Decimal to Rational
// ---------------------------------------------------------------------------

/// `1200 / 10^2` normalizes to 12. Events: census (0, 1), size grant (2),
/// `10^2` (3), then the normalization of 1200 over 100. Its operands are 11
/// bits, so `b = 11`: `ceil(64 × 12^3 / 256) = 432` compute blocks, and the
/// scratch is `(2b + 2)(16 ceil(l / 2) + 16) + 8l + 8(l + 1) = 24 × 32 + 24 =
/// 792` bytes, 2 capacity blocks: 434 grants at 4 to 437. Retention is 438.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn decimal_to_rational_pays_its_normalization_and_one_result() {
    let value = decimal(1200, 2);
    let run = to_rational(&value, Script::default());
    assert_eq!(
        run.paid,
        Paid {
            work: 434,
            results: 1,
            expansion: 2,
            pending: 439
        }
    );
    assert_eq!(run.result.unwrap(), Outcome::Completed(rational(12, 1)));

    let run = to_rational(&value, Script::limits(with(|l| l.work_units = 433)));
    assert_eq!(denial(&run), (Counter::Work, 433, 433, 1, 437));
    assert_eq!(run.paid.results, 0);
    let run = to_rational(&value, Script::limits(with(|l| l.work_units = 434)));
    assert!(matches!(run.result, Ok(Outcome::Completed(_))));

    // A scale zero denominator needs no power: census (0, 1), size grant (2),
    // normalization of 5 over 1 (b = 3: 64 × 64 / 256 = 16 blocks, 1 capacity
    // block, 17 grants), retention.
    let run = to_rational(&decimal(5, 0), Script::default());
    assert_eq!(run.paid.pending, 3 + 17 + 1);
    assert_eq!(run.paid.work, 17);
    assert_eq!(run.paid.results, 1);
}

// ---------------------------------------------------------------------------
// Exact grid membership
// ---------------------------------------------------------------------------

/// A grid predicate retains no result, whatever its answer.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-7")]
fn a_grid_predicate_consumes_no_result_unit() {
    let grid = target(0, 10, 0, 2, RoundingMode::Exact);
    for (value, answer) in [
        (rational(3, 1), true),
        (rational(1, 2), true),
        (rational(1, 4), false),
        (rational(1, 20), true),
        (rational(1, 8), false),
        (rational(1, 3), false),
        (rational(11, 1), false),
    ] {
        let none = Script::limits(with(|l| l.result_units = 0));
        let run = contains(&grid, &value, none);
        assert_eq!(run.result, Ok(answer), "{value:?}");
        assert_eq!(run.paid.results, 0);
    }
}

/// With `smax = 20` under a scale-expansion limit of 10, 3 and 1/3 answer as
/// the unmetered membership does: 3 needs no scale and 1/3 is not on any
/// grid. A value that needs scale 15 is denied at its size grant.
///
/// For 1/2: copy of the denominator (0); the ladder for two over a limit of
/// 21 divides once (1, 2, 3), squares the entry (4) and finds the next
/// division of 1 by 4 leaves a remainder (5, 6, 7), then retries 4 and 2 (8 to
/// 13); for five the ladder is a pair and its retry (14 to 19); the size
/// grant (20), `5^1` (21), `1 × 5` (22), the orders of 5 against 0 and 10 (23,
/// 24). For 2^-15 the ladder for two climbs through four widths (copy 0, four
/// divisions with three squares, 1 to 15, and three retries, 16 to 24), five
/// takes 25 to 30, and the size grant at 31 is denied.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-7")]
fn grid_membership_factors_the_denominator_before_it_charges_a_scale() {
    let grid = target(0, 10, 0, 20, RoundingMode::Exact);
    let limited = || Script::limits(with(|l| l.scale_expansion = 10));

    let run = contains(&grid, &rational(3, 1), limited());
    assert_eq!(run.result, Ok(true));
    // The integer needs no power: the size grant (0) and the two orders.
    assert_eq!(run.paid.pending, 3);
    assert_eq!(run.paid.expansion, 0);

    let run = contains(&grid, &rational(1, 3), limited());
    assert_eq!(run.result, Ok(false));
    assert_eq!(run.paid.expansion, 0);
    assert!(run.largest_reserve < 256);

    let run = contains(&grid, &rational(1, 2), limited());
    assert_eq!(run.result, Ok(true));
    assert_eq!(run.paid.expansion, 1);
    assert_eq!(run.paid.pending, 25);

    let run = contains(&grid, &rational(1, 32_768), limited());
    assert_eq!(
        denial(&run),
        (Counter::Size(LimitKind::ScaleExpansion), 10, 0, 15, 31),
        "{:?}",
        run.result
    );

    // Beyond smax the value is simply not on the grid.
    let run = contains(&grid, &rational(1, 1 << 21), limited());
    assert_eq!(run.result, Ok(false));
    assert_eq!(run.paid.expansion, 0);

    // A near-maximal smax does not materialize a power for 1/3.
    let wide = target(0, 10, 0, u64::from(u32::MAX - 1), RoundingMode::Exact);
    let started = Instant::now();
    let run = contains(&wide, &rational(1, 3), Script::default());
    assert_eq!(run.result, Ok(false));
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(run.largest_reserve < 256);
}

/// Membership lifts the exact coefficient to `smin`: with `0..=10` and scales
/// `2..=3`, 3 is 300 at scale two, outside; with `0..=900` it is inside and a
/// bound of equal digits (`200`) decides by the shifted product.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-7")]
fn grid_membership_lifts_the_coefficient_to_the_minimum_scale() {
    let three = rational(3, 1);
    for (upper, answer) in [
        (10, false),
        (200, false),
        (299, false),
        (300, true),
        (900, true),
    ] {
        let grid = target(0, upper, 2, 3, RoundingMode::Exact);
        let run = contains(&grid, &three, Script::default());
        assert_eq!(run.result, Ok(answer), "0..={upper}");
    }
    let grid = target(-900, -100, 2, 3, RoundingMode::Exact);
    for (value, answer) in [(-3, true), (-1, true), (-9, true), (3, false), (-10, false)] {
        let run = contains(&grid, &rational(value, 1), Script::default());
        assert_eq!(run.result, Ok(answer), "{value}");
    }
    // A fraction already past smin needs no lift: 3/10 is 3 at scale one.
    let grid = target(0, 5, 0, 3, RoundingMode::Exact);
    assert_eq!(
        contains(&grid, &rational(3, 10), Script::default()).result,
        Ok(true)
    );
    assert_eq!(
        contains(&grid, &rational(7, 10), Script::default()).result,
        Ok(false)
    );
}

// ---------------------------------------------------------------------------
// Agreement with an independent reference over small values
// ---------------------------------------------------------------------------

/// The expected result of rounding `coefficient × 10^-scale` into a target,
/// from integer division alone: the floor and remainder of `c / 10^k` for a
/// reduction, `c × 10^k` for an expansion, then the mode's choice, and the
/// QSpec-FR-140 membership of the normalized pair.
#[derive(Debug, Eq, PartialEq)]
enum Expected {
    Inexact,
    OutOfDomain,
    /// Rounded coefficient at the target scale, and whether a fraction was
    /// discarded.
    Completed(i128, bool),
}

fn pow10(exponent: u32) -> i128 {
    10_i128.pow(exponent)
}

fn expected_round(
    coefficient: i128,
    scale: u32,
    (lower, upper, min_scale, max_scale): (i128, i128, u32, u32),
    mode: RoundingMode,
) -> Expected {
    let (rounded, discarded) = if max_scale >= scale {
        (coefficient * pow10(max_scale - scale), false)
    } else {
        let divisor = pow10(scale - max_scale);
        let floor = coefficient.div_euclid(divisor);
        let remainder = coefficient.rem_euclid(divisor);
        if remainder == 0 {
            (floor, false)
        } else {
            let twice = 2 * remainder;
            let ceiling = match mode {
                RoundingMode::Exact => return Expected::Inexact,
                RoundingMode::TowardZero => coefficient < 0,
                RoundingMode::TowardPositive => true,
                RoundingMode::TowardNegative => false,
                RoundingMode::NearestEven => match twice.cmp(&divisor) {
                    Ordering::Less => false,
                    Ordering::Greater => true,
                    Ordering::Equal => floor % 2 != 0,
                },
                RoundingMode::NearestAway => match twice.cmp(&divisor) {
                    Ordering::Less => false,
                    Ordering::Greater => true,
                    Ordering::Equal => coefficient > 0,
                },
            };
            (floor + i128::from(ceiling), true)
        }
    };
    // Normalize: remove trailing zeros while the scale is positive.
    let (mut normalized, mut normalized_scale) = (rounded, max_scale);
    if normalized == 0 {
        normalized_scale = 0;
    }
    while normalized_scale > 0 && normalized % 10 == 0 {
        normalized /= 10;
        normalized_scale -= 1;
    }
    let member_scale = normalized_scale.max(min_scale);
    let member = normalized * pow10(member_scale - normalized_scale);
    if member_scale > max_scale || member < lower || member > upper {
        Expected::OutOfDomain
    } else {
        Expected::Completed(rounded, discarded)
    }
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-7")]
fn round_agrees_with_an_independent_reference_over_a_grid() {
    let types: [(i128, i128, u32, u32); 6] = [
        (-100_000, 100_000, 0, 2),
        (0, 10, 0, 1),
        (-10, 10, 1, 1),
        (-1000, 1000, 0, 0),
        (-5, 5, 2, 3),
        (0, 1000, 1, 3),
    ];
    let coefficients: [i128; 14] = [
        -1250, -105, -15, -5, -1, 0, 1, 5, 15, 25, 99, 100, 125, 1250,
    ];
    for bounds in types {
        let (lower, upper, min_scale, max_scale) = bounds;
        for mode in MODES {
            let grid = DecimalType::new(
                Integer::from(lower),
                Integer::from(upper),
                u64::from(min_scale),
                u64::from(max_scale),
                mode,
            )
            .unwrap();
            for coefficient in coefficients {
                for scale in 0..5 {
                    let value = Decimal::new(Integer::from(coefficient), scale);
                    let what = format!(
                        "{coefficient}e-{scale} into {lower}..={upper} scales {min_scale}..={max_scale} {mode:?}"
                    );
                    let outcome = round(&value, &grid, Script::default())
                        .result
                        .expect("an ordinary rounding is not stopped");
                    match (expected_round(coefficient, scale, bounds, mode), outcome) {
                        (Expected::Inexact, Outcome::Refused(Refusal::InexactDecimal { .. }))
                        | (
                            Expected::OutOfDomain,
                            Outcome::Refused(Refusal::DecimalOutOfDomain { .. }),
                        ) => {}
                        (Expected::Completed(rounded, discarded), Outcome::Completed(result)) => {
                            assert_eq!(
                                pair(&result),
                                (Integer::from(rounded), max_scale),
                                "{what}"
                            );
                            assert_eq!(result.loss().is_some(), discarded, "{what}");
                            if let Some(loss) = result.loss() {
                                let exact = Rational::new(
                                    Integer::from(coefficient),
                                    Integer::from(pow10(scale)),
                                )
                                .unwrap();
                                assert_eq!(loss.exact(), exact, "{what}");
                                assert_eq!(loss.rounded_coefficient(), &Integer::from(rounded));
                                assert_eq!(loss.rounded_scale(), max_scale);
                                assert_eq!(loss.mode(), mode);
                            }
                        }
                        (expected, outcome) => {
                            panic!("{what}: expected {expected:?}, got {outcome:?}")
                        }
                    }
                }
            }
        }
    }
}

/// The least `k <= smax` with `d | n × 10^k` is the scale of the exact
/// coefficient `n × 10^k / d`; the value is a member when `s* = max(k, smin)`
/// and `lo <= c × 10^(s* - k) <= hi`.
fn expected_member(
    numerator: i128,
    denominator: i128,
    (lower, upper, min_scale, max_scale): (i128, i128, u32, u32),
) -> bool {
    let Some(scale) = (0..=max_scale).find(|&k| (numerator * pow10(k)) % denominator == 0) else {
        return false;
    };
    let coefficient = numerator * pow10(scale) / denominator;
    let member_scale = scale.max(min_scale);
    let member = coefficient * pow10(member_scale - scale);
    member_scale <= max_scale && lower <= member && member <= upper
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-7")]
fn grid_membership_agrees_with_an_independent_reference_over_a_grid() {
    let types: [(i128, i128, u32, u32); 7] = [
        (0, 10, 0, 1),
        (-10, 10, 0, 2),
        (0, 1000, 2, 3),
        (0, 10, 0, 0),
        (-5, 5, 1, 1),
        (-100_000, 100_000, 0, 6),
        (-900, -100, 2, 3),
    ];
    let denominators: [i128; 15] = [1, 2, 3, 4, 5, 6, 8, 10, 16, 20, 25, 40, 125, 1000, 1 << 7];
    for bounds in types {
        let (lower, upper, min_scale, max_scale) = bounds;
        let grid = DecimalType::new(
            Integer::from(lower),
            Integer::from(upper),
            u64::from(min_scale),
            u64::from(max_scale),
            RoundingMode::Exact,
        )
        .unwrap();
        for denominator in denominators {
            for numerator in -12..=12_i128 {
                let value =
                    Rational::new(Integer::from(numerator), Integer::from(denominator)).unwrap();
                let run = contains(&grid, &value, Script::default());
                assert_eq!(
                    run.result,
                    Ok(expected_member(numerator, denominator, bounds)),
                    "{numerator}/{denominator} in {lower}..={upper} scales {min_scale}..={max_scale}"
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Cancellation and the caller's funding
// ---------------------------------------------------------------------------

#[test]
#[trace("FR-418-AC-2")]
fn a_cancelled_cursor_consumes_nothing_on_every_route() {
    let pre = || Script {
        pre_cancelled: true,
        ..Script::default()
    };
    let nothing = Paid {
        work: 0,
        results: 0,
        expansion: 0,
        pending: 0,
    };
    let grid = target(-1000, 1000, 1, 1, RoundingMode::NearestEven);
    let run = round(&decimal(125, 2), &grid, pre());
    assert_cancelled(&run);
    assert_eq!((run.paid, run.requests), (nothing, 0));

    let run = widen(&int(12), &grid, pre());
    assert_cancelled(&run);
    assert_eq!(run.requests, 0);
    assert_eq!(run.paid.pending, 0);

    let run = to_rational(&decimal(1200, 2), pre());
    assert_cancelled(&run);
    assert_eq!(run.requests, 0);
    assert_eq!(run.paid.pending, 0);

    // An integer value is checked at its size grant; a fraction first copies
    // its denominator.
    let grid = target(0, 10, 0, 2, RoundingMode::Exact);
    for value in [rational(3, 1), rational(1, 2)] {
        let run = contains(&grid, &value, pre());
        assert_cancelled(&run);
        assert_eq!(run.requests, 0);
        assert_eq!(run.paid.pending, 0);
        assert_eq!(run.paid.results, 0);
    }
}

/// A cancellation raised while the first native request is shown is seen at
/// the next safe point of that same step; a later one stops between grants
/// with nothing retained and the pending ordinal where the work stopped.
#[test]
#[trace("FR-418-AC-2")]
fn a_cancellation_during_the_work_stops_without_a_result() {
    let grid = target(-1000, 1000, 1, 1, RoundingMode::NearestEven);
    let input = decimal(125, 2);
    let full = round(&input, &grid, Script::default());
    assert_eq!(full.paid.pending, 28);

    let run = round(
        &input,
        &grid,
        Script {
            cancel_at: Some(0),
            ..Script::default()
        },
    );
    assert_cancelled(&run);
    assert_eq!(run.paid.pending, 1, "the census size grant alone is paid");
    assert_eq!(run.paid.results, 0);

    let midway = full.requests / 2;
    let run = round(
        &input,
        &grid,
        Script {
            cancel_at: Some(midway),
            ..Script::default()
        },
    );
    assert_cancelled(&run);
    assert_eq!(run.paid.results, 0);
    assert!(run.paid.pending > 1 && run.paid.pending < 28);
    assert!(
        run.requests < full.requests,
        "the stopped run makes fewer requests"
    );
}

/// A refusal by the caller's callback is `Funding` with the caller's value
/// unchanged, whatever grants were paid stay paid, and nothing is retained
/// unless the refusal comes after the retention.
#[test]
#[trace("FR-418-AC-2")]
fn a_refusing_callback_returns_its_own_error_and_keeps_paid_grants() {
    let grid = target(-1000, 1000, 1, 1, RoundingMode::NearestEven);
    let input = decimal(125, 2);

    let run = round(
        &input,
        &grid,
        Script {
            refuse_at: Some(0),
            ..Script::default()
        },
    );
    assert_eq!(run.result.map(|_| ()), Err(V2Funded::Funding("refused")));
    assert_eq!(run.paid.pending, 1, "the census size grant was paid");
    assert_eq!(run.paid.results, 0);

    // The last native request is the normalization of the result, which runs
    // after the one retention was admitted.
    let full = round(&input, &grid, Script::default());
    let run = round(
        &input,
        &grid,
        Script {
            refuse_at: Some(full.requests - 1),
            ..Script::default()
        },
    );
    assert_eq!(run.result.map(|_| ()), Err(V2Funded::Funding("refused")));
    assert_eq!(run.paid.results, 1);
    assert_eq!(run.paid.pending, 28);

    let run = widen(
        &int(12),
        &target(-10_000, 10_000, 2, 2, RoundingMode::Exact),
        Script {
            refuse_at: Some(0),
            ..Script::default()
        },
    );
    assert_eq!(run.result.map(|_| ()), Err(V2Funded::Funding("refused")));
    assert_eq!(run.paid.results, 0);
    let run = to_rational(
        &decimal(1200, 2),
        Script {
            refuse_at: Some(0),
            ..Script::default()
        },
    );
    assert_eq!(run.result.map(|_| ()), Err(V2Funded::Funding("refused")));
    assert_eq!(run.paid.results, 0);
}

/// Exactly one result unit on each retaining route, none on a refusal and
/// none on the predicate.
#[test]
#[trace("FR-418-AC-2")]
fn each_retaining_route_pays_one_result_unit() {
    let one = Script::limits(with(|l| l.result_units = 1));
    let grid = target(-10_000, 10_000, 2, 2, RoundingMode::Exact);
    let run = widen(&int(12), &grid, one);
    assert_eq!(run.paid.results, 1);
    assert!(matches!(run.result, Ok(Outcome::Completed(_))));

    let one = Script::limits(with(|l| l.result_units = 1));
    let run = round(&decimal(12, 0), &grid, one);
    assert_eq!(run.paid.results, 1);
    assert!(matches!(run.result, Ok(Outcome::Completed(_))));

    let one = Script::limits(with(|l| l.result_units = 1));
    let run = to_rational(&decimal(12, 1), one);
    assert_eq!(run.paid.results, 1);
    assert!(matches!(run.result, Ok(Outcome::Completed(_))));

    // With no result unit the retention is the denied event: widening's
    // retention is ordinal 5.
    let none = Script::limits(with(|l| l.result_units = 0));
    let run = widen(&int(12), &grid, none);
    assert_eq!(denial(&run), (Counter::Results, 0, 0, 1, 5));
}
