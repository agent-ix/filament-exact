//! Compile-time and behavior check for the hidden cross-crate v2 interface.

use filament_exact::accounting_v2::{
    Admission, AdmissionResult, EventKind, GrantRequest, PendingEvent, PendingLocus,
    RouteCounterId, RouteIncrement, POLICY_ID,
};
use filament_exact::{LimitKind, ScalarLimits};
use std::vec::Vec;

#[test]
fn cooperating_crate_can_construct_and_read_the_hidden_v2_boundary() {
    assert_eq!(POLICY_ID, "filament.value.accounting/v2");
    let counter = RouteCounterId(9);
    let pending = PendingEvent {
        kind: EventKind::RouteIncrement { counter },
        ordinal: 0,
        locus: PendingLocus::Route {
            route: 9,
            ordinal: 0,
        },
    };
    let next = PendingEvent {
        ordinal: 1,
        ..pending.clone()
    };
    let mut admission = Admission::new(
        ScalarLimits {
            integer_bits: u64::MAX,
            decimal_digits: u64::MAX,
            scale_expansion: u64::MAX,
            text_input_bytes: u64::MAX,
            text_scalars: u64::MAX,
            normalized_scalars: u64::MAX,
            unit_edges: u64::MAX,
            value_occurrences: u64::MAX,
            work_units: 1,
            result_units: u64::MAX,
            projection_bytes: u64::MAX,
        },
        pending.clone(),
    );
    let result = admission
        .grant(GrantRequest {
            event: pending,
            next: next.clone(),
            work: 1,
            results: 0,
            projection: 0,
            sizes: Vec::new(),
            routes: vec![RouteIncrement {
                counter,
                amount: 1,
                limit: 1,
            }],
        })
        .unwrap();
    let AdmissionResult::Granted(record) = result else {
        panic!("funded v2 route grant should commit");
    };
    assert_eq!(record.policy, POLICY_ID);
    assert_eq!(record.paid.consumed(LimitKind::WorkUnits), 1);
    assert_eq!(record.paid.route(counter), 1);
    let denied = admission
        .grant(GrantRequest {
            event: next.clone(),
            next: PendingEvent {
                ordinal: 2,
                ..next.clone()
            },
            work: 1,
            results: 0,
            projection: 0,
            sizes: Vec::new(),
            routes: vec![RouteIncrement {
                counter,
                amount: 1,
                limit: 1,
            }],
        })
        .unwrap();
    let AdmissionResult::Denied(denial) = denied else {
        panic!("route's next item must deny at its one-item limit");
    };
    assert_eq!(denial.event, next);
    assert_eq!(denial.paid.consumed(LimitKind::WorkUnits), 1);
    assert_eq!(denial.paid.route(counter), 1);
    assert_eq!(admission.pending(), Some(&denial.event));
}
