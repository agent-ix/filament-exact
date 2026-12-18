//! External-consumer coverage for the hidden, unpublished accounting-v2 API.

use filament_exact::accounting_v2::{
    AdmissionResult, BulkPhase, EventDescriptor, EventKind, EventLocus, GrantRequest,
    InvalidRequest, PolicySelection, PreflightOutcome, PreflightStop, SelectedAccount, POLICY_ID,
};
use filament_exact::{Cancel, CancelCause, LimitKind, ScalarLimits};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::vec::Vec;

fn event(ordinal: u64) -> EventDescriptor {
    EventDescriptor {
        kind: EventKind::Span,
        stream_ordinal: ordinal,
        phase_block: None,
        locus: EventLocus::RoutePosition { route: 1, ordinal },
    }
}

fn limits(work: u64) -> ScalarLimits {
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
        result_units: u64::MAX,
        projection_bytes: u64::MAX,
    }
}

fn commit(
    cursor: &mut filament_exact::accounting_v2::Cursor<'_>,
    request: GrantRequest,
) -> AdmissionResult {
    match cursor.preflight(request) {
        PreflightOutcome::Ready(token) => cursor.commit(token),
        PreflightOutcome::Stopped(PreflightStop::Denied(denial)) => AdmissionResult::Denied(denial),
        PreflightOutcome::Stopped(PreflightStop::Invalid(invalid)) => {
            AdmissionResult::Invalid(invalid)
        }
        PreflightOutcome::Stopped(PreflightStop::Cancelled(_)) => {
            panic!("unexpected cancellation in non-cancellation test")
        }
    }
}

#[test]
fn consumer_can_submit_a_grant_and_read_safe_paid_evidence() {
    assert_eq!(POLICY_ID, "filament.value.accounting/v2");
    let first = event(0);
    let mut account = SelectedAccount::select(PolicySelection::V2, limits(1), first.clone())
        .expect("valid first pending descriptor");
    assert_eq!(account.policy_identity(), POLICY_ID);
    let mut cursor = account.cursor();
    assert!(cursor.observe_cancellation().is_none());
    assert!(cursor.observe_cancellation().is_none());
    let granted = commit(
        &mut cursor,
        GrantRequest {
            event: first,
            next_pending: event(1),
            work: 1,
            results: 0,
            projection: 0,
            sizes: Vec::new(),
        },
    );
    let AdmissionResult::Granted(record) = granted else {
        panic!("grant expected");
    };
    assert_eq!(record.paid.consumed(LimitKind::WorkUnits), Some(1));
    assert_eq!(record.paid.consumed(LimitKind::LiveOccurrences), None);

    let next = event(1);
    let denied = commit(
        &mut cursor,
        GrantRequest {
            event: next,
            next_pending: event(2),
            work: 1,
            results: 0,
            projection: 0,
            sizes: Vec::new(),
        },
    );
    let AdmissionResult::Denied(denial) = denied else {
        panic!("one-short W request must deny");
    };
    assert_eq!(denial.paid.consumed(LimitKind::WorkUnits), Some(1));
    assert_eq!(cursor.pending().stream_ordinal, 1);
}

#[test]
fn consumer_capacity_grant_names_its_bulk_phase_and_block() {
    let capacity = EventDescriptor {
        kind: EventKind::BulkCapacity(BulkPhase::MultiplyCapacity),
        stream_ordinal: 0,
        phase_block: Some(0),
        locus: EventLocus::RoutePosition {
            route: 7,
            ordinal: 0,
        },
    };
    let next = event(1);
    let mut account = SelectedAccount::select(PolicySelection::V2, limits(1), capacity.clone())
        .expect("valid bulk descriptor");
    let mut cursor = account.cursor();
    assert!(matches!(
        commit(&mut cursor, GrantRequest {
            event: capacity.clone(),
            next_pending: next,
            work: 1,
            results: 0,
            projection: 0,
            sizes: Vec::new(),
        }),
        AdmissionResult::Granted(record) if record.paid.consumed(LimitKind::WorkUnits) == Some(1)
    ));

    let mut malformed = capacity.clone();
    malformed.phase_block = None;
    let mut account = SelectedAccount::select(PolicySelection::V2, limits(1), event(0))
        .expect("ordinary descriptor shape is valid");
    let mut cursor = account.cursor();
    assert!(matches!(
        commit(
            &mut cursor,
            GrantRequest {
                event: malformed,
                next_pending: event(1),
                work: 1,
                results: 0,
                projection: 0,
                sizes: Vec::new(),
            }
        ),
        AdmissionResult::Invalid(InvalidRequest::PhaseBlockMismatch)
    ));
}

#[test]
fn consumer_can_reborrow_one_account_and_keeps_paid_prefix_across_suspension() {
    let first = event(0);
    let continuation = event(1);
    let mut account = SelectedAccount::select(PolicySelection::V2, limits(1), first.clone())
        .expect("valid first pending descriptor");
    {
        let mut cursor = account.cursor();
        assert!(matches!(
            commit(
                &mut cursor,
                GrantRequest {
                    event: first,
                    next_pending: continuation.clone(),
                    work: 1,
                    results: 0,
                    projection: 0,
                    sizes: Vec::new(),
                }
            ),
            AdmissionResult::Granted(_)
        ));
    }
    {
        let mut cursor = account.cursor();
        let denial = commit(
            &mut cursor,
            GrantRequest {
                event: continuation.clone(),
                next_pending: event(2),
                work: 1,
                results: 0,
                projection: 0,
                sizes: Vec::new(),
            },
        );
        let AdmissionResult::Denied(denial) = denial else {
            panic!("the second individually affordable slot exceeds the shared account");
        };
        assert_eq!(denial.event, continuation);
        assert_eq!(denial.paid.consumed(LimitKind::WorkUnits), Some(1));
        assert_eq!(cursor.pending().stream_ordinal, 1);
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(1));
    }

    let mut fresh = SelectedAccount::select(PolicySelection::V2, limits(1), event(1))
        .expect("valid continuation descriptor");
    assert!(matches!(
        commit(
            &mut fresh.cursor(),
            GrantRequest {
                event: event(1),
                next_pending: event(2),
                work: 1,
                results: 0,
                projection: 0,
                sizes: Vec::new(),
            }
        ),
        AdmissionResult::Granted(_)
    ));
}

#[test]
fn cancellation_observation_borrows_the_fixed_pending_descriptor() {
    let cancel = Cancel::new();
    let first = event(0);
    let pending = event(1);
    let mut account = SelectedAccount::select(PolicySelection::V2, limits(2), first.clone())
        .expect("valid first pending descriptor")
        .with_cancel(cancel.clone());
    let mut cursor = account.cursor();
    assert!(matches!(
        commit(
            &mut cursor,
            GrantRequest {
                event: first,
                next_pending: pending.clone(),
                work: 1,
                results: 0,
                projection: 0,
                sizes: Vec::new(),
            }
        ),
        AdmissionResult::Granted(_)
    ));
    cancel.cancel(CancelCause::Deadline);
    let observed = cursor.observe_cancellation().expect("cancel observed");
    assert_eq!(observed.pending, &pending);
    assert_eq!(observed.paid.consumed(LimitKind::WorkUnits), Some(1));
    let cancelled = cursor.preflight(GrantRequest {
        event: pending.clone(),
        next_pending: event(2),
        work: 1,
        results: 0,
        projection: 0,
        sizes: Vec::new(),
    });
    let PreflightOutcome::Stopped(PreflightStop::Cancelled(status)) = cancelled else {
        panic!("latched cancellation must stop the grant");
    };
    assert_eq!(status.cause, CancelCause::Deadline);
    assert_eq!(status.paid.consumed(LimitKind::WorkUnits), Some(1));
    assert_eq!(cursor.observe_cancellation().unwrap().pending, &pending);
}

#[test]
fn v2_cancellation_observation_does_not_charge_physical_polls() {
    let observations = Arc::new(AtomicUsize::new(0));
    let observed = Arc::clone(&observations);
    let cancel = Cancel::observing(move || {
        observed.fetch_add(1, Ordering::SeqCst);
    });
    let mut account = SelectedAccount::select(PolicySelection::V2, limits(1), event(0))
        .expect("valid initial descriptor")
        .with_cancel(cancel);
    let mut cursor = account.cursor();

    assert!(cursor.observe_cancellation().is_none());
    assert!(matches!(
        cursor.preflight(GrantRequest {
            event: event(0),
            next_pending: event(1),
            work: 1,
            results: 0,
            projection: 0,
            sizes: Vec::new(),
        }),
        PreflightOutcome::Ready(_)
    ));
    assert_eq!(observations.load(Ordering::SeqCst), 0);
}

#[test]
fn selection_and_grant_validate_initial_and_continuation_descriptor_shapes() {
    let mut malformed_initial = event(0);
    malformed_initial.kind = EventKind::BulkCompute(BulkPhase::MultiplyFinish);
    assert!(matches!(
        SelectedAccount::select(PolicySelection::V2, limits(1), malformed_initial),
        Err(InvalidRequest::PhaseBlockMismatch)
    ));

    let first = event(0);
    let mut malformed_next = event(1);
    malformed_next.kind = EventKind::BulkCapacity(BulkPhase::MultiplyCapacity);
    let mut account = SelectedAccount::select(PolicySelection::V2, limits(1), first.clone())
        .expect("valid first pending descriptor");
    let mut cursor = account.cursor();
    assert!(matches!(
        cursor.preflight(GrantRequest {
            event: first,
            next_pending: malformed_next,
            work: 1,
            results: 0,
            projection: 0,
            sizes: Vec::new(),
        }),
        PreflightOutcome::Stopped(PreflightStop::Invalid(InvalidRequest::PhaseBlockMismatch))
    ));
    assert_eq!(cursor.pending().stream_ordinal, 0);
    assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));
}

#[test]
fn preflight_stops_before_route_stage_and_defers_w_r_p_to_commit() {
    let cancel = Cancel::new();
    cancel.cancel(CancelCause::Deadline);
    let mut cancelled_account = SelectedAccount::select(PolicySelection::V2, limits(1), event(0))
        .expect("valid initial descriptor")
        .with_cancel(cancel);
    let mut cancelled_cursor = cancelled_account.cursor();
    let mut route_stage_reached = false;
    let cancellation = cancelled_cursor.preflight(GrantRequest {
        event: event(0),
        next_pending: event(1),
        work: 1,
        results: 1,
        projection: 1,
        sizes: Vec::new(),
    });
    assert!(matches!(
        cancellation,
        PreflightOutcome::Stopped(PreflightStop::Cancelled(_))
    ));
    if matches!(cancellation, PreflightOutcome::Ready(_)) {
        route_stage_reached = true;
    }
    assert!(!route_stage_reached);
    assert_eq!(
        cancelled_cursor.snapshot().consumed(LimitKind::WorkUnits),
        Some(0)
    );

    let mut semantic_limits = limits(1);
    semantic_limits.integer_bits = 0;
    let mut semantic_account =
        SelectedAccount::select(PolicySelection::V2, semantic_limits, event(0))
            .expect("valid initial descriptor");
    let mut semantic_cursor = semantic_account.cursor();
    let semantic = semantic_cursor.preflight(GrantRequest {
        event: event(0),
        next_pending: event(1),
        work: 1,
        results: 1,
        projection: 1,
        sizes: vec![filament_exact::accounting_v2::SizeIncrement {
            kind: LimitKind::IntegerBits,
            amount: 1,
        }],
    });
    assert!(matches!(
        semantic,
        PreflightOutcome::Stopped(PreflightStop::Denied(denial))
            if denial.denied.counter == filament_exact::accounting_v2::Counter::Size(LimitKind::IntegerBits)
    ));
    assert_eq!(semantic_cursor.pending().stream_ordinal, 0);
    assert_eq!(
        semantic_cursor.snapshot().consumed(LimitKind::WorkUnits),
        Some(0)
    );

    let mut account = SelectedAccount::select(PolicySelection::V2, limits(1), event(0))
        .expect("valid initial descriptor");
    let mut cursor = account.cursor();
    let preflight = cursor.preflight(GrantRequest {
        event: event(0),
        next_pending: event(1),
        work: 1,
        results: 1,
        projection: 1,
        sizes: Vec::new(),
    });
    let PreflightOutcome::Ready(token) = preflight else {
        panic!("W/R/P do not deny during preflight");
    };
    assert_eq!(cursor.pending().stream_ordinal, 0);
    assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));
    assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
    assert_eq!(
        cursor.snapshot().consumed(LimitKind::ProjectionBytes),
        Some(0)
    );

    // An engine route denial can drop the token without spending W/R/P.
    drop(token);
    assert_eq!(cursor.pending().stream_ordinal, 0);
    assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));

    let preflight = cursor.preflight(GrantRequest {
        event: event(0),
        next_pending: event(1),
        work: 1,
        results: 1,
        projection: 1,
        sizes: Vec::new(),
    });
    let PreflightOutcome::Ready(token) = preflight else {
        panic!("retry after skipped commit should preflight");
    };

    let AdmissionResult::Granted(grant) = cursor.commit(token) else {
        panic!("commit should account W/R/P after the caller's route stage");
    };
    assert_eq!(grant.paid.consumed(LimitKind::WorkUnits), Some(1));
    assert_eq!(grant.paid.consumed(LimitKind::ResultUnits), Some(1));
    assert_eq!(grant.paid.consumed(LimitKind::ProjectionBytes), Some(1));
}

#[test]
fn commit_rejects_foreign_or_stale_tokens_and_rechecks_cancellation() {
    let request = || GrantRequest {
        event: event(0),
        next_pending: event(1),
        work: 1,
        results: 0,
        projection: 0,
        sizes: Vec::new(),
    };
    let mut source = SelectedAccount::select(PolicySelection::V2, limits(2), event(0))
        .expect("valid initial descriptor");
    let mut foreign = SelectedAccount::select(PolicySelection::V2, limits(2), event(0))
        .expect("valid initial descriptor");
    let token = match source.cursor().preflight(request()) {
        PreflightOutcome::Ready(token) => token,
        PreflightOutcome::Stopped(_) => panic!("preflight expected"),
    };
    assert!(matches!(
        foreign.cursor().commit(token),
        AdmissionResult::Invalid(InvalidRequest::AccountMismatch)
    ));
    assert_eq!(
        foreign.cursor().snapshot().consumed(LimitKind::WorkUnits),
        Some(0)
    );

    let mut stale = SelectedAccount::select(PolicySelection::V2, limits(2), event(0))
        .expect("valid initial descriptor");
    let mut cursor = stale.cursor();
    let token_a = match cursor.preflight(request()) {
        PreflightOutcome::Ready(token) => token,
        PreflightOutcome::Stopped(_) => panic!("first preflight expected"),
    };
    let token_b = match cursor.preflight(request()) {
        PreflightOutcome::Ready(token) => token,
        PreflightOutcome::Stopped(_) => panic!("second preflight expected"),
    };
    assert!(matches!(
        cursor.commit(token_b),
        AdmissionResult::Granted(_)
    ));
    assert!(matches!(
        cursor.commit(token_a),
        AdmissionResult::Invalid(InvalidRequest::SnapshotMismatch)
    ));

    let cancel = Cancel::new();
    let mut cancelled = SelectedAccount::select(PolicySelection::V2, limits(2), event(0))
        .expect("valid initial descriptor")
        .with_cancel(cancel.clone());
    let mut cursor = cancelled.cursor();
    let token = match cursor.preflight(request()) {
        PreflightOutcome::Ready(token) => token,
        PreflightOutcome::Stopped(_) => panic!("preflight expected before cancellation"),
    };
    cancel.cancel(CancelCause::Deadline);
    let AdmissionResult::Cancelled(status) = cursor.commit(token) else {
        panic!("commit must observe cancellation raised after preflight");
    };
    assert_eq!(status.cause, CancelCause::Deadline);
    assert_eq!(status.paid.consumed(LimitKind::WorkUnits), Some(0));
    assert_eq!(
        cursor
            .observe_cancellation()
            .unwrap()
            .pending
            .stream_ordinal,
        0
    );
}

#[test]
fn commit_rejects_token_after_account_is_replaced_in_place() {
    let mut account = SelectedAccount::select(PolicySelection::V2, limits(2), event(0))
        .expect("valid initial descriptor");
    let token = match account.cursor().preflight(GrantRequest {
        event: event(0),
        next_pending: event(1),
        work: 0,
        results: 0,
        projection: 0,
        sizes: vec![filament_exact::accounting_v2::SizeIncrement {
            kind: LimitKind::IntegerBits,
            amount: 1,
        }],
    }) {
        PreflightOutcome::Ready(token) => token,
        PreflightOutcome::Stopped(_) => panic!("preflight expected"),
    };

    let mut tighter_limits = limits(2);
    tighter_limits.integer_bits = 0;
    let replacement = SelectedAccount::select(PolicySelection::V2, tighter_limits, event(0))
        .expect("valid replacement account");
    let _old = core::mem::replace(&mut account, replacement);

    assert!(matches!(
        account.cursor().commit(token),
        AdmissionResult::Invalid(InvalidRequest::AccountMismatch)
    ));
    assert_eq!(
        account.cursor().snapshot().consumed(LimitKind::IntegerBits),
        Some(0)
    );
}
