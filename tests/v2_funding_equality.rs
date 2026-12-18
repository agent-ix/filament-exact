// SPDX-License-Identifier: AGPL-3.0-or-later
//! Native funding through the cursor-routed equality walk (FR-418-AC-2).

use filament_exact::accounting_v2::{
    AdmissionResult, EventDescriptor, EventKind, EventLocus, SelectedAccount,
};
use filament_exact::{
    from_admitted_slots, planned_equality_v2, planned_equality_v2_with_funding,
    planned_equality_with_plan_with_funding, EqualityV2Error, Integer, LimitKind, Location, Meter,
    NodeKey, Origin, PathSegment, Role, ScalarLimits, V2Funded, Value, ValueFundingRequest,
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

#[test]
#[trace("FR-418-AC-2")]
fn callback_sees_the_meter_routes_pair_walk_requests() {
    let (left, right) = (nested(1), nested(1));
    let (result, v2_seen) = funded(&mut account(3, 1), &left, &right, None);
    assert!(result.expect("equality completes"));
    assert!(v2_seen
        .iter()
        .any(|request| matches!(request, ValueFundingRequest::Reserve { .. })));

    let mut meter = Meter::new(limits(u64::MAX, u64::MAX));
    let mut meter_seen = Recorded::new();
    let evaluation =
        planned_equality_with_plan_with_funding::<()>(&left, &right, &mut meter, &mut |request| {
            meter_seen.push(request);
            Ok(())
        })
        .expect("meter route funded");
    assert_eq!(evaluation.completed().map(|e| e.equal()), Some(true));
    assert!(
        meter_seen
            .windows(v2_seen.len())
            .any(|window| window == v2_seen.as_slice()),
        "v2 requests {v2_seen:?} are not a window of the meter route {meter_seen:?}"
    );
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
