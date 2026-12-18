// SPDX-License-Identifier: AGPL-3.0-or-later
//! Native funding through the cursor-routed equality walk (FR-418-AC-2).

use filament_exact::accounting_v2::{
    AdmissionResult, EventDescriptor, EventKind, EventLocus, PreflightStop, SelectedAccount,
};
use filament_exact::{
    from_admitted_slots, planned_equality_v2, planned_equality_v2_with_funding, Cancel,
    CancelCause, EqualityV2Error, Integer, LimitKind, Location, NodeKey, Origin, PathSegment, Role,
    ScalarLimits, V2Funded, Value, ValueFundingRequest, ValueRetention,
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

fn composite(declaration: u8, values: impl IntoIterator<Item = Value>) -> Value {
    let slots = values
        .into_iter()
        .map(filament_exact::FieldValue::Present)
        .collect::<Vec<_>>()
        .into_boxed_slice();
    from_admitted_slots(node(declaration), slots)
}

fn nested(inner: u64) -> Value {
    composite(
        91,
        [
            composite(92, [Value::Integer(Integer::from(inner))]),
            Value::Integer(Integer::from(2_u64)),
        ],
    )
}

fn accounting(error: V2Funded<&'static str, EqualityV2Error>) -> EqualityV2Error {
    match error {
        V2Funded::Accounting(error) => error,
        V2Funded::Funding(refusal) => panic!("unexpected caller refusal {refusal}"),
    }
}

type Recorded = Vec<ValueFundingRequest>;

fn funded(
    account: &mut SelectedAccount,
    left: &Value,
    right: &Value,
    refuse_at: Option<usize>,
) -> (
    Result<bool, V2Funded<&'static str, EqualityV2Error>>,
    Recorded,
) {
    let location = location();
    let mut seen = Recorded::new();
    let result = planned_equality_v2_with_funding(
        left,
        right,
        &mut account.cursor(),
        |ordinal| pending(&location, ordinal),
        &mut |request| {
            let index = seen.len();
            seen.push(request);
            if refuse_at == Some(index) {
                Err("caller refused")
            } else {
                Ok(())
            }
        },
    );
    (result, seen)
}

/// The requests of a pair walk as `(count, request)` runs, in order.
fn runs(seen: &[ValueFundingRequest]) -> Vec<(usize, ValueFundingRequest)> {
    let mut runs: Vec<(usize, ValueFundingRequest)> = Vec::new();
    for request in seen {
        match runs.last_mut() {
            Some((count, last)) if last == request => *count += 1,
            _ => runs.push((1, request.clone())),
        }
    }
    runs
}

#[test]
#[trace("FR-418-AC-2")]
fn the_callback_sees_the_pair_walks_requests_in_their_pinned_order() {
    let work = ValueFundingRequest::Work { units: 1 };
    let payload = ValueFundingRequest::InitializePayload {
        retention: ValueRetention::Temporary,
        initialized_bytes: 24,
    };
    let limb = ValueFundingRequest::InitializeInteger {
        previous_limbs32: 0,
        initialized_limbs32: 1,
    };
    let (left, right) = (nested(1), nested(1));
    let (result, seen) = funded(&mut account(3, 1), &left, &right, None);
    assert!(result.expect("equality completes"));
    // Hand-pinned, run by run: the one 96-byte `Reserve` comes before the
    // first one-limb `InitializeInteger`, and the 24-byte temporary payloads
    // and the unit `Work` requests fill the runs between them. The walk
    // issues 110 requests in all, each shown to the callback once.
    assert_eq!(
        runs(&seen),
        [
            (1, work.clone()),
            (1, payload.clone()),
            (1, ValueFundingRequest::Work { units: 0 }),
            (1, ValueFundingRequest::Reserve { bytes: 96 }),
            (2, work.clone()),
            (1, limb.clone()),
            (42, work.clone()),
            (1, payload.clone()),
            (1, work.clone()),
            (1, payload.clone()),
            (2, work.clone()),
            (1, limb.clone()),
            (42, work.clone()),
            (1, payload),
            (2, work.clone()),
            (1, limb.clone()),
            (5, work.clone()),
            (1, limb),
            (3, work),
        ]
    );
    assert_eq!(seen.len(), 110);
}

#[test]
#[trace("FR-418-AC-2")]
fn no_op_callback_matches_the_unfunded_route() {
    for (left, right, work) in [(nested(1), nested(1), 3), (nested(1), nested(9), 2)] {
        let mut plain = account(work, 1);
        let expected = planned_equality_v2(&left, &right, &mut plain.cursor(), |ordinal| {
            pending(&location(), ordinal)
        });
        let mut with_funding = account(work, 1);
        let (actual, _) = funded(&mut with_funding, &left, &right, None);
        assert_eq!(actual.map_err(accounting), expected);
        for kind in [LimitKind::WorkUnits, LimitKind::ResultUnits] {
            assert_eq!(
                with_funding.cursor().snapshot().consumed(kind),
                plain.cursor().snapshot().consumed(kind)
            );
        }
        assert_eq!(
            with_funding.cursor().pending().stream_ordinal,
            plain.cursor().pending().stream_ordinal
        );
    }
}

fn consumed(account: &mut SelectedAccount, kind: LimitKind) -> Option<u64> {
    account.cursor().snapshot().consumed(kind)
}

#[test]
#[trace("FR-418-AC-2")]
fn refusal_at_every_request_returns_the_callers_error_and_keeps_paid_visits() {
    let (left, right) = (nested(1), nested(1));
    let (result, all) = funded(&mut account(3, 1), &left, &right, None);
    assert!(result.unwrap());
    let total = all.len();
    assert!(total >= 3, "walk issues a request per visit: {all:?}");

    let mut previous_visits = 0;
    for refuse_at in 0..total {
        let mut account = account(3, 1);
        let (result, seen) = funded(&mut account, &left, &right, Some(refuse_at));
        assert_eq!(result, Err(V2Funded::Funding("caller refused")));
        assert_eq!(seen, all[..=refuse_at], "no request after the refusal");
        let visits = consumed(&mut account, LimitKind::WorkUnits).unwrap();
        assert!(visits >= previous_visits, "paid visits only grow with k");
        previous_visits = visits;
        assert_eq!(consumed(&mut account, LimitKind::ResultUnits), Some(0));
        assert_eq!(account.cursor().pending().stream_ordinal, visits);
        if refuse_at == 0 {
            assert_eq!(visits, 0, "refused before any visit");
        }
    }
    assert_eq!(
        previous_visits, 3,
        "refusal at the last request keeps all visits"
    );
}

#[test]
#[trace("FR-418-AC-2")]
fn cursor_denial_keeps_its_precedence_over_a_later_refusal() {
    let (left, right) = (nested(1), nested(1));
    let (_, all) = funded(&mut account(3, 1), &left, &right, None);

    // The second visit is denied before the last request is ever made.
    let mut tight = account(1, 1);
    let (result, seen) = funded(&mut tight, &left, &right, Some(all.len() - 1));
    assert!(matches!(
        result,
        Err(V2Funded::Accounting(EqualityV2Error::Admission(
            AdmissionResult::Denied(_)
        )))
    ));
    assert!(seen.len() < all.len());
    assert_eq!(consumed(&mut tight, LimitKind::WorkUnits), Some(1));

    // A denied retention is the walk's final event; no value, visits paid.
    let mut no_result = account(3, 0);
    let (result, seen) = funded(&mut no_result, &left, &right, None);
    assert!(matches!(
        result,
        Err(V2Funded::Accounting(EqualityV2Error::Admission(
            AdmissionResult::Denied(_)
        )))
    ));
    assert_eq!(seen, all);
    assert_eq!(consumed(&mut no_result, LimitKind::WorkUnits), Some(3));
}

fn cancellable(work: u64, results: u64) -> (SelectedAccount, Cancel) {
    let cancel = Cancel::new();
    let account = account(work, results).with_cancel(cancel.clone());
    (account, cancel)
}

/// Run the funded walk, firing cancellation inside the callback once the
/// `fire_at`-th request (zero-based) has been shown.
fn cancelled_at(
    account: &mut SelectedAccount,
    cancel: &Cancel,
    left: &Value,
    right: &Value,
    fire_at: usize,
) -> (Result<bool, V2Funded<(), EqualityV2Error>>, Recorded) {
    let location = location();
    let mut seen = Recorded::new();
    let result = planned_equality_v2_with_funding(
        left,
        right,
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
    (result, seen)
}

fn is_cancelled(result: &Result<bool, V2Funded<(), EqualityV2Error>>) -> bool {
    matches!(
        result,
        Err(V2Funded::Accounting(EqualityV2Error::Preflight(
            PreflightStop::Cancelled(_)
        )))
    )
}

#[test]
#[trace("FR-418-AC-2")]
fn cancellation_at_every_request_stops_without_a_later_request() {
    let (left, right) = (nested(1), nested(1));
    let (mut quiet, _never_fired) = cancellable(3, 1);
    let (result, all) = funded(&mut quiet, &left, &right, None);
    assert!(result.unwrap());

    let mut previous_visits = 0;
    for fire_at in 0..all.len() {
        let (mut account, cancel) = cancellable(3, 1);
        let (result, seen) = cancelled_at(&mut account, &cancel, &left, &right, fire_at);
        assert!(is_cancelled(&result), "fire_at {fire_at}: {result:?}");
        assert_eq!(seen, all[..=fire_at], "no request after the observed poll");
        let visits = consumed(&mut account, LimitKind::WorkUnits).unwrap();
        assert!(visits >= previous_visits);
        previous_visits = visits;
        assert_eq!(consumed(&mut account, LimitKind::ResultUnits), Some(0));
        assert_eq!(account.cursor().pending().stream_ordinal, visits);
    }
    assert_eq!(
        previous_visits, 3,
        "cancelled at the last request keeps all visits"
    );
}

#[test]
#[trace("FR-418-AC-2")]
fn a_never_fired_cancel_handle_changes_no_counter_or_request() {
    for (left, right, work) in [(nested(1), nested(1), 3), (nested(1), nested(9), 2)] {
        let mut plain = account(work, 1);
        let (expected, plain_seen) = funded(&mut plain, &left, &right, None);
        let (mut watched, _cancel) = cancellable(work, 1);
        let (actual, watched_seen) = funded(&mut watched, &left, &right, None);
        assert_eq!(actual, expected);
        assert_eq!(watched_seen, plain_seen);
        for kind in [LimitKind::WorkUnits, LimitKind::ResultUnits] {
            assert_eq!(consumed(&mut watched, kind), consumed(&mut plain, kind));
        }
        assert_eq!(
            watched.cursor().pending().stream_ordinal,
            plain.cursor().pending().stream_ordinal
        );
    }
}

fn work_units(requests: &[ValueFundingRequest]) -> u64 {
    requests
        .iter()
        .map(|request| match request {
            ValueFundingRequest::Work { units } => *units,
            _ => 0,
        })
        .sum()
}

#[test]
#[trace("FR-418-AC-2")]
fn a_wide_leaf_cancels_within_one_poll_interval() {
    let wide = Value::Integer(Integer::one().shifted_left(40_000));
    let (mut quiet, _cancel) = cancellable(0, 1);
    let (result, all) = funded(&mut quiet, &wide, &wide.clone(), None);
    assert!(result.unwrap());
    assert!(work_units(&all) > 1_000, "the leaf comparison is long");

    let fire_at = all.len() / 2;
    let (mut account, cancel) = cancellable(0, 1);
    let (result, seen) = cancelled_at(&mut account, &cancel, &wide, &wide.clone(), fire_at);
    assert!(is_cancelled(&result));
    let after = work_units(&seen) - work_units(&all[..=fire_at]);
    assert!(
        after <= 256,
        "{after} native work units ran after cancellation"
    );
    assert_eq!(seen.len(), fire_at + 1);
    assert_eq!(consumed(&mut account, LimitKind::ResultUnits), Some(0));
}
