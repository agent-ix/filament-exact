// SPDX-License-Identifier: AGPL-3.0-or-later
//! Rational-to-Decimal placement, rounding, membership and retention on the
//! caller's cursor, and the scale-zero integer placement.
//!
//! Every ordinal, amount and request count below is derived by hand from the
//! schedule rules, not read from the schedule functions. The ordinary
//! operations each make the grants these routes name:
//!
//! - the census of a one-limb integer: two size grants; an exact copy, a power
//!   of ten or of five, an arithmetic step and an integer order: one each; a
//!   division pair: three; the retention: one;
//! - the grid test of a denominator `d` against a target of scale `T` is a copy
//!   of `d` (one grant) and then, for the prime two and, unless the twos
//!   exceed `T`, five, a ladder of divisions that counts at most `T + 1`
//!   factors of the prime; for `d = 1` there is none and no copy. A prime
//!   absent from `d` costs 6 grants (the pair and its retry); a prime dividing
//!   `d` with room under the cap costs 13 (the pair that divides, the square,
//!   the pair that leaves a remainder, and both entries once more); a cap that
//!   is reached stops the ladder without those. A rounding then completes the
//!   counts its loss needs, from the rest, and skips a rest of one.

use std::cell::RefCell;
use std::cmp::Ordering;
use std::time::{Duration, Instant};

use filament_exact::accounting_v2::{
    AdmissionResult, Counter, Cursor, DenialRecord, EventDescriptor, EventKind, EventLocus,
    PreflightStop, SelectedAccount,
};
use filament_exact::{
    integer_to_decimal_v2_with_funding, rational_to_decimal_unretained_v2_with_funding,
    rational_to_decimal_v2_with_funding, rational_to_integer_v2_with_funding, Cancel, CancelCause,
    CheckedInvariantCause, DecimalResult, DecimalType, DecimalV2Error, DivisionV2Error,
    InexactTarget, Integer, IntegerPlacement, IntegerPowV2Error, IntegerSeamV2Error,
    IntegerV2Error, LimitKind, OrderNumbersV2Error, Outcome, Rational, Refusal, RoundingMode,
    ScalarLimits, V2Funded, ValueFundingRequest,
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

    fn refusing(index: usize) -> Self {
        Self {
            refuse_at: Some(index),
            ..Self::default()
        }
    }

    fn cancelling(index: usize) -> Self {
        Self {
            cancel_at: Some(index),
            ..Self::default()
        }
    }

    fn pre_cancelled() -> Self {
        Self {
            pre_cancelled: true,
            ..Self::default()
        }
    }
}

struct Run<T> {
    result: Result<T, V2Funded<&'static str, DecimalV2Error>>,
    paid: Paid,
    /// Every native request, in the order it was shown.
    seen: Vec<ValueFundingRequest>,
    largest_reserve: usize,
    /// The ordinals `pending_for` was asked for.
    asked: Vec<u64>,
}

impl<T> Run<T> {
    fn requests(&self) -> usize {
        self.seen.len()
    }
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
    let seen = RefCell::new(Vec::new());
    let mut before = |request: ValueFundingRequest| {
        let index = seen.borrow().len();
        seen.borrow_mut().push(request);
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
    let seen = seen.into_inner();
    let largest_reserve = seen
        .iter()
        .filter_map(|request| match request {
            ValueFundingRequest::Reserve { bytes } => Some(*bytes),
            _ => None,
        })
        .max()
        .unwrap_or(0);
    Run {
        result,
        paid,
        seen,
        largest_reserve,
        asked: Vec::new(),
    }
}

fn place(ty: &DecimalType, value: &Rational, script: Script) -> Run<Outcome<DecimalResult>> {
    let asked = RefCell::new(Vec::new());
    let mut finished = run(script, |cursor, before| {
        rational_to_decimal_v2_with_funding(
            ty,
            value,
            cursor,
            |ordinal| {
                asked.borrow_mut().push(ordinal);
                owner(ordinal)
            },
            &mut |request| before(request),
        )
    });
    finished.asked = asked.into_inner();
    finished
}

fn place_unretained(
    ty: &DecimalType,
    value: &Rational,
    script: Script,
) -> Run<Outcome<DecimalResult>> {
    let asked = RefCell::new(Vec::new());
    let mut finished = run(script, |cursor, before| {
        rational_to_decimal_unretained_v2_with_funding(
            ty,
            value,
            cursor,
            |ordinal| {
                asked.borrow_mut().push(ordinal);
                owner(ordinal)
            },
            &mut |request| before(request),
        )
    });
    finished.asked = asked.into_inner();
    finished
}

fn place_integer(
    ty: &DecimalType,
    value: &Rational,
    script: Script,
) -> Run<Outcome<IntegerPlacement>> {
    let asked = RefCell::new(Vec::new());
    let mut finished = run(script, |cursor, before| {
        rational_to_integer_v2_with_funding(
            ty,
            value,
            cursor,
            |ordinal| {
                asked.borrow_mut().push(ordinal);
                owner(ordinal)
            },
            &mut |request| before(request),
        )
    });
    finished.asked = asked.into_inner();
    finished
}

fn widen(value: &Integer, ty: &DecimalType, script: Script) -> Run<Outcome<DecimalResult>> {
    run(script, |cursor, before| {
        integer_to_decimal_v2_with_funding(value, ty, cursor, owner, &mut |r| before(r))
    })
}

fn completed(outcome: Outcome<DecimalResult>) -> DecimalResult {
    match outcome {
        Outcome::Completed(result) => result,
        other => panic!("expected a completed Decimal, got {other:?}"),
    }
}

fn placed(outcome: Outcome<IntegerPlacement>) -> IntegerPlacement {
    match outcome {
        Outcome::Completed(result) => result,
        other => panic!("expected a placed integer, got {other:?}"),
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

/// The denial of a size gate: counter, limit, requested amount and ordinal.
/// What the earlier grants already held of that counter (the ladder's
/// divisions gate their own operand sizes) is not the gate's.
fn gate<T: core::fmt::Debug>(run: &Run<T>) -> (Counter, u64, u64, u64) {
    let (counter, limit, _, next, ordinal) = denial(run);
    (counter, limit, next, ordinal)
}

fn is_cancelled<T: core::fmt::Debug>(run: &Run<T>) -> bool {
    matches!(
        &run.result,
        Err(V2Funded::Accounting(error)) if matches!(halt(error), Halt::Cancelled)
    )
}

fn assert_cancelled<T: core::fmt::Debug>(run: &Run<T>) {
    assert!(
        is_cancelled(run),
        "expected a cancellation: {:?}",
        run.result
    );
}

fn is_refused<T>(run: &Run<T>) -> bool {
    matches!(&run.result, Err(V2Funded::Funding("refused")))
}

/// Sets one counter of a limit set.
type LimitSetter = fn(&mut ScalarLimits, u64);

const MODES: [RoundingMode; 6] = [
    RoundingMode::Exact,
    RoundingMode::TowardZero,
    RoundingMode::TowardPositive,
    RoundingMode::TowardNegative,
    RoundingMode::NearestEven,
    RoundingMode::NearestAway,
];

const WORK: ValueFundingRequest = ValueFundingRequest::Work { units: 1 };
const INIT: ValueFundingRequest = ValueFundingRequest::InitializeInteger {
    previous_limbs32: 0,
    initialized_limbs32: 1,
};

/// The native requests of the copy of a target with one-limb bounds into a
/// refusal: the type's `Work`; for each of the two bounds a `Work` and the
/// initialization of its one limb; and the box's `Work` and a `Reserve` of the
/// target's size.
fn target_copy() -> Vec<ValueFundingRequest> {
    vec![
        WORK,
        WORK,
        INIT,
        WORK,
        INIT,
        WORK,
        ValueFundingRequest::Reserve {
            bytes: core::mem::size_of::<DecimalType>(),
        },
    ]
}

// ---------------------------------------------------------------------------
// The independent reference
// ---------------------------------------------------------------------------

fn pow10(exponent: u32) -> i128 {
    10_i128.pow(exponent)
}

/// What the reference says a placement does.
#[derive(Debug, Eq, PartialEq)]
enum Expected {
    Inexact,
    OutOfDomain,
    /// The coefficient at the target scale, and whether a fraction was
    /// discarded.
    Completed(i128, bool),
}

/// The placement of `numerator / denominator` into a target, from integer
/// arithmetic alone. The value scaled to the target is `numerator × 10^smax`
/// over `denominator`; its floor and the distances to the floor and to the
/// ceiling decide every mode (nearest picks the nearer, a tie goes to the even
/// neighbour or away from zero). Membership is QSpec-FR-140's: the normalized
/// pair, lifted to `max(scale, smin)`, within `lo..=hi`.
fn expected(
    numerator: i128,
    denominator: i128,
    (lower, upper, min_scale, max_scale): (i128, i128, u32, u32),
    mode: RoundingMode,
) -> Expected {
    let scaled = numerator * pow10(max_scale);
    let floor = scaled.div_euclid(denominator);
    let below = scaled.rem_euclid(denominator);
    let (coefficient, lost) = if below == 0 {
        (floor, false)
    } else {
        let above = denominator - below;
        let ceiling = match mode {
            RoundingMode::Exact => return Expected::Inexact,
            RoundingMode::TowardZero => numerator < 0,
            RoundingMode::TowardPositive => true,
            RoundingMode::TowardNegative => false,
            RoundingMode::NearestEven => match below.cmp(&above) {
                Ordering::Less => false,
                Ordering::Greater => true,
                Ordering::Equal => floor.rem_euclid(2) == 1,
            },
            RoundingMode::NearestAway => match below.cmp(&above) {
                Ordering::Less => false,
                Ordering::Greater => true,
                Ordering::Equal => numerator > 0,
            },
        };
        (floor + i128::from(ceiling), true)
    };
    let (mut normalized, mut scale) = (coefficient, max_scale);
    if normalized == 0 {
        scale = 0;
    }
    while scale > 0 && normalized % 10 == 0 {
        normalized /= 10;
        scale -= 1;
    }
    let member_scale = scale.max(min_scale);
    let member = normalized * pow10(member_scale - scale);
    if member_scale > max_scale || member < lower || member > upper {
        Expected::OutOfDomain
    } else {
        Expected::Completed(coefficient, lost)
    }
}

fn big(value: i128) -> Integer {
    Integer::from(value)
}

fn ratio(numerator: i128, denominator: i128) -> Rational {
    Rational::new(big(numerator), big(denominator)).unwrap()
}

fn check_loss(
    loss: Option<&filament_exact::DecimalLoss>,
    lost: bool,
    (numerator, denominator): (i128, i128),
    coefficient: i128,
    scale: u32,
    mode: RoundingMode,
    what: &str,
) {
    assert_eq!(loss.is_some(), lost, "{what}");
    if let Some(loss) = loss {
        assert_eq!(loss.exact(), ratio(numerator, denominator), "{what}");
        assert_eq!(loss.rounded_coefficient(), &big(coefficient), "{what}");
        assert_eq!(loss.rounded_scale(), scale, "{what}");
        assert_eq!(loss.mode(), mode, "{what}");
    }
}

const DENOMINATORS: [i128; 17] = [
    1,
    2,
    3,
    4,
    5,
    6,
    7,
    8,
    9,
    10,
    16,
    20,
    25,
    40,
    125,
    1000,
    1 << 7,
];

/// Every denominator, six modes and a spread of signed numerators against six
/// targets, in both the Decimal and the integer entry where it applies.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-7")]
fn placement_agrees_with_an_independent_reference_over_a_grid() {
    let types: [(i128, i128, u32, u32); 7] = [
        (-100_000, 100_000, 0, 2),
        (0, 10, 0, 1),
        (-10, 10, 1, 1),
        (-1000, 1000, 0, 0),
        (-5, 5, 2, 3),
        (0, 1000, 1, 3),
        (-300, 300, 0, 3),
    ];
    for bounds in types {
        let (lower, upper, min_scale, max_scale) = bounds;
        for mode in MODES {
            let ty = DecimalType::new(
                big(lower),
                big(upper),
                u64::from(min_scale),
                u64::from(max_scale),
                mode,
            )
            .unwrap();
            for denominator in DENOMINATORS {
                for numerator in -12..=12_i128 {
                    let what = format!(
                        "{numerator}/{denominator} into {lower}..={upper} scales \
                         {min_scale}..={max_scale} {mode:?}"
                    );
                    let value = ratio(numerator, denominator);
                    let run = place(&ty, &value, Script::default());
                    let outcome = run
                        .result
                        .as_ref()
                        .expect("an ordinary placement completes");
                    let want = expected(numerator, denominator, bounds, mode);
                    match (&want, outcome) {
                        (Expected::Inexact, Outcome::Refused(Refusal::InexactDecimal { .. }))
                        | (
                            Expected::OutOfDomain,
                            Outcome::Refused(Refusal::DecimalOutOfDomain { .. }),
                        ) => assert_eq!(run.paid.results, 0, "{what}"),
                        (Expected::Completed(coefficient, lost), Outcome::Completed(result)) => {
                            assert_eq!(pair(result), (big(*coefficient), max_scale), "{what}");
                            check_loss(
                                result.loss(),
                                *lost,
                                (numerator, denominator),
                                *coefficient,
                                max_scale,
                                mode,
                                &what,
                            );
                            assert_eq!(run.paid.results, 1, "{what}");
                            assert_eq!(run.paid.work, 0, "{what}");
                            assert_eq!(run.paid.pending, *run.asked.last().unwrap(), "{what}");
                        }
                        _ => panic!("{what}: expected {want:?}, got {outcome:?}"),
                    }
                }
            }
        }
    }
}

/// The scale-zero entry against the same reference at `smax = 0`: the integer,
/// its loss and the interval membership, and never a retained result.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-7")]
fn integer_placement_agrees_with_an_independent_reference_over_a_grid() {
    let types: [(i128, i128); 4] = [(-1000, 1000), (0, 3), (-2, 2), (1, 1)];
    for (lower, upper) in types {
        for mode in MODES {
            let ty = DecimalType::new(big(lower), big(upper), 0, 0, mode).unwrap();
            for denominator in DENOMINATORS {
                for numerator in -12..=12_i128 {
                    let what = format!("{numerator}/{denominator} into {lower}..={upper} {mode:?}");
                    let value = ratio(numerator, denominator);
                    let run = place_integer(&ty, &value, Script::default());
                    let outcome = run
                        .result
                        .as_ref()
                        .expect("an ordinary placement completes");
                    let want = expected(numerator, denominator, (lower, upper, 0, 0), mode);
                    assert_eq!(run.paid.results, 0, "{what}: the owner retains");
                    match (&want, outcome) {
                        (Expected::Inexact, Outcome::Refused(Refusal::InexactDecimal { .. }))
                        | (
                            Expected::OutOfDomain,
                            Outcome::Refused(Refusal::DecimalOutOfDomain { .. }),
                        ) => {}
                        (Expected::Completed(coefficient, lost), Outcome::Completed(result)) => {
                            assert_eq!(result.coefficient(), &big(*coefficient), "{what}");
                            check_loss(
                                result.loss(),
                                *lost,
                                (numerator, denominator),
                                *coefficient,
                                0,
                                mode,
                                &what,
                            );
                        }
                        _ => panic!("{what}: expected {want:?}, got {outcome:?}"),
                    }
                }
            }
        }
    }
}

/// The FR-365 tie table, by hand: halves and the other tenths of both signs
/// placed at scale zero, and a quarter at scale one. Plus one half rounds to 1
/// and minus one half to -1 away from zero; nearest-even picks the even
/// neighbour.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-7")]
fn every_mode_rounds_ties_and_negatives_as_the_table_says() {
    use RoundingMode::{NearestAway, NearestEven, TowardNegative, TowardPositive, TowardZero};
    // (mode, numerator, denominator, expected integer at scale zero)
    let table: &[(RoundingMode, i64, i64, i64)] = &[
        (TowardZero, 1, 2, 0),
        (TowardZero, -1, 2, 0),
        (TowardZero, 7, 3, 2),
        (TowardZero, -7, 3, -2),
        (TowardPositive, 1, 2, 1),
        (TowardPositive, -1, 2, 0),
        (TowardPositive, 7, 3, 3),
        (TowardPositive, -7, 3, -2),
        (TowardNegative, 1, 2, 0),
        (TowardNegative, -1, 2, -1),
        (TowardNegative, 7, 3, 2),
        (TowardNegative, -7, 3, -3),
        (NearestEven, 1, 2, 0),
        (NearestEven, -1, 2, 0),
        (NearestEven, 3, 2, 2),
        (NearestEven, -3, 2, -2),
        (NearestEven, 5, 2, 2),
        (NearestEven, -5, 2, -2),
        (NearestEven, 7, 3, 2),
        (NearestEven, 8, 3, 3),
        (NearestEven, -7, 3, -2),
        (NearestEven, -8, 3, -3),
        (NearestAway, 1, 2, 1),
        (NearestAway, -1, 2, -1),
        (NearestAway, 3, 2, 2),
        (NearestAway, -3, 2, -2),
        (NearestAway, 5, 2, 3),
        (NearestAway, -5, 2, -3),
        (NearestAway, 7, 3, 2),
        (NearestAway, 8, 3, 3),
        (NearestAway, -7, 3, -2),
        (NearestAway, -8, 3, -3),
    ];
    for &(mode, numerator, denominator, wanted) in table {
        let ty = target(-10, 10, 0, 0, mode);
        let value = rational(numerator, denominator);
        let what = format!("{mode:?} {numerator}/{denominator}");

        let run = place(&ty, &value, Script::default());
        let result = completed(run.result.expect("completes"));
        assert_eq!(pair(&result), (int(wanted), 0), "{what}");
        let loss = result.loss().expect("a discarded fraction leaves a loss");
        assert_eq!(loss.exact(), value, "{what}");
        assert_eq!(loss.rounded_coefficient(), &int(wanted), "{what}");
        assert_eq!(loss.rounded_scale(), 0);
        assert_eq!(loss.mode(), mode);

        let run = place_integer(&ty, &value, Script::default());
        let (coefficient, loss) = placed(run.result.expect("completes")).into_parts();
        assert_eq!(coefficient, int(wanted), "{what}");
        assert_eq!(loss.expect("a loss").exact(), value, "{what}");
    }
    // A quarter at one decimal is a tie of 2.5 tenths.
    let ty = target(-10, 10, 1, 1, NearestEven);
    let run = place(&ty, &rational(1, 4), Script::default());
    assert_eq!(pair(&completed(run.result.unwrap())), (int(2), 1));
    let ty = target(-10, 10, 1, 1, NearestAway);
    let run = place(&ty, &rational(-1, 4), Script::default());
    assert_eq!(pair(&completed(run.result.unwrap())), (int(-3), 1));
}

// ---------------------------------------------------------------------------
// Exact placement, hand-pinned
// ---------------------------------------------------------------------------

/// 3/4 into `Decimal[-1000, 1000; 2, 2; exact]` is on the grid, 75 at scale
/// two, and has no loss.
///
/// Events: the copy of 4 (0); the ladder of two over the cap of three:
/// the pair that divides (1, 2, 3), the square 2 × 2 (4), the pair of 2 by 4
/// that leaves a remainder (5, 6, 7), then the entry 4 again (8, 9, 10) and 2
/// (11, 12, 13) which divides, so two factors of two; the ladder of five over
/// the remaining one: a pair that leaves a remainder and its retry (14 to 19).
/// The census of 3 (20, 21); the one size grant (22); `5^2` (23); `3 × 25`
/// (24); the two bound orders (25, 26); the retention (27), so the owner
/// continues at 28.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-7")]
fn a_grid_value_is_placed_at_the_target_scale_with_one_result() {
    let ty = target(-1000, 1000, 2, 2, RoundingMode::Exact);
    let run = place(&ty, &rational(3, 4), Script::default());
    assert_eq!(
        run.paid,
        Paid {
            work: 0,
            results: 1,
            expansion: 2,
            pending: 28
        }
    );
    assert_eq!(
        run.asked.last(),
        Some(&28),
        "the owner event follows the retention"
    );
    let result = completed(run.result.unwrap());
    assert_eq!(pair(&result), (int(75), 2));
    assert!(result.loss().is_none());

    // The same value at scale four lifts by the one `10^2` more: `5^2` (23),
    // `3 × 25` (24), `10^2` (25), `75 × 100` (26), the orders (27, 28) and the
    // retention (29).
    let ty = target(-100_000, 100_000, 4, 4, RoundingMode::Exact);
    let run = place(&ty, &rational(3, 4), Script::default());
    assert_eq!(
        run.paid,
        Paid {
            work: 0,
            results: 1,
            expansion: 4,
            pending: 30
        }
    );
    assert_eq!(pair(&completed(run.result.unwrap())), (int(7500), 4));

    // An integer and zero need no factor ladder and no power of five or two.
    // 12 at scale one: census (0, 1), size grant (2), `10^1` (3), `12 × 10`
    // (4), orders (5, 6), retention (7).
    let ty = target(-1000, 1000, 1, 1, RoundingMode::Exact);
    let run = place(&ty, &rational(12, 1), Script::default());
    assert_eq!(run.paid.pending, 8);
    assert_eq!(pair(&completed(run.result.unwrap())), (int(120), 1));
    // Zero forms no lift: census (0, 1), size grant (2), the copy (3),
    // orders (4, 5), retention (6).
    let run = place(&ty, &rational(0, 1), Script::default());
    assert_eq!(run.paid.pending, 7);
    assert_eq!(run.paid.expansion, 1);
    assert_eq!(pair(&completed(run.result.unwrap())), (int(0), 1));
}

/// 1/3 at two places toward zero is 0.33: the ladder of 3 pays a pair and its
/// retry for each prime (copy 0, then 1 to 12), the census of 1 (13, 14), the
/// size grant (15), `10^2` (16), `1 × 100` (17), the floor pair (18, 19, 20)
/// of 100 by 3, the two copies of the loss (21, 22), the orders (23, 24) and
/// the retention (25).
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-7")]
fn a_rounded_value_pays_its_ladder_scale_division_loss_and_retention() {
    let ty = target(-1000, 1000, 2, 2, RoundingMode::TowardZero);
    let run = place(&ty, &rational(1, 3), Script::default());
    assert_eq!(
        run.paid,
        Paid {
            work: 0,
            results: 1,
            expansion: 2,
            pending: 26
        }
    );
    assert_eq!(run.asked.last(), Some(&26));
    let result = completed(run.result.unwrap());
    assert_eq!(pair(&result), (int(33), 2));
    let loss = result.loss().unwrap();
    assert_eq!(loss.exact(), rational(1, 3));
    assert_eq!(
        (loss.rounded_coefficient(), loss.rounded_scale()),
        (&int(33), 2)
    );

    // 2/3 nearest-even: after the floor pair (18, 19, 20) of 200 by 3, which
    // leaves 2, the doubled remainder (21), its order against 3 (22) and the
    // increment (23); the copies (24, 25), the orders (26, 27), retention 28.
    let ty = target(-1000, 1000, 2, 2, RoundingMode::NearestEven);
    let run = place(&ty, &rational(2, 3), Script::default());
    assert_eq!(run.paid.pending, 29);
    assert_eq!(pair(&completed(run.result.unwrap())), (int(67), 2));

    // 5/2 at scale zero, a tie. After the copy (0) the ladder of two has a cap
    // of one: its one division (1, 2, 3) divides, and the next square would
    // pass the cap, so it stops with one two, more than the target holds. The
    // rest is one, so the loss needs no more divisions. Census of 5 (4, 5);
    // size grant (6); no power at scale zero; the floor pair (7, 8, 9) leaves
    // 1; the doubled remainder (10) ties with 2 (11); the even floor 2 stays;
    // the copies (12, 13), the orders (14, 15) and retention (16). Away from
    // zero adds the increment (12) and so ends at 18.
    let ty = target(-10, 10, 0, 0, RoundingMode::NearestEven);
    let run = place(&ty, &rational(5, 2), Script::default());
    assert_eq!(run.paid.pending, 17);
    assert_eq!(pair(&completed(run.result.unwrap())), (int(2), 0));
    let ty = target(-10, 10, 0, 0, RoundingMode::NearestAway);
    let run = place(&ty, &rational(5, 2), Script::default());
    assert_eq!(run.paid.pending, 18);
    assert_eq!(pair(&completed(run.result.unwrap())), (int(3), 0));
}

// ---------------------------------------------------------------------------
// Refusals
// ---------------------------------------------------------------------------

/// A strict target refuses a value off its grid before anything is sized:
/// 1/3 only after the ladder of its denominator (0 to 12), and an integer
/// target, whose grid is the integers, before any ladder. The refusal carries
/// the target, copied on the caller's channel.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-7")]
fn strict_exact_refuses_inexact_before_any_size_grant() {
    let ty = target(-1000, 1000, 2, 2, RoundingMode::Exact);
    let run = place(&ty, &rational(1, 3), Script::default());
    assert_eq!(
        run.paid,
        Paid {
            work: 0,
            results: 0,
            expansion: 0,
            pending: 13
        }
    );
    let Ok(Outcome::Refused(Refusal::InexactDecimal {
        target: InexactTarget::Decimal(refused),
    })) = &run.result
    else {
        panic!("expected InexactDecimal, got {:?}", run.result);
    };
    assert_eq!(**refused, ty);
    let copy = target_copy();
    assert_eq!(run.seen[run.seen.len() - copy.len()..], copy[..]);

    // A scale that cannot hold the factors is off the grid too: 1/8 needs
    // three places.
    let run = place(&ty, &rational(1, 8), Script::default());
    assert!(matches!(
        run.result,
        Ok(Outcome::Refused(Refusal::InexactDecimal { .. }))
    ));
    assert_eq!(run.paid.expansion, 0);
    assert_eq!(run.paid.results, 0);

    // Scale zero: no ladder, so nothing but the refusal's own requests.
    let ty = target(-1000, 1000, 0, 0, RoundingMode::Exact);
    let run = place(&ty, &rational(1, 3), Script::default());
    assert_eq!(run.paid.pending, 0);
    assert_eq!(run.seen, target_copy());
    assert!(matches!(
        run.result,
        Ok(Outcome::Refused(Refusal::InexactDecimal { .. }))
    ));
    let run = place_integer(&ty, &rational(1, 3), Script::default());
    assert_eq!(run.paid.pending, 0);
    assert_eq!(run.seen, target_copy());
    assert!(matches!(
        run.result,
        Ok(Outcome::Refused(Refusal::InexactDecimal { .. }))
    ));
}

/// A strict target decides its grid from the capped ladder alone. 1/2^5000
/// into `Decimal[-10, 10; 0, 2; exact]`, whose cap is three twos: the copy of
/// the 5001-bit denominator (157 limbs, 628 bytes) is bulk, `ceil(628 / 512) =
/// 2` capacity and `ceil(157 / 256) = 1` compute block, 3 W in 4 grants (0 to
/// 3); the first division by 2 is 157 limbs, `D = 79`, `79 × 162 + 36 × 157 +
/// 64 = 18514` updates (73 blocks) over `16 × 79 + 8 × 157 + 24 = 2544` bytes
/// (5 blocks), 78 W in 81 grants (4 to 84), and divides; the square 2 × 2 is
/// ordinary (85); the division by 4 of the 5000-bit quotient (still 157 limbs)
/// is 78 W in 81 grants (86 to 166), divides, and the count of three reaches
/// the cap so the ladder ends. Three twos exceed two: the value is off the
/// grid, no ladder of five runs, and the refusal follows at 167. W is
/// `3 + 78 + 78 = 159`.
///
/// For 2^20000 the copy is 626 limbs, 2504 bytes: `5 + 3 = 8` W in 9 grants (0
/// to 8); each division is 626 and 625 limbs (`D = 313`): 859 compute and 20
/// capacity blocks, 879 W in 882 grants (9 to 890 and 892 to 1773), the square
/// is 891, and the refusal follows at 1774. W is `8 + 879 + 879 = 1766`. Both
/// are refused `InexactDecimal` under 2000 W, and one short stops on the last
/// compute block of the second division (ordinals 164 and 1771).
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn a_strict_target_refuses_a_large_power_of_two_from_the_capped_ladder() {
    let ty = target(-10, 10, 0, 2, RoundingMode::Exact);
    let cases: [(u32, u64, u64, u64); 2] = [(5000, 159, 167, 164), (20_000, 1766, 1774, 1771)];
    for (exponent, work, pending, last_block) in cases {
        let denominator = Integer::from_big(BigInt::from(2).pow(exponent));
        let value = Rational::new(Integer::one(), denominator).unwrap();
        let run = place(&ty, &value, Script::limits(with(|l| l.work_units = 2000)));
        assert!(
            matches!(
                run.result,
                Ok(Outcome::Refused(Refusal::InexactDecimal { .. }))
            ),
            "2^{exponent}: {:?}",
            run.result
        );
        assert_eq!(
            run.paid,
            Paid {
                work,
                results: 0,
                expansion: 0,
                pending
            },
            "2^{exponent}"
        );

        let run = place(
            &ty,
            &value,
            Script::limits(with(|l| l.work_units = work - 1)),
        );
        assert_eq!(
            denial(&run),
            (Counter::Work, work - 1, work - 1, 1, last_block),
            "2^{exponent}"
        );
        let run = place(&ty, &value, Script::limits(with(|l| l.work_units = work)));
        assert!(matches!(
            run.result,
            Ok(Outcome::Refused(Refusal::InexactDecimal { .. }))
        ));
    }
}

/// The same denominator under a rounding mode completes the counts its loss
/// needs: 1/2^40 toward zero at two places has a cap of three, so the ladder
/// stops with three twos and a rest of 2^37 × 5^3, and the loss ladder divides the
/// rest to its full count. The loss and the value are exact.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-7")]
fn a_rounding_completes_the_factor_counts_its_loss_needs() {
    let denominator = Integer::from_big(BigInt::from(2).pow(40_u32) * BigInt::from(5).pow(3_u32));
    let value = Rational::new(Integer::one(), denominator).unwrap();
    let ty = target(-10, 10, 0, 2, RoundingMode::TowardPositive);
    let run = place(&ty, &value, Script::default());
    let result = completed(run.result.unwrap());
    assert_eq!(pair(&result), (int(1), 2));
    assert_eq!(result.loss().unwrap().exact(), value);
}

/// 7/2 at one place is 35 tenths, outside `-30..=30`: the copy of 2 (0), the
/// ladder of two over a cap of two (one division that divides, no square
/// since it would pass the cap, and the retry: 1 to 6), the ladder of five (7
/// to 12), the census of 7 (13, 14), the size grant (15), `5^1` (16), `7 × 5`
/// (17), the order against the lower bound (18) and the upper bound (19). The
/// refusal retains nothing and carries the target.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-7")]
fn a_value_outside_the_bounds_is_refused_and_retains_nothing() {
    let ty = target(-30, 30, 1, 1, RoundingMode::Exact);
    let none = Script::limits(with(|l| l.result_units = 0));
    let run = place(&ty, &rational(7, 2), none);
    assert_eq!(run.paid.pending, 20);
    assert_eq!(run.paid.results, 0);
    let Ok(Outcome::Refused(Refusal::DecimalOutOfDomain { target: refused })) = &run.result else {
        panic!("expected DecimalOutOfDomain, got {:?}", run.result);
    };
    assert_eq!(**refused, ty);
    let copy = target_copy();
    assert_eq!(run.seen[run.seen.len() - copy.len()..], copy[..]);

    // Below the lower bound the upper one is not reached: one order fewer.
    let run = place(&ty, &rational(-7, 2), Script::default());
    assert_eq!(run.paid.pending, 19);
    assert!(matches!(
        run.result,
        Ok(Outcome::Refused(Refusal::DecimalOutOfDomain { .. }))
    ));

    // A rounded value is judged after rounding: 2/3 is 0.67 and 0.7 only
    // at one place, and the bound is on the rounded coefficient.
    let ty = target(0, 6, 1, 1, RoundingMode::NearestAway);
    let run = place(&ty, &rational(2, 3), Script::default());
    assert!(matches!(
        run.result,
        Ok(Outcome::Refused(Refusal::DecimalOutOfDomain { .. }))
    ));
    assert_eq!(run.paid.results, 0);
    let ty = target(0, 7, 1, 1, RoundingMode::NearestAway);
    let run = place(&ty, &rational(2, 3), Script::default());
    assert_eq!(pair(&completed(run.result.unwrap())), (int(7), 1));
}

/// Membership is QSpec-FR-140's, at `s* = max(s, smin)` of the normalized
/// pair, not at the target scale: with `0..=5` and scales `0..=3`, 3/10 is
/// `3` at scale one, a member although its coefficient at scale three is 300;
/// 7/10 is not. With scales `2..=3` and bound 10, 1 is `100` at `s* = 2`,
/// outside; with bound 200 it is inside.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-7")]
fn membership_is_judged_at_the_membership_scale_of_the_normalized_pair() {
    let ty = target(0, 5, 0, 3, RoundingMode::Exact);
    let run = place(&ty, &rational(3, 10), Script::default());
    assert_eq!(pair(&completed(run.result.unwrap())), (int(300), 3));
    let run = place(&ty, &rational(7, 10), Script::default());
    assert!(matches!(
        run.result,
        Ok(Outcome::Refused(Refusal::DecimalOutOfDomain { .. }))
    ));
    let ty = target(0, 10, 2, 3, RoundingMode::Exact);
    let run = place(&ty, &rational(1, 1), Script::default());
    assert!(matches!(
        run.result,
        Ok(Outcome::Refused(Refusal::DecimalOutOfDomain { .. }))
    ));
    let ty = target(0, 200, 2, 3, RoundingMode::Exact);
    let run = place(&ty, &rational(1, 1), Script::default());
    assert_eq!(pair(&completed(run.result.unwrap())), (int(1000), 3));
}

// ---------------------------------------------------------------------------
// Size gates come first, before any power of ten
// ---------------------------------------------------------------------------

/// 1/3 toward zero at two places: after the ladder (0 to 12) and the census
/// of 1 (13, 14) the one size grant (15) carries `ScaleExpansion = 2`,
/// `IntegerBits = 1 + 7 = 8` (10^2 has 7 bits), `DecimalDigits = 1 + 2 = 3`
/// and `ValueOccurrences = 1`. Each is exact at its amount and denied one
/// short with only the ladder and census paid, and no power is formed. The
/// ladder's own division grants already carry two value occurrences, so that
/// amount is isolated by an integer, which has no ladder: 12 at one place has
/// its census at 0 and 1 and the one grant at 2.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn the_one_size_gate_is_exact_and_one_short_on_its_first_grant() {
    let ty = target(-1000, 1000, 2, 2, RoundingMode::TowardZero);
    let value = rational(1, 3);
    let cases: [(LimitKind, u64, LimitSetter); 3] = [
        (LimitKind::ScaleExpansion, 2, |l, v| l.scale_expansion = v),
        (LimitKind::IntegerBits, 8, |l, v| l.integer_bits = v),
        (LimitKind::DecimalDigits, 3, |l, v| l.decimal_digits = v),
    ];
    for (kind, needed, set) in cases {
        let run = place(&ty, &value, Script::limits(with(|l| set(l, needed - 1))));
        assert_eq!(
            gate(&run),
            (Counter::Size(kind), needed - 1, needed, 15),
            "{kind:?}: {:?}",
            run.result
        );
        assert_eq!(run.paid.pending, 15, "{kind:?}: the ladder and census only");
        assert_eq!(run.paid.results, 0);

        // At its amount the gate admits; a later grant may still ask more of
        // a counter the gate only touched, so only the gate's own pass is
        // asserted.
        let run = place(&ty, &value, Script::limits(with(|l| set(l, needed))));
        assert!(run.paid.pending > 15, "{kind:?}: {:?}", run.result);
    }

    let ty = target(-1000, 1000, 1, 1, RoundingMode::Exact);
    let run = place(
        &ty,
        &rational(12, 1),
        Script::limits(with(|l| l.value_occurrences = 0)),
    );
    assert_eq!(
        gate(&run),
        (Counter::Size(LimitKind::ValueOccurrences), 0, 1, 2)
    );
    assert_eq!(run.paid.pending, 2);
    let run = place(
        &ty,
        &rational(12, 1),
        Script::limits(with(|l| l.value_occurrences = 1)),
    );
    assert!(run.paid.pending > 2, "{:?}", run.result);
}

/// An on-grid value has the same gate: 3/4 at two places forms `5^2` only
/// after the grant at 22, which carries `IntegerBits = 2 + 7 = 9`.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn a_grid_value_has_the_same_first_gate_before_its_powers() {
    let ty = target(-1000, 1000, 2, 2, RoundingMode::Exact);
    let run = place(
        &ty,
        &rational(3, 4),
        Script::limits(with(|l| l.integer_bits = 8)),
    );
    assert_eq!(
        gate(&run),
        (Counter::Size(LimitKind::IntegerBits), 8, 9, 22)
    );
    assert_eq!(run.paid.pending, 22);
    let run = place(
        &ty,
        &rational(3, 4),
        Script::limits(with(|l| l.integer_bits = 9)),
    );
    assert!(run.paid.pending > 22, "{:?}", run.result);
}

/// The largest scale is denied at the one gate, before a power of ten of its
/// size is formed, for a rounded and for a grid value.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn the_largest_scale_is_denied_before_anything_is_allocated() {
    let huge = u64::from(u32::MAX);
    let started = Instant::now();
    for (rounding, value) in [
        (RoundingMode::TowardZero, rational(1, 3)),
        (RoundingMode::Exact, rational(1, 2)),
        (RoundingMode::Exact, rational(5, 1)),
    ] {
        let ty = target(-10, 10, huge, huge, rounding);
        let run = place(&ty, &value, Script::limits(with(|l| l.decimal_digits = 64)));
        let (counter, limit, _, next, _) = denial(&run);
        assert_eq!(
            (counter, limit, next),
            (Counter::Size(LimitKind::DecimalDigits), 64, 1 + huge),
            "{value:?}"
        );
        assert!(run.largest_reserve < 256, "{value:?}");

        let run = place(
            &ty,
            &value,
            Script::limits(with(|l| l.scale_expansion = 1000)),
        );
        let (counter, limit, _, next, _) = denial(&run);
        assert_eq!(
            (counter, limit, next),
            (Counter::Size(LimitKind::ScaleExpansion), 1000, huge),
            "{value:?}"
        );
        assert!(run.largest_reserve < 256, "{value:?}");
    }
    assert!(started.elapsed() < Duration::from_secs(5));
}

// ---------------------------------------------------------------------------
// The scale-zero integer placement
// ---------------------------------------------------------------------------

/// The integer gate has no census and no digit count: 12/1 into
/// `Decimal[-100, 100; 0, 0]` pays the one size grant (0) with
/// `IntegerBits = 4` and `ValueOccurrences = 1`, the copy of the coefficient
/// (1) and the two orders (2, 3), and no result unit: the owner continues at
/// 4. The Decimal entry for the same target pays the census first (0, 1), then
/// its grant (2) with `ScaleExpansion = 0`, `IntegerBits = 4`, `DecimalDigits =
/// 2` and one occurrence, the copy (3), the orders (4, 5) and the retention
/// (6); `integer_to_decimal` at scale zero is that Decimal gate, so it does
/// not stand for the integer placement.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-7")]
fn the_integer_placement_gates_integer_bits_alone_and_retains_nothing() {
    let ty = target(-100, 100, 0, 0, RoundingMode::Exact);
    let value = rational(12, 1);

    let run = place_integer(&ty, &value, Script::default());
    assert_eq!(
        run.paid,
        Paid {
            work: 0,
            results: 0,
            expansion: 0,
            pending: 4
        }
    );
    assert_eq!(run.asked.last(), Some(&4));
    let (coefficient, loss) = placed(run.result.unwrap()).into_parts();
    assert_eq!((coefficient, loss), (int(12), None));

    // No DecimalDigits and no ScaleExpansion are gated: zero limits for both.
    let tight = with(|l| {
        l.decimal_digits = 0;
        l.scale_expansion = 0;
        l.result_units = 0;
    });
    let run = place_integer(&ty, &value, Script::limits(tight));
    assert!(matches!(run.result, Ok(Outcome::Completed(_))));
    // The grant carries IntegerBits 4 and one occurrence.
    let run = place_integer(&ty, &value, Script::limits(with(|l| l.integer_bits = 3)));
    assert_eq!(gate(&run), (Counter::Size(LimitKind::IntegerBits), 3, 4, 0));
    let run = place_integer(
        &ty,
        &value,
        Script::limits(with(|l| l.value_occurrences = 0)),
    );
    assert_eq!(
        gate(&run),
        (Counter::Size(LimitKind::ValueOccurrences), 0, 1, 0)
    );

    // The Decimal entry pays the census and the digit gate.
    let run = place(&ty, &value, Script::default());
    assert_eq!(run.paid.pending, 7);
    assert_eq!(run.paid.results, 1);
    let run = place(&ty, &value, Script::limits(with(|l| l.decimal_digits = 1)));
    let (counter, ..) = denial(&run);
    assert_eq!(counter, Counter::Size(LimitKind::DecimalDigits));

    // integer_to_decimal at scale zero: census (0, 1), size grant (2), the
    // copy (3), retention (4). It gates the digits the integer entry does not,
    // does no rounding, loss or membership, and takes an Integer.
    let run = widen(&int(12), &ty, Script::default());
    assert_eq!(run.paid.pending, 5);
    assert_eq!(run.paid.results, 1);
    let run = widen(
        &int(12),
        &ty,
        Script::limits(with(|l| l.decimal_digits = 1)),
    );
    let (counter, ..) = denial(&run);
    assert_eq!(counter, Counter::Size(LimitKind::DecimalDigits));
}

/// The integer chain of 7/2 nearest-even: the copy of 2 (0) and the ladder of
/// two over a cap of one (1, 2, 3), which leaves a rest of one, the one size
/// grant (4), the floor pair (5, 6, 7) leaving 1, the doubled remainder (8)
/// ordered against 2 (9), a tie to the odd floor 3, so the increment (10), the
/// copies of the loss (11, 12) and the two orders (13, 14). The owner
/// continues at 15 and no result unit is paid.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-7")]
fn a_rounded_integer_pays_its_ladder_division_and_loss_without_a_result() {
    let ty = target(-100, 100, 0, 0, RoundingMode::NearestEven);
    let run = place_integer(&ty, &rational(7, 2), Script::default());
    assert_eq!(
        run.paid,
        Paid {
            work: 0,
            results: 0,
            expansion: 0,
            pending: 15
        }
    );
    let (coefficient, loss) = placed(run.result.unwrap()).into_parts();
    assert_eq!(coefficient, int(4));
    let loss = loss.unwrap();
    assert_eq!(loss.exact(), rational(7, 2));
    assert_eq!(
        (
            loss.rounded_coefficient(),
            loss.rounded_scale(),
            loss.mode()
        ),
        (&int(4), 0, RoundingMode::NearestEven)
    );
}

/// A target with a scale is not an integer placement: the owner's misuse is a
/// checked invariant after the cancellation poll and before any grant.
#[test]
#[trace("FR-418-AC-2")]
fn a_target_with_a_scale_is_not_an_integer_placement() {
    let ty = target(-100, 100, 0, 1, RoundingMode::Exact);
    let run = place_integer(&ty, &rational(12, 1), Script::default());
    assert_eq!(run.paid.pending, 0);
    assert!(run.seen.is_empty());
    assert!(matches!(
        run.result,
        Ok(Outcome::Refused(Refusal::CheckedInvariant {
            cause: CheckedInvariantCause::ExpectedIntegerPlacement
        }))
    ));
    let run = place_integer(&ty, &rational(12, 1), Script::pre_cancelled());
    assert_cancelled(&run);
}

// ---------------------------------------------------------------------------
// Bulk schedules come from the one bulk rule
// ---------------------------------------------------------------------------

/// `10^1000` into `Decimal[-10^1003, 10^1003; 2, 2]` has the census of the
/// round route: 3322 bits in 104 limbs is 6034 updates over 448 bytes, bulk by
/// its updates, `ceil(448 / 512) = 1` capacity and `ceil(6034 / 256) = 24`
/// compute blocks, 25 W in 27 grants (0 to 26). The size grant is 27, `10^2`
/// is ordinary (28), the multiply (`a = 106`, `l = 104`, 424 bytes) is
/// `1 + 1 + 1 + 1` blocks at 29 to 32, the bounds keep both orders ordinary
/// (33, 34) and the retention is 35. The integer is on the grid, so there is
/// no ladder. One work unit short stops on the last multiply block.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn a_bulk_scale_growth_pays_the_providers_blocks_once() {
    let wide = DecimalType::new(
        Integer::zero().sub(&ten_to(1003)),
        ten_to(1003),
        2,
        2,
        RoundingMode::Exact,
    )
    .unwrap();
    let value = Rational::new(ten_to(1000), Integer::one()).unwrap();
    let run = place(&wide, &value, Script::default());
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
    let run = place(&wide, &value, Script::limits(with(|l| l.work_units = 29)));
    assert!(matches!(run.result, Ok(Outcome::Completed(_))));
    let run = place(&wide, &value, Script::limits(with(|l| l.work_units = 28)));
    assert_eq!(denial(&run), (Counter::Work, 28, 28, 1, 32));
    assert_eq!(run.paid.results, 0);
    assert_eq!(run.paid.pending, 32);
}

/// The integer gate has no census, so the same `10^1000` at scale zero is
/// ordinary: the size grant (0), the copy of 416 bytes (1), the orders (2, 3).
/// It pays no work even with none allowed, where the Decimal route pays the
/// 25 W of the census and then the copy (28), orders (29, 30) and retention
/// (31).
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn the_integer_placement_of_a_wide_value_pays_no_census() {
    let wide = DecimalType::new(
        Integer::zero().sub(&ten_to(1003)),
        ten_to(1003),
        0,
        0,
        RoundingMode::Exact,
    )
    .unwrap();
    let value = Rational::new(ten_to(1000), Integer::one()).unwrap();
    let none = || Script::limits(with(|l| l.work_units = 0));
    let run = place_integer(&wide, &value, none());
    assert_eq!(
        run.paid,
        Paid {
            work: 0,
            results: 0,
            expansion: 0,
            pending: 4
        }
    );
    assert_eq!(placed(run.result.unwrap()).coefficient(), &ten_to(1000));

    let run = place(&wide, &value, Script::default());
    assert_eq!(run.paid.work, 25);
    assert_eq!(run.paid.pending, 32);
    let run = place(&wide, &value, none());
    assert_eq!(denial(&run).0, Counter::Work);
}

// ---------------------------------------------------------------------------
// Huge denominators
// ---------------------------------------------------------------------------

/// A denominator over the integer-bits limit is denied at its copy, the
/// first grant, with nothing before it; a strict integer target refuses a
/// huge fraction before copying it at all.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn a_huge_denominator_is_denied_before_it_is_factored() {
    // 10^3000 + 1 has 9966 bits and no factor of two or five.
    let denominator = ten_to(3000).add(&Integer::one());
    let value = Rational::new(Integer::one(), denominator).unwrap();
    let ty = target(-10, 10, 2, 2, RoundingMode::TowardZero);
    let limited = || Script::limits(with(|l| l.integer_bits = 9965));
    let run = place(&ty, &value, limited());
    assert_eq!(
        denial(&run),
        (Counter::Size(LimitKind::IntegerBits), 9965, 0, 9966, 0)
    );
    assert_eq!(run.paid.pending, 0);
    assert!(run.seen.is_empty());

    // Strict integer target: not an integer, decided without the copy.
    let strict = target(-10, 10, 0, 0, RoundingMode::Exact);
    let run = place_integer(&strict, &value, limited());
    assert_eq!(run.paid.pending, 0);
    assert!(matches!(
        run.result,
        Ok(Outcome::Refused(Refusal::InexactDecimal { .. }))
    ));
}

/// A multi-limb denominator, with the owner naming only its own next event.
/// `3^100` is 159 bits in 5 limbs, so each division by it or of it is 274
/// updates over 112 bytes: two compute blocks, 2 W, in a pair of 5 grants.
///
/// 1/3^100 toward zero at two places: the copy of the denominator (0); the
/// ladder for two divides it once and finds the remainder 1 (1 to 5) and
/// retries (6 to 10); for five the same (11 to 20); the census of 1 (21, 22);
/// the size grant (23); `10^2` (24); `1 × 100` (25); the floor pair of 100 by
/// the denominator (26 to 30); the two copies of the loss (31, 32); the orders
/// (33, 34); and the retention (35). Five divisions pay 10 W. The quotient is
/// zero and the whole value is the loss. One work unit short stops on the
/// second compute block of the last pair, ordinal 28, with 9 W paid.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn a_multi_limb_denominator_takes_only_the_ordinal_of_an_opaque_owner_descriptor() {
    let denominator = Integer::from_big(BigInt::from(3).pow(100_u32));
    let value = Rational::new(Integer::one(), denominator).unwrap();
    let ty = target(-10, 10, 2, 2, RoundingMode::TowardZero);
    let run = place(&ty, &value, Script::default());
    assert_eq!(
        run.paid,
        Paid {
            work: 10,
            results: 1,
            expansion: 2,
            pending: 36
        }
    );
    assert_eq!(run.asked.last(), Some(&36));
    let result = completed(run.result.unwrap());
    assert_eq!(pair(&result), (int(0), 2));
    assert_eq!(result.loss().unwrap().exact(), value);

    let run = place(&ty, &value, Script::limits(with(|l| l.work_units = 9)));
    assert_eq!(denial(&run), (Counter::Work, 9, 9, 1, 28));
    assert_eq!(run.paid.results, 0);
    let run = place(&ty, &value, Script::limits(with(|l| l.work_units = 10)));
    assert!(matches!(run.result, Ok(Outcome::Completed(_))));
}

// ---------------------------------------------------------------------------
// One retention, only at the end
// ---------------------------------------------------------------------------

/// The result unit is the last grant and the only one with a result: with none
/// allowed the denial is the retention, at the last ordinal, with everything
/// before it paid, and refusals and the integer route never ask for one.
#[test]
#[trace("FR-418-AC-2")]
fn one_result_unit_is_paid_at_the_end_and_never_on_a_refusal() {
    let none = || Script::limits(with(|l| l.result_units = 0));
    let ty = target(-1000, 1000, 2, 2, RoundingMode::Exact);
    let run = place(&ty, &rational(3, 4), none());
    assert_eq!(denial(&run), (Counter::Results, 0, 0, 1, 27));
    assert_eq!(run.paid.pending, 27);

    let ty = target(-1000, 1000, 2, 2, RoundingMode::TowardZero);
    let run = place(&ty, &rational(1, 3), none());
    assert_eq!(denial(&run), (Counter::Results, 0, 0, 1, 25));

    let run = place(
        &ty,
        &rational(1, 3),
        Script::limits(with(|l| l.result_units = 1)),
    );
    assert_eq!(run.paid.results, 1);

    // The refusals and the integer chain pay none.
    let strict = target(-1000, 1000, 2, 2, RoundingMode::Exact);
    let run = place(&strict, &rational(1, 3), none());
    assert!(matches!(run.result, Ok(Outcome::Refused(_))));
    let narrow = target(-30, 30, 1, 1, RoundingMode::Exact);
    let run = place(&narrow, &rational(7, 2), none());
    assert!(matches!(run.result, Ok(Outcome::Refused(_))));
    let integer = target(-100, 100, 0, 0, RoundingMode::NearestEven);
    let run = place_integer(&integer, &rational(7, 2), none());
    assert!(matches!(run.result, Ok(Outcome::Completed(_))));
}

// ---------------------------------------------------------------------------
// Cancellation and the caller's funding at every request
// ---------------------------------------------------------------------------

/// Refuse and cancel at each native request of a route. A refusal by the
/// caller is its own error, unchanged, with every later request withheld and
/// the grants already paid kept. A cancellation raised while a request is
/// shown stops the route at its next poll, before any result unit, unless no
/// poll follows: the requests after the retention, or the last request of a
/// refusal's target copy.
///
/// `final_requests` is how many trailing requests no poll follows.
fn every_request_stops_as_scripted<T: core::fmt::Debug>(
    route: impl Fn(Script) -> Run<T>,
    final_requests: usize,
    retains: bool,
) {
    let full = route(Script::default());
    let total = full.requests();
    assert!(total > final_requests);
    let mut previous = 0;
    for index in 0..total {
        let run = route(Script::refusing(index));
        assert!(is_refused(&run), "refuse at {index}: {:?}", run.result);
        assert_eq!(run.requests(), index + 1, "no request follows a refusal");
        assert!(run.paid.pending >= previous, "grants stay paid");
        previous = run.paid.pending;
        let retained = retains && index >= total - final_requests;
        assert_eq!(run.paid.results, u64::from(retained), "refuse at {index}");

        let run = route(Script::cancelling(index));
        if index < total - final_requests {
            assert_cancelled(&run);
            assert!(run.requests() > index, "cancel at {index}");
            assert_eq!(run.paid.results, 0, "cancel at {index}");
        } else {
            assert_eq!(run.paid, full.paid, "cancel at {index}");
        }
    }
    let run = route(Script::pre_cancelled());
    assert_cancelled(&run);
    assert_eq!(run.requests(), 0);
    assert_eq!(run.paid.pending, 0);
    assert_eq!(run.paid.results, 0);
}

/// How many requests follow the retention grant: the construction of the
/// Decimal, found as the requests a refusal leaves with the result paid.
fn after_retention(route: impl Fn(Script) -> Run<Outcome<DecimalResult>>) -> usize {
    let total = route(Script::default()).requests();
    (0..total)
        .find(|&index| route(Script::refusing(index)).paid.results == 1)
        .map_or(0, |first| total - first)
}

#[test]
#[trace("FR-418-AC-2")]
fn every_request_of_a_rounded_placement_can_be_refused_or_cancelled() {
    let ty = target(-1000, 1000, 2, 2, RoundingMode::NearestEven);
    let value = rational(2, 3);
    let route = |script| place(&ty, &value, script);
    let tail = after_retention(route);
    assert!(tail > 0, "the Decimal is built after the retention");
    every_request_stops_as_scripted(route, tail, true);
}

#[test]
#[trace("FR-418-AC-2")]
fn every_request_of_a_grid_placement_can_be_refused_or_cancelled() {
    let ty = target(-100_000, 100_000, 4, 4, RoundingMode::Exact);
    let value = rational(3, 4);
    let route = |script| place(&ty, &value, script);
    let tail = after_retention(route);
    assert!(tail > 0);
    every_request_stops_as_scripted(route, tail, true);
}

#[test]
#[trace("FR-418-AC-2")]
fn every_request_of_an_integer_placement_can_be_refused_or_cancelled() {
    let ty = target(-100, 100, 0, 0, RoundingMode::NearestAway);
    let value = rational(7, 2);
    // The last order's grant follows its last request and polls, and the route
    // retains nothing.
    every_request_stops_as_scripted(|script| place_integer(&ty, &value, script), 0, false);
}

/// The target copy of a refusal is on the caller's channel: seven requests,
/// each after a cancellation poll, so a cancellation raised during one stops
/// before the next and only the last is unobserved.
#[test]
#[trace("FR-418-AC-2")]
fn the_refusal_target_copy_polls_before_each_request() {
    let copy = target_copy();
    let strict = target(-1000, 1000, 0, 0, RoundingMode::Exact);
    let value = rational(1, 3);
    let route = |script| place(&strict, &value, script);
    let full = route(Script::default());
    assert_eq!(full.seen, copy);
    every_request_stops_as_scripted(route, 1, false);

    let narrow = target(-30, 30, 1, 1, RoundingMode::Exact);
    let value = rational(7, 2);
    let route = |script| place(&narrow, &value, script);
    every_request_stops_as_scripted(route, 1, false);
    let integer = target(-1, 1, 0, 0, RoundingMode::Exact);
    let value = rational(7, 1);
    let route = |script| place_integer(&integer, &value, script);
    let full = route(Script::default());
    assert!(matches!(
        full.result,
        Ok(Outcome::Refused(Refusal::DecimalOutOfDomain { .. }))
    ));
    assert_eq!(full.seen[full.seen.len() - copy.len()..], copy[..]);
    every_request_stops_as_scripted(route, 1, false);
}

/// A pre-cancelled cursor consumes nothing on any entry, whatever the value.
#[test]
#[trace("FR-418-AC-2")]
fn a_cancelled_cursor_consumes_nothing_on_both_entries() {
    let ty = target(-1000, 1000, 2, 2, RoundingMode::NearestEven);
    for value in [
        rational(12, 1),
        rational(1, 2),
        rational(1, 3),
        rational(0, 1),
    ] {
        let run = place(&ty, &value, Script::pre_cancelled());
        assert_cancelled(&run);
        assert_eq!(run.requests(), 0);
        assert_eq!(run.paid.pending, 0);
        let zero = target(-1000, 1000, 0, 0, RoundingMode::Exact);
        let run = place_integer(&zero, &value, Script::pre_cancelled());
        assert_cancelled(&run);
        assert_eq!(run.requests(), 0);
        assert_eq!(run.paid.pending, 0);
    }
}

// ---------------------------------------------------------------------------
// The unretained Decimal entry
// ---------------------------------------------------------------------------

/// The unretained entry is the retaining one without its retention grant: the
/// same value, loss and refusal for every value, mode and target, no result
/// unit on any outcome, the same work, the same expansion, and the chain ends
/// one ordinal before where the retaining one does (the ordinal of its
/// retention grant) on a completed value and at the same ordinal on a refusal.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-7")]
fn the_unretained_entry_equals_the_retaining_one_without_its_grant() {
    let types: [(i64, i64, u64, u64); 5] = [
        (-100_000, 100_000, 0, 2),
        (0, 10, 0, 1),
        (-10, 10, 1, 1),
        (-1000, 1000, 0, 0),
        (-5, 5, 2, 3),
    ];
    for (lower, upper, min_scale, max_scale) in types {
        for mode in MODES {
            let ty = target(lower, upper, min_scale, max_scale, mode);
            for denominator in DENOMINATORS {
                for numerator in -12..=12_i128 {
                    let what = format!(
                        "{numerator}/{denominator} into {lower}..={upper} scales \
                         {min_scale}..={max_scale} {mode:?}"
                    );
                    let value = ratio(numerator, denominator);
                    let retaining = place(&ty, &value, Script::default());
                    let plain = place_unretained(&ty, &value, Script::default());
                    assert_eq!(plain.paid.results, 0, "{what}");
                    assert_eq!(plain.paid.work, retaining.paid.work, "{what}");
                    assert_eq!(plain.paid.expansion, retaining.paid.expansion, "{what}");
                    let (plain_result, retained_result) = (
                        plain.result.as_ref().unwrap(),
                        retaining.result.as_ref().unwrap(),
                    );
                    assert_eq!(plain_result, retained_result, "{what}");
                    let dropped = u64::from(matches!(plain_result, Outcome::Completed(_)));
                    assert_eq!(
                        plain.paid.pending + dropped,
                        retaining.paid.pending,
                        "{what}"
                    );
                    if dropped == 1 {
                        assert_eq!(plain.asked.last(), Some(&plain.paid.pending), "{what}");
                    }
                }
            }
        }
    }
}

/// Hand-pinned ordinals of the unretained chain, each the retaining count less
/// the retention grant. 3/4 at scale two: the grants 0 to 26 of the retaining
/// route (ladder 0 to 19, census 20, 21, size grant 22, `5^2` 23, `3 × 25`
/// 24, orders 25, 26), so the owner continues at 27 with no result unit even
/// when none is allowed. 1/3 toward zero: 0 to 24, the owner at 25. 12 at one
/// place: census 0, 1, grant 2, `10^1` 3, `12 × 10` 4, orders 5, 6: 7. 5/2
/// nearest-even at scale zero ends at 16. A refusal ends where it did.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-7")]
fn the_unretained_chain_ends_at_the_last_grant_of_the_membership() {
    let none = || Script::limits(with(|l| l.result_units = 0));
    let cases: [(DecimalType, Rational, u64, u64, i64); 4] = [
        (
            target(-1000, 1000, 2, 2, RoundingMode::Exact),
            rational(3, 4),
            27,
            2,
            75,
        ),
        (
            target(-1000, 1000, 2, 2, RoundingMode::TowardZero),
            rational(1, 3),
            25,
            2,
            33,
        ),
        (
            target(-1000, 1000, 1, 1, RoundingMode::Exact),
            rational(12, 1),
            7,
            1,
            120,
        ),
        (
            target(-10, 10, 0, 0, RoundingMode::NearestEven),
            rational(5, 2),
            16,
            0,
            2,
        ),
    ];
    for (ty, value, pending, expansion, coefficient) in cases {
        let run = place_unretained(&ty, &value, none());
        assert_eq!(
            run.paid,
            Paid {
                work: 0,
                results: 0,
                expansion,
                pending
            },
            "{value:?}"
        );
        assert_eq!(run.asked.last(), Some(&pending), "{value:?}");
        let result = completed(run.result.unwrap());
        assert_eq!(
            pair(&result),
            (int(coefficient), ty.max_scale()),
            "{value:?}"
        );
    }
    // A refusal: 1/3 under strict exact ends after the ladder (0 to 12), and a
    // value outside the bounds after its two orders.
    let strict = target(-1000, 1000, 2, 2, RoundingMode::Exact);
    let run = place_unretained(&strict, &rational(1, 3), none());
    assert_eq!(run.paid.pending, 13);
    assert!(matches!(
        run.result,
        Ok(Outcome::Refused(Refusal::InexactDecimal { .. }))
    ));
    let narrow = target(-30, 30, 1, 1, RoundingMode::Exact);
    let run = place_unretained(&narrow, &rational(7, 2), none());
    assert_eq!(run.paid.pending, 20);
    assert!(matches!(
        run.result,
        Ok(Outcome::Refused(Refusal::DecimalOutOfDomain { .. }))
    ));
}

/// The first gate is the only size gate and is the retaining route's: 1/3
/// toward zero at two places is denied one short at ordinal 15 on each of its
/// amounts, and 12 at one place on its value occurrence at 2, and a bulk scale
/// growth pays the same blocks less the retention: `10^1000` into
/// `Decimal[-10^1003, 10^1003; 2, 2]` is 29 W and the owner continues at 35,
/// one short of the work stops on the last multiply block at 32.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn the_unretained_route_has_the_same_first_gate_and_blocks() {
    let ty = target(-1000, 1000, 2, 2, RoundingMode::TowardZero);
    let value = rational(1, 3);
    let cases: [(LimitKind, u64, LimitSetter); 3] = [
        (LimitKind::ScaleExpansion, 2, |l, v| l.scale_expansion = v),
        (LimitKind::IntegerBits, 8, |l, v| l.integer_bits = v),
        (LimitKind::DecimalDigits, 3, |l, v| l.decimal_digits = v),
    ];
    for (kind, needed, set) in cases {
        let run = place_unretained(&ty, &value, Script::limits(with(|l| set(l, needed - 1))));
        assert_eq!(
            gate(&run),
            (Counter::Size(kind), needed - 1, needed, 15),
            "{kind:?}"
        );
        assert_eq!(run.paid.pending, 15);
        let run = place_unretained(&ty, &value, Script::limits(with(|l| set(l, needed))));
        assert!(run.paid.pending > 15, "{kind:?}: {:?}", run.result);
    }
    let one_place = target(-1000, 1000, 1, 1, RoundingMode::Exact);
    let run = place_unretained(
        &one_place,
        &rational(12, 1),
        Script::limits(with(|l| l.value_occurrences = 0)),
    );
    assert_eq!(
        gate(&run),
        (Counter::Size(LimitKind::ValueOccurrences), 0, 1, 2)
    );

    let wide = DecimalType::new(
        Integer::zero().sub(&ten_to(1003)),
        ten_to(1003),
        2,
        2,
        RoundingMode::Exact,
    )
    .unwrap();
    let value = Rational::new(ten_to(1000), Integer::one()).unwrap();
    let run = place_unretained(&wide, &value, Script::limits(with(|l| l.work_units = 29)));
    assert_eq!(
        run.paid,
        Paid {
            work: 29,
            results: 0,
            expansion: 2,
            pending: 35
        }
    );
    assert_eq!(
        completed(run.result.unwrap())
            .value()
            .representation()
            .coefficient(),
        &ten_to(1002)
    );
    let run = place_unretained(&wide, &value, Script::limits(with(|l| l.work_units = 28)));
    assert_eq!(denial(&run), (Counter::Work, 28, 28, 1, 32));
}

/// The requests after the last grant: the build of the Decimal, found as the
/// requests a refusal leaves with every grant already paid.
fn after_last_grant(route: impl Fn(Script) -> Run<Outcome<DecimalResult>>) -> usize {
    let full = route(Script::default());
    let total = full.requests();
    (0..total)
        .find(|&index| route(Script::refusing(index)).paid.pending == full.paid.pending)
        .map_or(0, |first| total - first)
}

/// Every request of the unretained route, the allocation of the built Decimal
/// included, can be refused (the caller's error, unchanged, grants kept) or
/// cancelled, and none is a result unit.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn every_request_of_an_unretained_placement_can_be_refused_or_cancelled() {
    for (ty, value) in [
        (
            target(-1000, 1000, 2, 2, RoundingMode::NearestEven),
            rational(2, 3),
        ),
        (
            target(-100_000, 100_000, 4, 4, RoundingMode::Exact),
            rational(3, 4),
        ),
        (target(-30, 30, 1, 1, RoundingMode::Exact), rational(7, 2)),
    ] {
        let route = |script| place_unretained(&ty, &value, script);
        let refused = matches!(route(Script::default()).result, Ok(Outcome::Refused(_)));
        let tail = if refused {
            1
        } else {
            let tail = after_last_grant(route);
            assert!(tail > 0, "the Decimal is built after the last grant");
            tail
        };
        every_request_stops_as_scripted(route, tail, false);
    }
}
