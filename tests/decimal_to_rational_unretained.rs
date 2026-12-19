// SPDX-License-Identifier: AGPL-3.0-or-later
//! `decimal_to_rational_unretained_v2_with_funding` against its retaining twin
//! (FR-418-AC-2, FR-418-AC-4).

use std::cell::RefCell;

use filament_exact::accounting_v2::{
    Cursor, EventDescriptor, EventKind, EventLocus, SelectedAccount,
};
use filament_exact::{
    decimal_to_rational_unretained_v2_with_funding, decimal_to_rational_v2_with_funding, Cancel,
    CancelCause, Decimal, DecimalV2Error, Integer, LimitKind, Outcome, Rational, ScalarLimits,
    V2Funded, ValueFundingRequest,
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

fn decimal(coefficient: i64, scale: u32) -> Decimal {
    Decimal::new(Integer::from(coefficient), scale)
}

/// A coefficient of 70 digits at scale 40.
fn large() -> Decimal {
    let coefficient = Integer::from_big(BigInt::from(10).pow(69u32) + BigInt::from(7));
    Decimal::new(coefficient, 40)
}

#[derive(Clone, Default)]
struct Script {
    limits: Option<ScalarLimits>,
    pre_cancelled: bool,
    cancel_at: Option<usize>,
    refuse_at: Option<usize>,
}

type Failure = V2Funded<&'static str, DecimalV2Error>;

struct Run {
    result: Result<Outcome<Rational>, Failure>,
    work: u64,
    results: u64,
    pending: u64,
    event: EventDescriptor,
    requests: usize,
}

fn go(value: &Decimal, retain: bool, script: &Script) -> Run {
    go_with(value, retain, script, owner)
}

fn go_with(
    value: &Decimal,
    retain: bool,
    script: &Script,
    pending_for: fn(u64) -> EventDescriptor,
) -> Run {
    let cancel = Cancel::new();
    if script.pre_cancelled {
        cancel.cancel(CancelCause::Deadline);
    }
    let mut account = SelectedAccount::new(script.limits.unwrap_or_else(unlimited), start())
        .expect("a size event opens an account")
        .with_cancel(cancel.clone());
    let seen = RefCell::new(0usize);
    let mut before = |_: ValueFundingRequest| {
        let index = {
            let mut seen = seen.borrow_mut();
            *seen += 1;
            *seen - 1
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
    let result = if retain {
        decimal_to_rational_v2_with_funding(value, &mut cursor, pending_for, &mut before)
    } else {
        decimal_to_rational_unretained_v2_with_funding(value, &mut cursor, pending_for, &mut before)
    };
    let consumed = |kind| cursor.snapshot().consumed(kind).expect("counter");
    Run {
        result,
        work: consumed(LimitKind::WorkUnits),
        results: consumed(LimitKind::ResultUnits),
        pending: cursor.pending().stream_ordinal,
        event: cursor.pending().clone(),
        requests: seen.take(),
    }
}

fn limited(f: impl FnOnce(&mut ScalarLimits)) -> Script {
    let mut limits = unlimited();
    f(&mut limits);
    Script {
        limits: Some(limits),
        ..Script::default()
    }
}

/// The three values and their hand-derived chains. The census of a one-limb
/// coefficient is ordinals 0 and 1 and the size gate is ordinal 2; a power of
/// ten is one grant, absent at scale 0; the normalization's work blocks follow,
/// one ordinal per unit of work; the retaining route ends with the retention.
///
/// (value, first normalization ordinal, work blocks)
fn cases() -> Vec<(&'static str, Decimal, u64, u64)> {
    vec![
        ("scale 0", decimal(12, 0), 3, 33),
        ("scale 2", decimal(125, 2), 4, 130),
        ("large", large(), 4, 3_081_671),
    ]
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn the_unretained_run_ends_one_ordinal_before_the_retaining_run() {
    for (name, value, first, blocks) in cases() {
        let kept = go(&value, true, &Script::default());
        let bare = go(&value, false, &Script::default());
        assert_eq!(bare.pending, first + blocks, "{name}");
        assert_eq!(kept.pending, first + blocks + 1, "{name}");
        assert_eq!(bare.event, owner(first + blocks), "{name}");
        assert_eq!(kept.event, owner(first + blocks + 1), "{name}");
        assert_eq!((bare.work, kept.work), (blocks, blocks), "{name}");
        assert_eq!((bare.results, kept.results), (0, 1), "{name}");
        assert_eq!(bare.requests, kept.requests, "{name}");
        let (Ok(Outcome::Completed(a)), Ok(Outcome::Completed(b))) = (bare.result, kept.result)
        else {
            panic!("{name}: both complete");
        };
        assert_eq!(a, b, "{name}");
    }
    let Ok(Outcome::Completed(value)) = go(&decimal(125, 2), false, &Script::default()).result
    else {
        panic!("completes");
    };
    assert_eq!(
        value,
        Rational::new(Integer::from(5i64), Integer::from(4i64)).unwrap()
    );
}

/// Without a result unit the unretained run completes and the retaining run is
/// denied on its retention, the last ordinal.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn no_result_unit_is_consumed_by_the_unretained_run() {
    let none = limited(|l| l.result_units = 0);
    for (name, value, first, blocks) in cases() {
        let bare = go(&value, false, &none);
        assert!(matches!(bare.result, Ok(Outcome::Completed(_))), "{name}");
        assert_eq!((bare.results, bare.pending), (0, first + blocks), "{name}");
        let kept = go(&value, true, &none);
        assert!(kept.result.is_err(), "{name}");
        assert_eq!((kept.results, kept.pending), (0, first + blocks), "{name}");
    }
}

/// A denial at each grant keeps the earlier grants: the three size counters
/// deny the census and size gate at ordinals 0, 1 and 2, and a work cap of `c`
/// denies the normalization block at `first + c` having paid `c` work. The
/// retaining run stops identically.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn a_denial_at_each_grant_keeps_the_earlier_grants() {
    for (name, value, first, blocks) in cases() {
        for (ordinal, script) in [
            (0, limited(|l| l.integer_bits = 0)),
            (1, limited(|l| l.decimal_digits = 0)),
            (2, limited(|l| l.value_occurrences = 0)),
        ] {
            let bare = go(&value, false, &script);
            assert!(bare.result.is_err(), "{name} {ordinal}");
            assert_eq!((bare.pending, bare.work), (ordinal, 0), "{name} {ordinal}");
            let kept = go(&value, true, &script);
            assert_eq!((kept.pending, kept.requests), (bare.pending, bare.requests));
        }
        let caps: Vec<u64> = if blocks < 1000 {
            (0..blocks).collect()
        } else {
            vec![0, blocks / 2, blocks - 1]
        };
        for cap in caps {
            let script = limited(|l| l.work_units = cap);
            let bare = go(&value, false, &script);
            assert!(bare.result.is_err(), "{name} {cap}");
            assert_eq!(
                (bare.pending, bare.work),
                (first + cap, cap),
                "{name} {cap}"
            );
            let kept = go(&value, true, &script);
            assert!(kept.result.is_err(), "{name} {cap}");
            assert_eq!(
                (kept.pending, kept.work, kept.requests),
                (bare.pending, bare.work, bare.requests),
                "{name} {cap}"
            );
        }
    }
    // The scale-2 power of ten is the one grant between the size gate and the
    // blocks; a zero scale-expansion cap denies the size gate.
    let (_, value, ..) = cases().remove(1);
    let denied = go(&value, false, &limited(|l| l.scale_expansion = 0));
    assert!(denied.result.is_err());
    assert_eq!(denied.pending, 2);
}

/// A refusal at each native request returns the caller's error unchanged,
/// shows no later request, and stops at the retaining run's ordinal and work.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn a_refusal_at_every_request_returns_the_callers_error_and_keeps_grants() {
    for (name, value, ..) in cases().into_iter().take(2) {
        let total = go(&value, false, &Script::default()).requests;
        for refuse_at in 0..total {
            let script = Script {
                refuse_at: Some(refuse_at),
                ..Script::default()
            };
            let bare = go(&value, false, &script);
            assert!(
                matches!(bare.result, Err(V2Funded::Funding("refused"))),
                "{name} {refuse_at}"
            );
            assert_eq!(bare.requests, refuse_at + 1, "{name} {refuse_at}");
            assert_eq!(bare.results, 0, "{name} {refuse_at}");
            let kept = go(&value, true, &script);
            assert!(
                matches!(kept.result, Err(V2Funded::Funding("refused"))),
                "{name} {refuse_at}"
            );
            assert_eq!(
                (kept.pending, kept.work, kept.requests),
                (bare.pending, bare.work, bare.requests),
                "{name} {refuse_at}"
            );
        }
    }
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn cancellation_is_polled_and_matches_the_retaining_run() {
    for (name, value, ..) in cases().into_iter().take(2) {
        let pre = Script {
            pre_cancelled: true,
            ..Script::default()
        };
        let run = go(&value, false, &pre);
        assert!(format!("{:?}", run.result).contains("Cancel"), "{name}");
        assert_eq!(
            (run.requests, run.pending, run.work, run.results),
            (0, 0, 0, 0)
        );

        let total = go(&value, false, &Script::default()).requests;
        let mut stopped = 0;
        let mut previous = 0;
        for fire_at in 0..total {
            let script = Script {
                cancel_at: Some(fire_at),
                ..Script::default()
            };
            let bare = go(&value, false, &script);
            let kept = go(&value, true, &script);
            assert_eq!(bare.results, 0, "{name} {fire_at}");
            assert_eq!(
                (bare.requests, bare.work),
                (kept.requests, kept.work),
                "{name} {fire_at}"
            );
            if bare.result.is_err() {
                assert!(
                    format!("{:?}", bare.result).contains("Cancel"),
                    "{name} {fire_at}"
                );
                assert!(kept.result.is_err(), "{name} {fire_at}");
                assert_eq!(bare.pending, kept.pending, "{name} {fire_at}");
                assert!(bare.requests > fire_at, "{name} {fire_at}");
                assert!(
                    bare.requests < total,
                    "{name} {fire_at}: stops before the end"
                );
                assert!(bare.requests >= previous, "{name} {fire_at}");
                previous = bare.requests;
                stopped += 1;
            }
        }
        assert!(stopped > 0, "{name}: cancellation is observed");
    }
}

fn other_owner(ordinal: u64) -> EventDescriptor {
    EventDescriptor {
        kind: EventKind::ResultRetention,
        stream_ordinal: ordinal,
        ..start()
    }
}

/// The owner's next event is opaque: its kind is not read.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn the_owners_next_event_is_opaque() {
    for (name, value, ..) in cases().into_iter().take(2) {
        let a = go_with(&value, false, &Script::default(), owner);
        let b = go_with(&value, false, &Script::default(), other_owner);
        let end = a.pending;
        assert_eq!(a.event, owner(end), "{name}");
        assert_eq!(b.event, other_owner(end), "{name}");
        let kept = go_with(&value, true, &Script::default(), other_owner);
        assert_eq!(kept.event, other_owner(end + 1), "{name}");
        assert_eq!(
            (a.pending, a.work, a.results, a.requests),
            (b.pending, b.work, b.results, b.requests),
            "{name}"
        );
        assert_eq!(
            format!("{:?}", a.result),
            format!("{:?}", b.result),
            "{name}"
        );
    }
}
