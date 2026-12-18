// SPDX-License-Identifier: AGPL-3.0-or-later
//! Native funding through the cursor-routed IEEE comparison (FR-418-AC-2).

use filament_exact::accounting_v2::{
    AdmissionResult, EventDescriptor, EventKind, EventLocus, PreflightStop, SelectedAccount,
};
use filament_exact::{
    compare_ieee_v2, compare_ieee_v2_with_funding, Cancel, CancelCause, IeeeComparison,
    IeeeV2Error, IeeeValue, LimitKind, ScalarLimits, V2Funded, ValueFundingRequest,
};
use ix_trace_rs::trace;

const COMPARISONS: [IeeeComparison; 3] = [
    IeeeComparison::NumericEqual,
    IeeeComparison::TotalOrder,
    IeeeComparison::BitIdentical,
];

fn limits(occurrences: u64, results: u64) -> ScalarLimits {
    ScalarLimits {
        integer_bits: 64,
        decimal_digits: u64::MAX,
        scale_expansion: u64::MAX,
        text_input_bytes: u64::MAX,
        text_scalars: u64::MAX,
        normalized_scalars: u64::MAX,
        unit_edges: u64::MAX,
        value_occurrences: occurrences,
        work_units: 0,
        result_units: results,
        projection_bytes: u64::MAX,
    }
}

fn event(ordinal: u64) -> EventDescriptor {
    EventDescriptor {
        kind: EventKind::ResultRetention,
        stream_ordinal: ordinal,
        phase_block: None,
        locus: EventLocus::RoutePosition { route: 7, ordinal },
    }
}

fn account(occurrences: u64, results: u64) -> SelectedAccount {
    SelectedAccount::new(limits(occurrences, results), event(0)).expect("valid IEEE cursor")
}

fn one() -> IeeeValue {
    IeeeValue::binary64(0x3ff0_0000_0000_0000)
}

fn two() -> IeeeValue {
    IeeeValue::binary64(0x4000_0000_0000_0000)
}

type Funded = Result<
    Result<filament_exact::Outcome<bool>, filament_exact::IllTyped>,
    V2Funded<&'static str, IeeeV2Error>,
>;

fn funded(
    account: &mut SelectedAccount,
    comparison: IeeeComparison,
    left: IeeeValue,
    right: impl Into<filament_exact::IeeeOperand<'static>>,
    refuse_at: Option<usize>,
) -> (Funded, Vec<ValueFundingRequest>) {
    let mut seen = Vec::new();
    let result = compare_ieee_v2_with_funding(
        comparison,
        left,
        right,
        &mut account.cursor(),
        event(1),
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

fn consumed(account: &mut SelectedAccount, kind: LimitKind) -> Option<u64> {
    account.cursor().snapshot().consumed(kind)
}

#[test]
#[trace("FR-418-AC-2")]
fn the_callback_sees_exactly_two_unit_work_requests_for_each_comparison() {
    // One on entry and one before the fixed-width comparison, whatever the
    // comparison; nothing else is funded.
    for comparison in COMPARISONS {
        let (result, seen) = funded(&mut account(2, 1), comparison, one(), two(), None);
        assert!(result.expect("comparison completes").is_ok());
        let work = ValueFundingRequest::Work { units: 1 };
        assert_eq!(seen, [work, work], "{comparison:?}");
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn a_cancelled_cursor_makes_no_request_for_well_typed_operands() {
    for comparison in COMPARISONS {
        let cancel = Cancel::new();
        cancel.cancel(CancelCause::Requested);
        let mut account = account(2, 1).with_cancel(cancel);
        let (result, seen) = funded(&mut account, comparison, one(), two(), None);
        assert!(
            matches!(
                result,
                Err(V2Funded::Accounting(IeeeV2Error::Preflight(
                    PreflightStop::Cancelled(_)
                )))
            ),
            "{comparison:?}"
        );
        assert!(seen.is_empty(), "no request on a cancelled cursor");
        assert_eq!(consumed(&mut account, LimitKind::ResultUnits), Some(0));
        assert_eq!(consumed(&mut account, LimitKind::IntegerBits), Some(0));
        assert_eq!(account.cursor().pending().stream_ordinal, 0);
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn a_cancelled_cursor_does_not_change_the_ill_typed_outcome() {
    // Ill-typed operands are decided without the cursor: the entry request is
    // made and the ill-typed outcome returned, cancelled or not.
    let narrow = IeeeValue::binary32(0x3f80_0000);
    let cancel = Cancel::new();
    cancel.cancel(CancelCause::Requested);
    let mut account = account(2, 1).with_cancel(cancel);
    let (result, seen) = funded(
        &mut account,
        IeeeComparison::NumericEqual,
        one(),
        narrow,
        None,
    );
    assert!(result.expect("ill-typed is not a stop").is_err());
    assert_eq!(seen, [ValueFundingRequest::Work { units: 1 }]);
}

#[test]
#[trace("FR-418-AC-2")]
fn no_op_callback_matches_the_unfunded_route() {
    for comparison in COMPARISONS {
        for (left, right) in [(one(), one()), (one(), two()), (two(), one())] {
            let mut plain = account(2, 1);
            let expected = compare_ieee_v2(comparison, left, right, &mut plain.cursor(), event(1));
            let mut with_funding = account(2, 1);
            let (actual, _) = funded(&mut with_funding, comparison, left, right, None);
            assert_eq!(
                actual.ok().expect("completes").unwrap().completed(),
                expected.expect("completes").unwrap().completed()
            );
            for kind in [
                LimitKind::WorkUnits,
                LimitKind::ResultUnits,
                LimitKind::IntegerBits,
                LimitKind::ValueOccurrences,
            ] {
                assert_eq!(
                    consumed(&mut with_funding, kind),
                    consumed(&mut plain, kind),
                    "{comparison:?} {kind:?}"
                );
            }
            assert_eq!(
                with_funding.cursor().pending().stream_ordinal,
                plain.cursor().pending().stream_ordinal
            );
        }
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn refusal_at_each_request_returns_the_callers_error_and_commits_nothing() {
    for comparison in COMPARISONS {
        for refuse_at in [0, 1] {
            let mut account = account(2, 1);
            let (result, seen) = funded(&mut account, comparison, one(), two(), Some(refuse_at));
            assert!(
                matches!(result, Err(V2Funded::Funding("caller refused"))),
                "{comparison:?} at {refuse_at}"
            );
            assert_eq!(seen.len(), refuse_at + 1, "no request after the refusal");
            assert_eq!(consumed(&mut account, LimitKind::ResultUnits), Some(0));
            assert_eq!(consumed(&mut account, LimitKind::IntegerBits), Some(0));
            assert_eq!(account.cursor().pending().stream_ordinal, 0);
        }
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn cursor_stops_keep_their_precedence_over_a_later_refusal() {
    // A semantic-size denial stops before the comparison request.
    let mut small = account(1, 1);
    let (result, seen) = funded(
        &mut small,
        IeeeComparison::BitIdentical,
        one(),
        two(),
        Some(1),
    );
    assert!(matches!(
        result,
        Err(V2Funded::Accounting(IeeeV2Error::Preflight(_)))
    ));
    assert_eq!(seen.len(), 1);

    // A denied result retention follows both requests and returns no value.
    let mut no_result = account(2, 0);
    let (result, seen) = funded(
        &mut no_result,
        IeeeComparison::BitIdentical,
        one(),
        two(),
        None,
    );
    assert!(matches!(
        result,
        Err(V2Funded::Accounting(IeeeV2Error::Admission(
            AdmissionResult::Denied(_)
        )))
    ));
    assert_eq!(seen.len(), 2);
}

#[test]
#[trace("FR-418-AC-2")]
fn ill_typed_operands_return_after_the_entry_request() {
    let narrow = IeeeValue::binary32(0x3f80_0000);
    let mut account = account(2, 1);
    let (result, seen) = funded(
        &mut account,
        IeeeComparison::NumericEqual,
        one(),
        narrow,
        None,
    );
    assert!(result.expect("ill-typed is not a stop").is_err());
    assert_eq!(seen.len(), 1);

    let (result, seen) = funded(
        &mut account,
        IeeeComparison::NumericEqual,
        one(),
        narrow,
        Some(0),
    );
    assert!(matches!(result, Err(V2Funded::Funding("caller refused"))));
    assert_eq!(seen.len(), 1);
}

#[test]
#[trace("FR-418-AC-2")]
fn cancellation_fired_by_a_request_stops_without_a_later_request() {
    for comparison in COMPARISONS {
        for fire_at in [0, 1] {
            let cancel = Cancel::new();
            let mut account = account(2, 1).with_cancel(cancel.clone());
            let mut seen = Vec::new();
            let result = compare_ieee_v2_with_funding::<()>(
                comparison,
                one(),
                two(),
                &mut account.cursor(),
                event(1),
                &mut |request| {
                    seen.push(request);
                    if seen.len() == fire_at + 1 {
                        cancel.cancel(CancelCause::Requested);
                    }
                    Ok(())
                },
            );
            match (fire_at, result) {
                (
                    0,
                    Err(V2Funded::Accounting(IeeeV2Error::Preflight(PreflightStop::Cancelled(_)))),
                )
                | (
                    1,
                    Err(V2Funded::Accounting(IeeeV2Error::Admission(AdmissionResult::Cancelled(
                        _,
                    )))),
                ) => {}
                (_, other) => panic!("{comparison:?} at {fire_at}: {other:?}"),
            }
            assert_eq!(seen.len(), fire_at + 1, "no request after the cancellation");
            assert_eq!(consumed(&mut account, LimitKind::ResultUnits), Some(0));
            assert_eq!(account.cursor().pending().stream_ordinal, 0);
        }
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn a_never_fired_cancel_handle_changes_no_counter_or_request() {
    for comparison in COMPARISONS {
        let mut plain = account(2, 1);
        let (expected, plain_seen) = funded(&mut plain, comparison, one(), two(), None);
        let mut watched = account(2, 1).with_cancel(Cancel::new());
        let (actual, watched_seen) = funded(&mut watched, comparison, one(), two(), None);
        assert_eq!(
            actual.ok().expect("completes").unwrap().completed(),
            expected.ok().expect("completes").unwrap().completed()
        );
        assert_eq!(watched_seen, plain_seen);
        for kind in [
            LimitKind::WorkUnits,
            LimitKind::ResultUnits,
            LimitKind::IntegerBits,
        ] {
            assert_eq!(consumed(&mut watched, kind), consumed(&mut plain, kind));
        }
    }
}
