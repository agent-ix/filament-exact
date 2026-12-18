// SPDX-License-Identifier: AGPL-3.0-or-later
//! Decimal type membership on the caller's cursor, and the consuming
//! accessors of a Decimal result.
//!
//! The membership answers are checked against an `i128` reference that shares
//! nothing with the kernel: scale in `[smin, smax]` and the bounds at
//! `s* = max(s, smin)` on the normalized coefficient. Every grant count below
//! is derived by hand from the schedule rules:
//!
//! - the census of a one-limb integer: two size grants, no work;
//! - a power of ten, an arithmetic step and an integer order: one size grant
//!   each, no work in the ordinary schedule;
//! - the first grant of the membership, after the census: the sizes of the
//!   lift, `ScaleExpansion = s* - s`, `IntegerBits = bits(c) + bits(10^(s* - s))`,
//!   `DecimalDigits = digits(c) + s* - s` and one value occurrence.
//!
//! A value on or below `smax` therefore makes `2 + 1` grants, then `10^k` and
//! the product when the lift is by a shift of a nonzero coefficient (`+2`),
//! then the order against the lower bound and, when it is not below it, the
//! upper bound (`+1` each). A scale above `smax` makes none.

use std::cell::RefCell;
use std::time::{Duration, Instant};

use filament_exact::accounting_v2::{
    AdmissionResult, Counter, Cursor, DenialRecord, EventDescriptor, EventKind, EventLocus,
    PreflightStop, SelectedAccount,
};
use filament_exact::{
    decimal_type_contains_v2_with_funding, round_decimal_v2_with_funding, Cancel, CancelCause,
    Decimal, DecimalResult, DecimalType, DecimalV2Error, Integer, IntegerPowV2Error,
    IntegerSeamV2Error, IntegerV2Error, LimitKind, OrderNumbersV2Error, Outcome, RoundingMode,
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

fn decimal(coefficient: i64, scale: u32) -> Decimal {
    Decimal::new(int(coefficient), scale)
}

fn domain(lower: i64, upper: i64, min_scale: u32, max_scale: u32) -> DecimalType {
    DecimalType::new(
        int(lower),
        int(upper),
        u64::from(min_scale),
        u64::from(max_scale),
        RoundingMode::Exact,
    )
    .unwrap()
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

fn member(ty: &DecimalType, value: &Decimal, script: Script) -> Run<bool> {
    run(script, |cursor, before| {
        decimal_type_contains_v2_with_funding(ty, value, cursor, owner, &mut |r| before(r))
    })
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

fn assert_cancelled<T: core::fmt::Debug>(run: &Run<T>) {
    let Err(V2Funded::Accounting(error)) = &run.result else {
        panic!("expected an accounting stop, got {:?}", run.result);
    };
    assert!(
        matches!(halt(error), Halt::Cancelled),
        "expected a cancellation, got {error:?}"
    );
}

// ---------------------------------------------------------------------------
// The independent reference
// ---------------------------------------------------------------------------

/// A membership question over `i128`.
#[derive(Clone, Copy, Debug)]
struct Domain {
    lower: i64,
    upper: i64,
    min_scale: u32,
    max_scale: u32,
}

impl Domain {
    fn ty(self) -> DecimalType {
        domain(self.lower, self.upper, self.min_scale, self.max_scale)
    }
}

/// The reference answer for `coefficient × 10^-scale` and how the kernel is
/// expected to reach it: the shift of the lift and the comparison it stops at.
#[derive(Debug, Eq, PartialEq)]
struct Expected {
    member: bool,
    /// The membership scale is above `smax`.
    out_of_scale: bool,
    /// `s* - s` on the normalized pair.
    shift: u32,
    /// The coefficient is zero after normalization.
    zero: bool,
    /// The lift is below the lower bound, so no upper comparison is made.
    below_lower: bool,
}

fn reference(domain: Domain, coefficient: i64, scale: u32) -> Expected {
    let (mut c, mut s) = (i128::from(coefficient), scale);
    if c == 0 {
        s = 0;
    } else {
        while s > 0 && c % 10 == 0 {
            c /= 10;
            s -= 1;
        }
    }
    let target = s.max(domain.min_scale);
    if target > domain.max_scale {
        return Expected {
            member: false,
            out_of_scale: true,
            shift: 0,
            zero: c == 0,
            below_lower: false,
        };
    }
    let shift = target - s;
    let lifted = c * 10_i128.pow(shift);
    let below_lower = lifted < i128::from(domain.lower);
    Expected {
        member: !below_lower && lifted <= i128::from(domain.upper),
        out_of_scale: false,
        shift,
        zero: c == 0,
        below_lower,
    }
}

/// The grants of a membership run: the census and the size gate, the power
/// of ten and the product of a real lift, and the orders reached.
fn grants(expected: &Expected) -> u64 {
    if expected.out_of_scale {
        return 0;
    }
    let lift = if expected.shift > 0 && !expected.zero {
        2
    } else {
        0
    };
    let orders = if expected.below_lower { 1 } else { 2 };
    3 + lift + orders
}

const DOMAINS: [Domain; 8] = [
    Domain {
        lower: -1000,
        upper: 1000,
        min_scale: 0,
        max_scale: 2,
    },
    Domain {
        lower: 0,
        upper: 500,
        min_scale: 2,
        max_scale: 4,
    },
    Domain {
        lower: -900,
        upper: -100,
        min_scale: 2,
        max_scale: 3,
    },
    Domain {
        lower: 5,
        upper: 5,
        min_scale: 0,
        max_scale: 0,
    },
    Domain {
        lower: 0,
        upper: 10,
        min_scale: 3,
        max_scale: 3,
    },
    Domain {
        lower: -1_000_000,
        upper: 1_000_000,
        min_scale: 4,
        max_scale: 6,
    },
    Domain {
        lower: 0,
        upper: 0,
        min_scale: 0,
        max_scale: 1,
    },
    Domain {
        lower: 100,
        upper: 99_999,
        min_scale: 1,
        max_scale: 5,
    },
];

const COEFFICIENTS: [i64; 28] = [
    0, 1, -1, 5, -5, 9, 10, -10, 12, 99, -99, 100, -100, 250, 499, 500, 501, -500, 900, -900, 1000,
    -1000, 1001, 1200, -1200, 99_999, 100_000, 999_999,
];

const SCALES: [u32; 9] = [0, 1, 2, 3, 4, 5, 6, 7, 12];

/// Membership agrees with the reference over every domain and value, answers
/// the same through the reference's own stopping comparison, and pays the
/// hand-derived grants, the lift's scale expansion and no result unit.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-7")]
fn membership_agrees_with_an_independent_reference() {
    let mut members = 0;
    let mut others = 0;
    for domain in DOMAINS {
        let ty = domain.ty();
        for coefficient in COEFFICIENTS {
            for scale in SCALES {
                let expected = reference(domain, coefficient, scale);
                let value = decimal(coefficient, scale);
                let none = Script::limits(with(|l| l.result_units = 0));
                let run = member(&ty, &value, none);
                let context = format!("{domain:?} {coefficient}e-{scale}");
                assert_eq!(run.result, Ok(expected.member), "{context}");
                assert_eq!(run.paid.pending, grants(&expected), "{context}");
                assert_eq!(run.paid.results, 0, "{context}");
                assert_eq!(run.paid.work, 0, "{context}");
                let expansion = if expected.out_of_scale {
                    0
                } else {
                    u64::from(expected.shift)
                };
                assert_eq!(run.paid.expansion, expansion, "{context}");
                if expected.member {
                    members += 1;
                } else {
                    others += 1;
                }
                // The unfunded membership of the same type agrees.
                assert_eq!(ty.contains(&value), expected.member, "{context}");
            }
        }
    }
    assert!(members > 100 && others > 100, "{members} {others}");
}

/// Edges of one domain, answered and costed by hand.
///
/// `-1000..=1000` at scales `0..=2`:
///
/// | value | normalized | `s*` | lift | answer | grants |
/// |---|---|---|---|---|---|
/// | `1000` at 0 | `1000e0` | 0 | `1000` | in, exactly the upper bound | 3 + 2 |
/// | `1001` at 0 | `1001e0` | 0 | `1001` | out above | 3 + 2 |
/// | `-1000` at 0 | `-1000e0` | 0 | `-1000` | in, exactly the lower bound | 3 + 2 |
/// | `-1001` at 0 | `-1001e0` | 0 | `-1001` | out below, upper not reached | 3 + 1 |
/// | `10` at 1 | `1e0` | 0 | `1` | in; trailing zero removed | 3 + 2 |
/// | `10` at 2 | `1e-1` | 1 | `1` | in; no lift, `smin` is 0 | 3 + 2 |
/// | `0` at 2 | `0e0` | 0 | `0` | in; zero forms no power | 3 + 2 |
/// | `1` at 3 | `1e-3` | 3 | `1` | out: scale above `smax` | 0 |
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-7")]
fn membership_at_the_bounds_and_edges_of_scale() {
    let ty = domain(-1000, 1000, 0, 2);
    for (c, s, answer, pending) in [
        (1000, 0, true, 5),
        (1001, 0, false, 5),
        (-1000, 0, true, 5),
        (-1001, 0, false, 4),
        (10, 1, true, 5),
        (10, 2, true, 5),
        (0, 2, true, 5),
        (1, 3, false, 0),
    ] {
        let run = member(&ty, &decimal(c, s), Script::default());
        assert_eq!(run.result, Ok(answer), "{c}e-{s}");
        assert_eq!(run.paid.pending, pending, "{c}e-{s}");
    }

    // Normalization first: `1000` at scale two is `10` at scale zero, and
    // with `smin = 2` it lifts back to `1000` at scale two, which is the bound.
    let lifted = domain(-1000, 1000, 2, 4);
    let run = member(&lifted, &decimal(1000, 2), Script::default());
    assert_eq!(run.result, Ok(true));
    assert_eq!(run.paid.expansion, 2);
    assert_eq!(run.paid.pending, 7);
    let run = member(&lifted, &decimal(1001, 2), Script::default());
    assert_eq!(run.result, Ok(false));
    let run = member(&lifted, &decimal(10_000, 2), Script::default());
    assert_eq!(run.result, Ok(false));
}

/// A huge scale answers from the scale rule alone, with no grant and no
/// allocation, and a huge lift is denied by its first grant.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn a_huge_scale_is_answered_or_denied_before_anything_is_allocated() {
    let started = Instant::now();
    let huge = u32::MAX;

    // The value's scale is above smax: false, with nothing granted.
    let narrow = domain(-10, 10, 0, 2);
    let run = member(&narrow, &decimal(1, huge), Script::default());
    assert_eq!(run.result, Ok(false));
    assert_eq!(run.paid.pending, 0);
    assert_eq!(run.requests, 0);

    // The value's scale is the maximum and also smax: it needs no lift.
    let widest = domain(-10, 10, 0, huge);
    let run = member(&widest, &decimal(1, huge), Script::default());
    assert_eq!(run.result, Ok(true));
    assert_eq!(run.paid.expansion, 0);
    assert!(run.largest_reserve < 256);

    // A lift by the maximum shift is denied at its size grant (ordinal 2).
    let lift = domain(-10, 10, huge, huge);
    let expansion = with(|l| l.scale_expansion = 1000);
    let run = member(&lift, &decimal(1, 0), Script::limits(expansion));
    assert_eq!(
        denial(&run),
        (
            Counter::Size(LimitKind::ScaleExpansion),
            1000,
            0,
            u64::from(huge),
            2
        )
    );
    assert!(run.largest_reserve < 256);

    // With only the digits limited, `1 + 2^32 - 1` digits deny it as well.
    let digits = with(|l| l.decimal_digits = 64);
    let run = member(&lift, &decimal(1, 0), Script::limits(digits));
    assert_eq!(
        denial(&run),
        (
            Counter::Size(LimitKind::DecimalDigits),
            64,
            1,
            1 + u64::from(huge),
            2
        )
    );
    assert!(run.largest_reserve < 256);
    assert!(started.elapsed() < Duration::from_secs(5));
}

/// Each size of the lift is admitted on the first grant, at ordinal 2 after
/// the census, one unit short denying it and the exact limit completing.
///
/// `12e-2` lifts by two places to `1200` in `0..=1500` at scale `4`:
/// `ScaleExpansion = 2`; `IntegerBits = bits(12) + bits(100) = 4 + 7 = 11`,
/// which is also the width of the product and of the bound `1500`, so no
/// later step asks for more; `DecimalDigits = digits(12) + 2 = 4`. The census
/// has already consumed 4 bits and 2 digits. The value-occurrence size of the
/// gate (1) never binds, since the census and the power of ten pay 2.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-9")]
fn the_lift_sizes_are_admitted_exactly_on_the_first_grant() {
    let ty = domain(0, 1500, 4, 4);
    let value = decimal(12, 2);

    // kind, the amount of the gate, what the census consumed before it
    let cases = [
        (LimitKind::ScaleExpansion, 2, 0),
        (LimitKind::IntegerBits, 11, 4),
        (LimitKind::DecimalDigits, 4, 2),
    ];
    for (kind, amount, consumed) in cases {
        let exact = Script::limits(with(|l| set(l, kind, amount)));
        let run = member(&ty, &value, exact);
        assert_eq!(run.result, Ok(true), "{kind:?}");
        // Census (0, 1), gate (2), 10^2 (3), product (4), two orders (5, 6).
        assert_eq!(run.paid.pending, 7, "{kind:?}");

        let short = Script::limits(with(|l| set(l, kind, amount - 1)));
        let run = member(&ty, &value, short);
        assert_eq!(
            denial(&run),
            (Counter::Size(kind), amount - 1, consumed, amount, 2),
            "{kind:?}"
        );
        // Only the census was granted and no power of ten was formed: its one
        // reservation is the 4-byte chunk of the census.
        assert_eq!(run.paid.pending, 2, "{kind:?}");
        assert_eq!(run.paid.expansion, 0, "{kind:?}");
        assert_eq!(run.largest_reserve, 4, "{kind:?}");
    }
}

fn set(limits: &mut ScalarLimits, kind: LimitKind, amount: u64) {
    match kind {
        LimitKind::ScaleExpansion => limits.scale_expansion = amount,
        LimitKind::IntegerBits => limits.integer_bits = amount,
        LimitKind::DecimalDigits => limits.decimal_digits = amount,
        other => panic!("not a size of the lift: {other:?}"),
    }
}

/// An ordinary membership pays no work unit; a bulk one pays the blocks of
/// its census, product and orders, and one unit short stops on the last of
/// them.
///
/// The coefficient `10^3000 + 1` has 9966 bits in 312 limbs, the top limb of
/// 14 bits, and is lifted by two places. The domain `0..=10^3010` admits the
/// result, so every step runs:
///
/// - the census: `2 + 2 × 312 + ceil(30103 (312 × 14 + 16 × 312 × 311) / 900000)
///   = 52701` updates, `ceil(52701 / 256) = 206` compute blocks; its 3001
///   digits take `ceil(3001 / 9) = 334` chunks of 4 bytes, `ceil(1336 / 512) =
///   3` capacity blocks: 209;
/// - `10^2`: ordinary, none;
/// - the product of 312 limbs by one, `a = 312 + 2 = 314`: `ceil(4 × 314 /
///   512) = 3`, `ceil(314 / 256) = 2`, `ceil(312 / 256) = 2` and `2`: 9;
/// - each order of the 9973-bit lift against the 10000-bit bound: 313 limbs,
///   314 updates, `ceil(314 / 256) = 2` blocks, twice: 4.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn a_bulk_lift_pays_its_blocks_and_one_unit_short_stops() {
    const WORK: u64 = 209 + 9 + 4;
    let ty = DecimalType::new(Integer::zero(), ten_to(3010), 2, 2, RoundingMode::Exact).unwrap();
    let value = Decimal::new(ten_to(3000).add(&Integer::one()), 0);

    let full = member(&ty, &value, Script::default());
    assert_eq!(full.result, Ok(true));
    assert_eq!(full.paid.work, WORK);
    assert_eq!(full.paid.results, 0);

    let exact = Script::limits(with(|l| l.work_units = WORK));
    let run = member(&ty, &value, exact);
    assert_eq!(run.result, Ok(true));
    assert_eq!(run.paid.work, WORK);

    let short = Script::limits(with(|l| l.work_units = WORK - 1));
    let run = member(&ty, &value, short);
    // The last block of the upper bound's order is the one denied.
    let (counter, limit, consumed, next, _) = denial(&run);
    assert_eq!(counter, Counter::Work);
    assert_eq!((limit, consumed, next), (WORK - 1, WORK - 1, 1));
    assert_eq!(run.paid.work, WORK - 1);
}

// ---------------------------------------------------------------------------
// Cancellation and funding refusal
// ---------------------------------------------------------------------------

/// A cancelled cursor stops before any request is shown or grant is made.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn a_cancelled_membership_consumes_nothing() {
    let ty = domain(-1000, 1000, 0, 2);
    for value in [decimal(5, 0), decimal(5, 1), decimal(1, 9)] {
        let script = Script {
            pre_cancelled: true,
            ..Script::default()
        };
        let run = member(&ty, &value, script);
        assert_cancelled(&run);
        assert_eq!(run.requests, 0);
        assert_eq!(
            run.paid,
            Paid {
                work: 0,
                results: 0,
                expansion: 0,
                pending: 0
            }
        );
    }
}

/// Cancelling while any native request is shown stops the run with the
/// cancellation, never a wrong answer.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn cancellation_at_any_native_request_stops_the_membership() {
    let ty = domain(-100_000, 100_000, 2, 4);
    let value = decimal(12, 0);
    let total = member(&ty, &value, Script::default()).requests;
    assert!(total > 4);
    for index in 0..total {
        let script = Script {
            cancel_at: Some(index),
            ..Script::default()
        };
        let run = member(&ty, &value, script);
        // The last request may be shown after the last poll.
        match run.result {
            Err(_) => assert_cancelled(&run),
            Ok(answer) => assert!(answer && index + 1 == total, "{index}"),
        }
    }
}

/// A refusal by the caller's callback at any request is returned as the
/// caller's own error; the grants already made stay paid, in order.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-11")]
fn a_funding_refusal_returns_the_callers_error_with_its_grants_kept() {
    let ty = domain(-100_000, 100_000, 2, 4);
    let value = decimal(12, 0);
    let full = member(&ty, &value, Script::default());
    assert_eq!(full.result, Ok(true));
    assert_eq!(full.paid.pending, 7);

    let mut previous = 0;
    for index in 0..full.requests {
        let script = Script {
            refuse_at: Some(index),
            ..Script::default()
        };
        let run = member(&ty, &value, script);
        assert_eq!(run.result, Err(V2Funded::Funding("refused")), "{index}");
        assert!(run.paid.pending >= previous, "{index}");
        assert!(run.paid.pending < full.paid.pending, "{index}");
        assert_eq!(run.paid.results, 0);
        previous = run.paid.pending;
    }
    // The first request is shown after the census opens (grant 0); one of the
    // last leaves the lift paid.
    let first = member(
        &ty,
        &value,
        Script {
            refuse_at: Some(0),
            ..Script::default()
        },
    );
    assert_eq!(first.paid.pending, 1);
    assert!(previous >= 5, "{previous}");
}

// ---------------------------------------------------------------------------
// Consuming accessors
// ---------------------------------------------------------------------------

fn rounded(value: &Decimal, ty: &DecimalType) -> DecimalResult {
    let mut account = SelectedAccount::new(unlimited(), start()).unwrap();
    let mut cursor = account.cursor();
    match round_decimal_v2_with_funding(value, ty, &mut cursor, owner, &mut |_| {
        Ok::<(), core::convert::Infallible>(())
    }) {
        Ok(Outcome::Completed(result)) => result,
        other => panic!("expected a completed rounding, got {other:?}"),
    }
}

/// `into_value` and `into_parts` return what `value` and `loss` borrow.
#[test]
#[trace("FR-418-AC-2")]
fn consuming_accessors_return_the_value_and_loss() {
    let ty = DecimalType::new(int(-1000), int(1000), 0, 1, RoundingMode::NearestAway).unwrap();
    // 1.25 rounds to 1.3 at scale one and records the loss.
    let lossy = rounded(&decimal(125, 2), &ty);
    let loss = lossy.loss().cloned();
    assert!(loss.is_some());
    let representation = lossy.value().representation().clone();

    let (value, parts_loss) = rounded(&decimal(125, 2), &ty).into_parts();
    assert_eq!(value.representation(), &representation);
    assert_eq!(parts_loss, loss);

    let value = lossy.into_value();
    assert_eq!(value.representation(), &representation);

    // An exact result has no loss in either form.
    let exact = rounded(&decimal(120, 2), &ty);
    assert!(exact.loss().is_none());
    let (value, loss) = exact.into_parts();
    assert!(loss.is_none());
    assert_eq!(value.representation().coefficient(), &int(12));
}
