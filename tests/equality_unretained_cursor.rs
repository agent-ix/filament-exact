// SPDX-License-Identifier: AGPL-3.0-or-later
//! The cursor-routed equality walk without its result retention (FR-418-AC-2).
//!
//! `planned_equality_unretained_v2_with_funding` is the walk of
//! `planned_equality_v2_with_funding` with no final `ResultRetention`. The root
//! pair is covered by the caller's enclosing event; each child pair the walk
//! reaches commits one `CollectionVisit` of W = 1 at the pending ordinal, and the
//! walk stops at the first mismatch. So a root pair decided without a child
//! visit makes no grant and leaves the cursor pending at its entry ordinal, and
//! a walk that reaches `N` child pairs makes `N` grants and leaves it pending at
//! the entry ordinal plus `N`. The retaining entry adds the one retention grant
//! at that ordinal, so it ends one ordinal later.
//!
//! The child pairs of a composite are its fields in order, and a composite
//! field is itself a child pair whose own fields follow it:
//!
//! - `[1, 2, 3]` against itself reaches three pairs;
//! - `[9, 2, 3]` against `[1, 2, 3]` stops at the first field, one pair;
//! - `[1, 2, 9]` stops at the last, three pairs;
//! - `[[1], 2]` against itself reaches the inner composite (1), its field (2)
//!   and the second field (3), three pairs; with `[[9], 2]` the inner field
//!   mismatches at the second pair and the second field is never reached.

use filament_exact::accounting_v2::{
    AdmissionResult, BulkPhase, EventDescriptor, EventKind, EventLocus, PreflightStop,
    SelectedAccount,
};
use filament_exact::{
    from_admitted_map, from_admitted_slots, planned_equality_unretained_v2_with_funding,
    planned_equality_v2_with_funding, text_from_str_with_funding, Cancel, CancelCause,
    EqualityV2Error, FieldValue, IeeeValue, Integer, LimitKind, Location, MapType, NodeKey, Origin,
    PathSegment, Role, ScalarLimits, TextProfile, TextType, V2Funded, Value, ValueFundingRequest,
    ValueType,
};
use ix_trace_rs::trace;

fn limits(work: u64, results: u64) -> ScalarLimits {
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
        result_units: results,
        projection_bytes: u64::MAX,
    }
}

fn node(byte: u8) -> NodeKey {
    NodeKey::new("test", vec![PathSegment::Text(byte.to_string())], 0).unwrap()
}

fn location() -> Location {
    Location::new(node(90), Origin::new(Role::from("equality"), 0))
}

fn account(work: u64, results: u64) -> SelectedAccount {
    SelectedAccount::new(
        limits(work, results),
        EventDescriptor {
            kind: EventKind::CollectionVisit,
            stream_ordinal: 0,
            phase_block: None,
            locus: EventLocus::Checked(location()),
        },
    )
    .expect("valid v2 cursor")
}

fn pending(location: &Location, ordinal: u64) -> EventDescriptor {
    EventDescriptor {
        kind: EventKind::CollectionVisit,
        stream_ordinal: ordinal,
        phase_block: None,
        locus: EventLocus::Settlement(location.clone()),
    }
}

fn integer(value: u64) -> Value {
    Value::Integer(Integer::from(value))
}

fn composite(declaration: u8, values: impl IntoIterator<Item = Value>) -> Value {
    let slots = values
        .into_iter()
        .map(FieldValue::Present)
        .collect::<Vec<_>>()
        .into_boxed_slice();
    from_admitted_slots(node(declaration), slots)
}

fn flat(values: [u64; 3]) -> Value {
    composite(91, values.map(integer))
}

fn nested(inner: u64) -> Value {
    composite(91, [composite(92, [integer(inner)]), integer(2)])
}

fn float(bits: u64) -> Value {
    Value::Float(IeeeValue::binary64(bits))
}

type Recorded = Vec<ValueFundingRequest>;
type Walk = Result<bool, V2Funded<&'static str, EqualityV2Error>>;

/// What a walk left: its answer, every native request it showed, and the
/// counters and pending ordinal of its cursor.
#[derive(Debug, PartialEq)]
struct Ended {
    result: Walk,
    seen: Recorded,
    work: u64,
    results: u64,
    pending: u64,
}

fn consumed(account: &mut SelectedAccount, kind: LimitKind) -> u64 {
    account.cursor().snapshot().consumed(kind).unwrap()
}

fn walk(
    mut account: SelectedAccount,
    retaining: bool,
    left: &Value,
    right: &Value,
    refuse_at: Option<usize>,
) -> Ended {
    let location = location();
    let mut seen = Recorded::new();
    let mut before = |request| {
        let index = seen.len();
        seen.push(request);
        if refuse_at == Some(index) {
            Err("caller refused")
        } else {
            Ok(())
        }
    };
    let result = if retaining {
        planned_equality_v2_with_funding(
            left,
            right,
            &mut account.cursor(),
            |ordinal| pending(&location, ordinal),
            &mut before,
        )
    } else {
        planned_equality_unretained_v2_with_funding(
            left,
            right,
            &mut account.cursor(),
            |ordinal| pending(&location, ordinal),
            &mut before,
        )
    };
    Ended {
        result,
        seen,
        work: consumed(&mut account, LimitKind::WorkUnits),
        results: consumed(&mut account, LimitKind::ResultUnits),
        pending: account.cursor().pending().stream_ordinal,
    }
}

fn unretained(account: SelectedAccount, left: &Value, right: &Value) -> Ended {
    walk(account, false, left, right, None)
}

fn retaining(account: SelectedAccount, left: &Value, right: &Value) -> Ended {
    walk(account, true, left, right, None)
}

/// A grid of value pairs: scalars of several kinds, floats with the signed-zero
/// and NaN relations, and composites that decide at the first field, the last
/// field, or only in a nested composite.
fn values() -> Vec<Value> {
    let nan = 0x7ff8_0000_0000_0000;
    vec![
        integer(1),
        integer(2),
        Value::Boolean(true),
        Value::String("a".to_owned()),
        Value::Bytes(vec![1, 2]),
        float(0x3ff0_0000_0000_0000),
        float(0),
        float(1_u64 << 63),
        float(nan),
        flat([1, 2, 3]),
        flat([9, 2, 3]),
        flat([1, 2, 9]),
        nested(1),
        nested(9),
        composite(91, [float(nan), integer(2)]),
        composite(93, [integer(1), integer(2), integer(3)]),
    ]
}

/// The two entries walk every pair identically: the same answer, the same
/// native requests in the same order, the same visits (W), and the unretained
/// one pays no result unit and ends one ordinal before the retaining one on a
/// completed walk. A pair the walk refuses (values of unrelated kinds) stops
/// both entries with the same refusal, before any retention, at the same
/// ordinal.
#[test]
#[trace("FR-418-AC-2")]
fn the_unretained_walk_equals_the_retaining_one_without_its_grant() {
    let values = values();
    let (mut completed, mut refused) = (0, 0);
    for (left_index, left) in values.iter().enumerate() {
        for (right_index, right) in values.iter().enumerate() {
            let what = format!("pair {left_index}/{right_index}");
            let plain = unretained(account(64, 0), left, right);
            let kept = retaining(account(64, 1), left, right);
            assert_eq!(plain.seen, kept.seen, "{what}");
            assert_eq!(plain.work, kept.work, "{what}");
            assert_eq!(plain.results, 0, "{what}");
            assert_eq!(plain.result, kept.result, "{what}");
            assert_eq!(plain.pending, plain.work, "{what}: one ordinal per visit");
            if plain.result.is_ok() {
                assert_eq!(kept.results, 1, "{what}");
                assert_eq!(plain.pending + 1, kept.pending, "{what}");
                completed += 1;
            } else {
                assert_eq!(kept.results, 0, "{what}: no retention after a stop");
                assert_eq!(plain.pending, kept.pending, "{what}");
                refused += 1;
            }
        }
    }
    assert_eq!(completed + refused, values.len() * values.len());
    assert!(
        completed > values.len(),
        "the grid completes more than itself"
    );
    assert!(refused > 0, "the grid includes refused pairs");
}

/// Hand-pinned grants, derived from the pair structure in the module doc. A
/// root pair decided with no child visit makes no grant and no result unit: the
/// cursor is still pending at its entry ordinal 0 and the entry's descriptor is
/// untouched. A walk of `N` child pairs makes `N` grants and ends at `N`.
#[test]
#[trace("FR-418-AC-2")]
fn grants_are_the_child_pairs_reached_and_a_decided_root_makes_none() {
    // Integers, strings, floats: the root pair decides alone.
    for (left, right, equal) in [
        (integer(1), integer(1), true),
        (integer(1), integer(2), false),
        (Value::Boolean(true), Value::Boolean(false), false),
        (
            Value::String("a".to_owned()),
            Value::String("a".to_owned()),
            true,
        ),
    ] {
        let ended = unretained(account(0, 0), &left, &right);
        assert_eq!(ended.result, Ok(equal), "{left:?}/{right:?}");
        assert_eq!(
            (ended.work, ended.results, ended.pending),
            (0, 0, 0),
            "{left:?}/{right:?}"
        );
    }

    // The cursor is exactly where it entered: no grant moved it.
    let mut fresh = account(0, 0);
    let entry = fresh.cursor().pending().clone();
    let mut sink = |_| Ok::<(), ()>(());
    let answer = planned_equality_unretained_v2_with_funding(
        &integer(5),
        &integer(5),
        &mut fresh.cursor(),
        |ordinal| pending(&location(), ordinal),
        &mut sink,
    );
    assert_eq!(answer.map_err(|_| ()), Ok(true));
    assert_eq!(fresh.cursor().pending(), &entry);

    // (left, right, equal, child pairs reached)
    let cases: [(Value, Value, bool, u64); 6] = [
        (flat([1, 2, 3]), flat([1, 2, 3]), true, 3),
        (flat([1, 2, 3]), flat([9, 2, 3]), false, 1),
        (flat([1, 2, 3]), flat([1, 2, 9]), false, 3),
        (nested(1), nested(1), true, 3),
        (nested(1), nested(9), false, 2),
        (
            composite(91, [integer(7)]),
            composite(91, [integer(7)]),
            true,
            1,
        ),
    ];
    for (left, right, equal, visits) in cases {
        let ended = unretained(account(visits, 0), &left, &right);
        assert_eq!(ended.result, Ok(equal), "{visits} visits");
        assert_eq!(
            (ended.work, ended.results, ended.pending),
            (visits, 0, visits),
            "{left:?}"
        );
        // One short of the visits stops on the last one, at ordinal visits - 1.
        let short = unretained(account(visits - 1, 0), &left, &right);
        let Err(V2Funded::Accounting(EqualityV2Error::Admission(AdmissionResult::Denied(denial)))) =
            short.result
        else {
            panic!("{visits} visits need {visits} W: {:?}", short.result);
        };
        assert_eq!(denial.event.stream_ordinal, visits - 1);
        assert_eq!(short.pending, visits - 1);
        assert_eq!(short.work, visits - 1);
        // The retaining entry pays the same visits and one more ordinal.
        let kept = retaining(account(visits, 1), &left, &right);
        assert_eq!(kept.result, Ok(equal));
        assert_eq!(
            (kept.work, kept.results, kept.pending),
            (visits, 1, visits + 1)
        );
    }
}

/// With no result unit allowed the unretained walk completes and the retaining
/// one stops on its retention grant with every visit already paid.
#[test]
#[trace("FR-418-AC-2")]
fn no_result_unit_is_needed_by_the_unretained_walk() {
    let (left, right) = (flat([1, 2, 3]), flat([1, 2, 3]));
    let plain = unretained(account(3, 0), &left, &right);
    assert_eq!(plain.result, Ok(true));
    assert_eq!((plain.work, plain.results, plain.pending), (3, 0, 3));

    let kept = retaining(account(3, 0), &left, &right);
    let Err(V2Funded::Accounting(EqualityV2Error::Admission(AdmissionResult::Denied(denial)))) =
        kept.result
    else {
        panic!("the retention is denied: {:?}", kept.result);
    };
    assert_eq!(denial.event.kind, EventKind::ResultRetention);
    assert_eq!(denial.event.stream_ordinal, 3);
    assert_eq!((kept.work, kept.results, kept.pending), (3, 0, 3));
    assert_eq!(kept.seen, plain.seen);

    // A root decided alone needs neither visits nor a result unit.
    let plain = unretained(account(0, 0), &integer(1), &integer(1));
    assert_eq!(plain.result, Ok(true));
}

/// A refusal at each native request is the caller's error unchanged, makes no
/// later request, keeps the visits already paid and retains nothing.
#[test]
#[trace("FR-418-AC-2")]
fn refusal_at_every_request_returns_the_callers_error_and_keeps_paid_visits() {
    for (left, right, equal, visits) in [
        (nested(1), nested(1), true, 3),
        (flat([1, 2, 3]), flat([1, 2, 9]), false, 3),
    ] {
        let all = unretained(account(visits, 0), &left, &right);
        assert_eq!(all.result, Ok(equal));
        let total = all.seen.len();
        assert!(total >= 3, "a request per visit at least");
        let mut previous = 0;
        for refuse_at in 0..total {
            let ended = walk(account(visits, 0), false, &left, &right, Some(refuse_at));
            assert_eq!(
                ended.result,
                Err(V2Funded::Funding("caller refused")),
                "{refuse_at}"
            );
            assert_eq!(ended.seen, all.seen[..=refuse_at], "no request after");
            assert!(ended.work >= previous, "paid visits only grow");
            previous = ended.work;
            assert_eq!(ended.results, 0);
            assert_eq!(ended.pending, ended.work);
            if refuse_at == 0 {
                assert_eq!(ended.work, 0, "refused before any visit");
            }
        }
        assert_eq!(previous, visits, "the last request keeps every visit");
    }
}

fn cancellable(work: u64) -> (SelectedAccount, Cancel) {
    let cancel = Cancel::new();
    (account(work, 0).with_cancel(cancel.clone()), cancel)
}

fn is_cancelled(result: &Walk) -> bool {
    matches!(
        result,
        Err(V2Funded::Accounting(EqualityV2Error::Preflight(
            PreflightStop::Cancelled(_)
        )))
    )
}

/// Cancellation fired while a request is shown is polled before the next one:
/// the walk stops with the cursor's cancellation, no request follows, and the
/// visits already granted stay paid.
#[test]
#[trace("FR-418-AC-2")]
fn cancellation_is_polled_before_each_request() {
    let (left, right) = (nested(1), nested(1));
    let all = unretained(account(3, 0), &left, &right);
    assert_eq!(all.result, Ok(true));
    let mut previous = 0;
    for fire_at in 0..all.seen.len() {
        let (mut account, cancel) = cancellable(3);
        let location = location();
        let mut seen = Recorded::new();
        let result = planned_equality_unretained_v2_with_funding(
            &left,
            &right,
            &mut account.cursor(),
            |ordinal| pending(&location, ordinal),
            &mut |request| {
                seen.push(request);
                if seen.len() == fire_at + 1 {
                    cancel.cancel(CancelCause::Requested);
                }
                Ok::<(), ()>(())
            },
        );
        let result = result.map_err(|error| match error {
            V2Funded::Accounting(error) => V2Funded::Accounting(error),
            V2Funded::Funding(()) => V2Funded::Funding("caller refused"),
        });
        if fire_at + 1 == all.seen.len() {
            // Nothing is polled after the last request: the walk completes
            // and the owner sees the cancellation at its own retention.
            assert_eq!(result, Ok(true), "fire_at {fire_at}");
            assert!(account.cursor().observe_cancellation().is_some());
        } else {
            assert!(is_cancelled(&result), "fire_at {fire_at}: {result:?}");
        }
        assert_eq!(seen, all.seen[..=fire_at], "no request after the poll");
        let visits = consumed(&mut account, LimitKind::WorkUnits);
        assert!(visits >= previous);
        previous = visits;
        assert_eq!(consumed(&mut account, LimitKind::ResultUnits), 0);
        assert_eq!(account.cursor().pending().stream_ordinal, visits);
    }
    assert_eq!(previous, 3, "the last request keeps every visit");
}

/// A cursor cancelled before the call consumes nothing, even for a root pair
/// that would need no grant: the first request is never shown.
#[test]
#[trace("FR-418-AC-2")]
fn a_cancelled_cursor_consumes_nothing() {
    for (left, right) in [
        (integer(1), integer(1)),
        (nested(1), nested(1)),
        (flat([1, 2, 3]), flat([9, 2, 3])),
    ] {
        let (account, cancel) = cancellable(8);
        cancel.cancel(CancelCause::Deadline);
        let ended = unretained(account, &left, &right);
        assert!(is_cancelled(&ended.result), "{:?}", ended.result);
        assert!(ended.seen.is_empty());
        assert_eq!((ended.work, ended.results, ended.pending), (0, 0, 0));
    }
}

/// Denying the first child visit bounds preparation by the pending frame,
/// even when a composite has thousands of fields.
#[test]
#[trace("FR-418-AC-2")]
fn wide_composite_denial_does_not_materialize_every_child_pair() {
    let wide = composite(93, (0..4096).map(integer));
    let ended = walk(account(0, 1), true, &wide, &wide, None);

    assert!(ended.result.is_err());
    assert_eq!((ended.work, ended.pending), (0, 0));
    assert!(
        ended.seen.len() < 64,
        "bounded pending-frame requests: {}",
        ended.seen.len()
    );
}

/// A zero-visit map comparison denies before sorting or key-matching either
/// complete map.
#[test]
#[trace("FR-418-AC-2")]
fn map_denial_precedes_key_sort_and_matching() {
    let map_type = MapType::new(ValueType::String, ValueType::Integer, None).unwrap();
    let left = map_value(map_type.clone(), false);
    let right = map_value(map_type, true);
    let ended = walk(account(0, 1), true, &left, &right, None);

    let Err(V2Funded::Accounting(EqualityV2Error::Admission(AdmissionResult::Denied(record)))) =
        ended.result
    else {
        panic!("map workspace denial must be the first logical event");
    };
    assert_eq!(
        record.event.kind,
        EventKind::BulkCapacity(BulkPhase::CompositeCapacity)
    );
    assert_eq!(record.event.phase_block, Some(0));
    assert_eq!((ended.work, ended.pending), (0, 0));
    assert!(
        ended.seen.len() < 64,
        "pre-sort request count: {}",
        ended.seen.len()
    );

    let ended = walk(account(4, 1), true, &left, &right, None);
    let Err(V2Funded::Accounting(EqualityV2Error::Admission(AdmissionResult::Denied(record)))) =
        ended.result
    else {
        panic!("one-short map workspace denial must precede sorting");
    };
    assert_eq!(
        record.event.kind,
        EventKind::BulkCapacity(BulkPhase::CompositeCapacity)
    );
    assert_eq!(record.event.phase_block, Some(4));
    assert_eq!((ended.work, ended.pending), (4, 4));
}

/// Map key storage order does not alter the reference schedule: key matching
/// is preparation, and only the matched value pair pays CollectionVisit.
#[test]
#[trace("FR-418-AC-2")]
fn equal_maps_in_different_storage_orders_pay_identical_work() {
    let map_type = MapType::new(ValueType::String, ValueType::Integer, None).unwrap();
    let left = map_value(map_type.clone(), false);
    let right = map_value(map_type, true);
    let left_run = walk(account(32, 1), true, &left, &right, None);
    let right_run = walk(account(32, 1), true, &right, &left, None);

    assert_eq!(left_run.result, Ok(true));
    assert_eq!(right_run.result, Ok(true));
    assert_eq!(left_run.work, 13); // five map-task capacity blocks and eight value visits
    assert_eq!(left_run.work, right_run.work);
    assert_eq!(left_run.pending, right_run.pending);
}

fn map_value(map_type: MapType, reverse: bool) -> Value {
    let entries = if reverse {
        (0..8).rev().collect::<Vec<_>>()
    } else {
        (0..8).collect::<Vec<_>>()
    };
    from_admitted_map(
        map_type,
        entries
            .into_iter()
            .map(|index| (Value::String(format!("k{index:03}")), integer(index)))
            .collect(),
    )
    .expect("unique map keys")
}

/// Text equality in the structural walk uses native funding without routing
/// construction or comparison through the removed Meter text schedule.
#[test]
#[trace("FR-418-AC-2")]
fn text_equality_uses_the_cursor_walk() {
    let text_type = TextType::new(0, 8, TextProfile::Nfc).expect("valid text bounds");
    let text = |source: &str| {
        Value::Text(
            text_from_str_with_funding(source, &text_type, &mut |_| {
                Ok::<(), core::convert::Infallible>(())
            })
            .expect("funded text constructor accepts requests")
            .completed()
            .expect("text admitted"),
        )
    };
    let left = text("é");
    let right = text("e\u{301}");
    let location = location();
    let mut account = account(0, 1);
    let result = planned_equality_v2_with_funding(
        &left,
        &right,
        &mut account.cursor(),
        |ordinal| pending(&location, ordinal),
        &mut |_| Ok::<(), ()>(()),
    );

    assert_eq!(result, Ok(true));
    assert_eq!(consumed(&mut account, LimitKind::WorkUnits), 0);
    assert_eq!(consumed(&mut account, LimitKind::ResultUnits), 1);
}
