//! External-consumer coverage for the hidden, unpublished accounting-v2 API.

use filament_exact::accounting_v2::{
    AdmissionResult, BulkPhase, EventDescriptor, EventKind, EventLocus, GrantRequest,
    InvalidRequest, PolicySelection, SelectedAccount, POLICY_ID,
};
use filament_exact::{LimitKind, ScalarLimits};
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

#[test]
fn consumer_can_submit_a_grant_and_read_safe_paid_evidence() {
    assert_eq!(POLICY_ID, "filament.value.accounting/v2");
    let first = event(0);
    let mut account = SelectedAccount::select(PolicySelection::V2, limits(1), first.clone());
    assert_eq!(account.policy_identity(), POLICY_ID);
    let mut cursor = account.cursor();
    let granted = cursor.grant(GrantRequest {
        event: first,
        next_pending: event(1),
        work: 1,
        results: 0,
        projection: 0,
        sizes: Vec::new(),
    });
    let AdmissionResult::Granted(record) = granted else {
        panic!("grant expected");
    };
    assert_eq!(record.paid.consumed(LimitKind::WorkUnits), Some(1));
    assert_eq!(record.paid.consumed(LimitKind::LiveOccurrences), None);

    let next = event(1);
    let denied = cursor.grant(GrantRequest {
        event: next,
        next_pending: event(2),
        work: 1,
        results: 0,
        projection: 0,
        sizes: Vec::new(),
    });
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
    let mut account = SelectedAccount::select(PolicySelection::V2, limits(1), capacity.clone());
    let mut cursor = account.cursor();
    assert!(matches!(
        cursor.grant(GrantRequest {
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
    let mut account = SelectedAccount::select(PolicySelection::V2, limits(1), malformed.clone());
    let mut cursor = account.cursor();
    assert!(matches!(
        cursor.grant(GrantRequest {
            event: malformed,
            next_pending: event(1),
            work: 1,
            results: 0,
            projection: 0,
            sizes: Vec::new(),
        }),
        AdmissionResult::Invalid(InvalidRequest::PhaseBlockMismatch)
    ));
}
