// SPDX-License-Identifier: AGPL-3.0-or-later
//! Shared-work tests using the real meter transitions.
use ix_trace_rs::trace;

use super::*;

fn limits(work_units: u64) -> ScalarLimits {
    ScalarLimits {
        integer_bits: 8,
        decimal_digits: 8,
        scale_expansion: 8,
        text_input_bytes: 8,
        text_scalars: 8,
        normalized_scalars: 8,
        unit_edges: 8,
        value_occurrences: 8,
        work_units,
        result_units: 1,
        projection_bytes: 1,
    }
}

fn candidate(work: u64) -> Charge {
    Charge::new(ChargePoint::ModelCandidate).work(Integer::from(work))
}

/// Trace: FR-359-AC-13
#[trace("FR-359-AC-13")]
#[test]
fn separate_meters_share_original_bound_across_clone_and_drop() {
    let scope = WorkScope::new(limits(5));
    assert_eq!(scope, scope.clone());
    assert_ne!(scope, WorkScope::new(limits(5)));
    let mut first = scope.meter();
    first.charge(candidate(3)).unwrap();
    let mut second = scope.clone().meter();
    let refusal = second.charge(candidate(3)).unwrap_err();
    assert_eq!(
        refusal,
        Incomplete {
            limit_kind: LimitKind::WorkUnits,
            limit: 5,
            consumed: 3,
            next_charge: Integer::from(3_u64),
            charge_point: ChargePoint::ModelCandidate,
        }
    );
    let mut cloned = first.clone();
    drop(first);
    cloned.charge(candidate(2)).unwrap();
    drop(cloned);
    assert_eq!(scope.meter().charge(candidate(1)).unwrap_err().consumed, 5);
    assert_eq!(second.consumed(LimitKind::WorkUnits), 5);
    assert_eq!(scope.consumed_work(), 5);
    assert_eq!(scope, scope.clone());
    assert_ne!(scope, WorkScope::new(limits(5)));
}

/// Trace: FR-359-AC-14
#[trace("FR-359-AC-14")]
#[test]
fn plan_reserves_shared_remainder_but_commits_one() {
    for native in [false, true] {
        let scope = WorkScope::new(limits(5));
        scope.meter().charge(candidate(2)).unwrap();
        let mut plan = scope.meter();
        plan.enable_charge_accounting();
        let run = |meter: &mut Meter| {
            if native {
                meter.charge_plan_one_pair()
            } else {
                meter.charge_plan(&Integer::one())
            }
        };
        run(&mut plan).unwrap();
        assert_eq!(scope.consumed_work(), 3);
        assert_eq!(
            plan.take_charge_accounting()
                .unwrap()
                .amount(LimitKind::WorkUnits),
            1
        );
        let refusal = run(&mut plan).unwrap_err();
        assert_eq!(refusal.limit, 5);
        assert_eq!(refusal.consumed, 3);
        assert_eq!(refusal.next_charge, Integer::from(3_u64));
        assert_eq!(refusal.charge_point, ChargePoint::EqualityPlan);
        assert_eq!(scope.consumed_work(), 3);
    }
}

/// Trace: FR-359-AC-15
#[trace("FR-359-AC-15")]
#[test]
fn local_size_and_later_result_denials_roll_back_shared_work() {
    for general in [false, true] {
        let scope = WorkScope::new(limits(8));
        let mut meter = scope.meter();
        meter
            .charge(candidate(2).size(LimitKind::IntegerBits, 4).results(1))
            .unwrap();
        let request = |bits| {
            let charge = candidate(2).size(LimitKind::IntegerBits, bits).results(1);
            if general {
                charge
                    .size(LimitKind::TextScalars, 2)
                    .size(LimitKind::UnitEdges, 2)
            } else {
                charge
            }
        };
        assert_eq!(
            meter.charge(request(9)).unwrap_err().limit_kind,
            LimitKind::IntegerBits
        );
        assert_eq!(
            meter.charge(request(8)).unwrap_err().limit_kind,
            LimitKind::ResultUnits
        );
        assert_eq!(scope.consumed_work(), 2);
        assert_eq!(meter.consumed(LimitKind::IntegerBits), 4);
        assert_eq!(meter.admission_count(), 1);
        let mut fresh = scope.meter();
        assert_eq!(fresh.consumed(LimitKind::IntegerBits), 0);
        assert_eq!(fresh.consumed(LimitKind::ResultUnits), 0);
        fresh.charge(candidate(2).results(1)).unwrap();
        assert_eq!(scope.consumed_work(), 4);
    }
}

/// Trace: FR-359-AC-16
#[trace("FR-359-AC-16")]
#[test]
fn exact_oversized_work_and_results_preserve_prefix_and_priority() {
    let scope = WorkScope::new(limits(u64::MAX));
    scope.meter().charge(candidate(u64::MAX - 1)).unwrap();
    let huge = Integer::from(u64::MAX).add(&Integer::one());
    let mut meter = scope.meter();
    let refusal = meter
        .charge(candidate(0).work(huge.clone()).exact_results(huge.clone()))
        .unwrap_err();
    assert_eq!(refusal.limit_kind, LimitKind::WorkUnits);
    assert_eq!(refusal.limit, u64::MAX);
    assert_eq!(refusal.consumed, u64::MAX - 1);
    assert_eq!(refusal.next_charge, huge);
    assert_eq!(
        meter
            .charge(candidate(1).exact_results(huge.clone()))
            .unwrap_err()
            .limit_kind,
        LimitKind::ResultUnits
    );
    assert_eq!(scope.consumed_work(), u64::MAX - 1);
    meter.charge(candidate(1)).unwrap();
    assert_eq!(meter.charge(candidate(1)).unwrap_err().consumed, u64::MAX);
}

/// Trace: FR-359-AC-17
#[trace("FR-359-AC-17")]
#[test]
fn cancellation_observer_can_read_scope_and_denials_do_not_spend_work() {
    let scope = WorkScope::new(limits(6));
    scope.meter().charge(candidate(2)).unwrap();
    let observed = scope.clone();
    let cancel = Cancel::observing(move || {
        assert_eq!(observed.consumed_work(), 2);
    });
    cancel.cancel(crate::CancelCause::Deadline);
    let mut meter = scope
        .meter()
        .with_cancel(cancel.clone())
        .with_injected_denial(InjectedDenial {
            point: ChargePoint::ModelCandidate,
            occurrence: NonZeroU64::new(1).unwrap(),
        });
    let cancelled = meter.charge(candidate(3)).unwrap_err();
    assert_eq!((cancelled.limit, cancelled.consumed), (2, 2));
    assert_eq!(cancelled.next_charge, Integer::from(3_u64));
    assert_eq!(cancel.tripped(), Some(crate::CancelCause::Deadline));
    let live = Cancel::new();
    let mut meter = meter.with_cancel(live.clone());
    let injected = meter.charge(candidate(3)).unwrap_err();
    assert_eq!((injected.limit, injected.consumed), (2, 2));
    assert_eq!(live.tripped(), None);
    assert_eq!(scope.consumed_work(), 2);
    meter.charge(candidate(3)).unwrap();
    assert_eq!(scope.consumed_work(), 5);
}

/// Trace: FR-359-AC-18
#[trace("FR-359-AC-18")]
#[test]
fn interval_capture_counts_only_this_meters_increments() {
    let scope = WorkScope::new(limits(10));
    let mut meter = scope.meter();
    meter.enable_charge_accounting();
    meter.enable_charge_capture(2, 0);
    meter.charge(candidate(2)).unwrap();
    scope.meter().charge(candidate(4)).unwrap();
    meter.charge(candidate(3)).unwrap();
    let amounts = meter.take_charge_accounting().unwrap();
    assert_eq!(amounts.amount(LimitKind::WorkUnits), 5);
    assert_eq!(scope.consumed_work(), 9);
    let capture = meter.take_charge_capture().unwrap().unwrap();
    assert_eq!(capture.events().len(), 2);
    assert_eq!(capture.events()[0].work_units, Integer::from(2_u64));
    assert_eq!(capture.events()[1].work_units, Integer::from(3_u64));
    assert!(capture
        .events()
        .iter()
        .all(|event| event.admission == ChargeAdmission::Admitted));
}

/// Trace: FR-359-AC-19
#[trace("FR-359-AC-19")]
#[test]
fn unscoped_clones_remain_independent_and_value_equal() {
    let mut meter = Meter::new(limits(3));
    meter.charge(candidate(2)).unwrap();
    let mut cloned = meter.clone();
    assert_eq!(cloned, meter);
    cloned.charge(candidate(1)).unwrap();
    assert_eq!(meter.consumed(LimitKind::WorkUnits), 2);
    assert_eq!(cloned.consumed(LimitKind::WorkUnits), 3);
    assert_eq!(Meter::new(limits(3)).consumed(LimitKind::WorkUnits), 0);
}

/// Trace: FR-359-AC-18
#[trace("FR-359-AC-18")]
#[test]
fn concurrent_meters_cannot_overdraw_one_entitlement() {
    fn assert_sync<T: Send + Sync>() {}
    assert_sync::<WorkScope>();
    assert_sync::<Meter>();
    let scope = WorkScope::new(limits(3));
    let barrier = Arc::new(std::sync::Barrier::new(2));
    let mut workers = Vec::new();
    for _ in 0..2 {
        let scope = scope.clone();
        let barrier = barrier.clone();
        workers.push(std::thread::spawn(move || {
            let mut meter = scope.meter();
            barrier.wait();
            meter.charge(candidate(2))
        }));
    }
    let outcomes: Vec<_> = workers
        .into_iter()
        .map(|worker| worker.join().unwrap())
        .collect();
    assert_eq!(outcomes.iter().filter(|result| result.is_ok()).count(), 1);
    let refusal = outcomes.into_iter().find_map(Result::err).unwrap();
    assert_eq!((refusal.limit, refusal.consumed), (3, 2));
    assert_eq!(refusal.next_charge, Integer::from(2_u64));
    assert_eq!(scope.consumed_work(), 2);
}

/// Trace: FR-359-AC-20
#[trace("FR-359-AC-20")]
#[test]
fn ordered_scope_tickets_preserve_logical_work_entitlement() {
    let scope = WorkScope::new(limits(5));
    let batch = scope.ordered_batch(2);
    let mut first = batch.ticket(0);
    let mut second = batch.ticket(1);

    assert!(matches!(
        second.try_enter(),
        Err(WorkScopeTicketError::Pending)
    ));
    {
        let _turn = first.try_enter().expect("first logical ticket enters");
        scope.meter().charge(candidate(3)).unwrap();
    }
    {
        let _turn = second.try_enter().expect("second ticket follows first");
        let refusal = scope.meter().charge(candidate(3)).unwrap_err();
        assert_eq!(
            refusal,
            Incomplete {
                limit_kind: LimitKind::WorkUnits,
                limit: 5,
                consumed: 3,
                next_charge: Integer::from(3_u64),
                charge_point: ChargePoint::ModelCandidate,
            }
        );
    }
    assert_eq!(scope.consumed_work(), 3);
    assert!(matches!(
        second.try_enter(),
        Err(WorkScopeTicketError::Passed)
    ));
}

/// Trace: FR-359-AC-20
#[trace("FR-359-AC-20")]
#[test]
fn ordered_admission_turns_release_each_charge_without_finishing_the_ticket() {
    let scope = WorkScope::new(limits(5));
    let batch = scope.ordered_batch(2);
    let first = batch.ticket(0);
    let mut second = batch.ticket(1);
    let first_admission = first.admission();
    let second_admission = second.admission();

    {
        let _turn = first_admission.try_enter().expect("first charge enters");
        scope.meter().charge(candidate(2)).unwrap();
    }
    assert!(matches!(
        second_admission.try_enter(),
        Err(WorkScopeTicketError::Pending)
    ));
    {
        let _turn = first_admission
            .try_enter()
            .expect("same ticket admits another charge");
        scope.meter().charge(candidate(2)).unwrap();
    }
    drop(first);
    let _turn = second
        .try_enter()
        .expect("later ticket enters after the first ticket completes");
    assert_eq!(scope.consumed_work(), 4);
}

/// Trace: FR-359-AC-20
#[trace("FR-359-AC-20")]
#[test]
fn ordered_admission_ticket_drop_during_charge_advances_after_release() {
    let scope = WorkScope::new(limits(5));
    let batch = scope.ordered_batch(2);
    let first = batch.ticket(0);
    let mut second = batch.ticket(1);
    let admission = first.admission();
    let turn = admission.try_enter().expect("first charge enters");

    drop(first);
    assert!(matches!(
        second.try_enter(),
        Err(WorkScopeTicketError::Pending)
    ));
    drop(turn);

    let _turn = second
        .try_enter()
        .expect("later ticket enters when the admitted charge releases");
}

/// Trace: FR-359-AC-20
#[trace("FR-359-AC-20")]
#[test]
fn ordered_admission_cancelled_batch_refuses_new_turns() {
    let scope = WorkScope::new(limits(5));
    let batch = scope.ordered_batch(2);
    let mut ticket = batch.ticket(0);
    let admission = ticket.admission();

    batch.cancel();

    assert_eq!(
        admission.try_enter().err(),
        Some(WorkScopeTicketError::Cancelled)
    );
    assert_eq!(
        ticket.try_enter().err(),
        Some(WorkScopeTicketError::Cancelled)
    );
}

/// Trace: FR-359-AC-20
#[trace("FR-359-AC-20")]
#[test]
fn ordered_batch_cancellation_racing_admission_keeps_the_cancelled_state() {
    for _ in 0..512 {
        let scope = WorkScope::new(limits(5));
        let batch = scope.ordered_batch(1);
        let ticket = batch.ticket(0);
        let admission = ticket.admission();
        let start = std::sync::Arc::new(std::sync::Barrier::new(3));

        let cancel_start = std::sync::Arc::clone(&start);
        let cancel = std::thread::spawn(move || {
            cancel_start.wait();
            batch.cancel();
        });
        let admission_start = std::sync::Arc::clone(&start);
        let attempt_admission = admission.clone();
        let attempt = std::thread::spawn(move || {
            admission_start.wait();
            attempt_admission.try_enter()
        });

        start.wait();
        cancel.join().expect("batch cancellation completes");

        match attempt.join().expect("racing admission completes") {
            Ok(turn) => {
                assert!(
                    admission.ordered.state.lock().active,
                    "a successful overlapping admission must own the active state"
                );
                assert_eq!(
                    admission.try_enter().err(),
                    Some(WorkScopeTicketError::Cancelled),
                    "a fresh admission after cancellation returns must be refused"
                );
                drop(turn);
            }
            Err(error) => assert_eq!(error, WorkScopeTicketError::Cancelled),
        }
    }
}

/// Trace: FR-359-AC-20
#[trace("FR-359-AC-20")]
#[test]
fn dropping_an_unused_ordered_ticket_advances_the_contiguous_prefix() {
    let scope = WorkScope::new(limits(5));
    let batch = scope.ordered_batch(2);
    let first = batch.ticket(0);
    let mut second = batch.ticket(1);
    drop(first);

    let _turn = second
        .try_enter()
        .expect("dropping an unstarted ticket skips its sequence");
}

/// Trace: FR-359-AC-20
#[trace("FR-359-AC-20")]
#[test]
fn dropping_duplicate_active_ticket_does_not_advance_or_stall_the_batch() {
    let scope = WorkScope::new(limits(5));
    let batch = scope.ordered_batch(2);
    let mut first = batch.ticket(0);
    let duplicate = batch.ticket(0);
    let mut second = batch.ticket(1);

    let first_turn = first.try_enter().expect("first ticket enters");
    drop(duplicate);
    assert!(matches!(
        second.try_enter(),
        Err(WorkScopeTicketError::Pending)
    ));

    drop(first_turn);
    let _second_turn = second
        .try_enter()
        .expect("later ticket enters after the active turn finishes");
}

/// Trace: FR-359-AC-15
#[trace("FR-359-AC-15")]
#[test]
fn equality_plan_result_denial_does_not_commit_reservation_or_size() {
    for native in [false, true] {
        let scope = WorkScope::new(ScalarLimits {
            result_units: 0,
            ..limits(6)
        });
        scope.meter().charge(candidate(2)).unwrap();
        let mut meter = scope.meter();
        let result = if native {
            meter.charge_plan_one_pair()
        } else {
            meter.charge_plan(&Integer::one())
        };
        let refusal = result.unwrap_err();
        assert_eq!(refusal.limit_kind, LimitKind::ResultUnits);
        assert_eq!((refusal.limit, refusal.consumed), (0, 0));
        assert_eq!(scope.consumed_work(), 2);
        assert_eq!(meter.consumed(LimitKind::ValueOccurrences), 0);
        assert_eq!(meter.admission_count(), 0);
    }
}

#[trace("FR-359-AC-23")]
#[test]
fn narrowed_scope_preserves_the_callers_absolute_prefix() {
    for general in [false, true] {
        let parent = WorkScope::new(limits(100));
        let mut original_worker = parent.meter();
        original_worker.charge(candidate(40)).unwrap();
        let child = parent.narrow(limits(60));
        let sibling = parent.narrow(limits(60));
        assert_eq!(child, parent);
        assert_eq!(child, child.clone());
        assert_eq!(child.consumed_work(), 40);
        original_worker.charge(candidate(5)).unwrap();
        child.meter().charge(candidate(5)).unwrap();
        sibling.meter().charge(candidate(5)).unwrap();
        let mut meter = child.clone().meter();
        meter.charge(candidate(5)).unwrap();
        let mut cloned = meter.clone();
        drop(meter);
        assert_eq!(parent.consumed_work(), 60);
        let mut charge = Charge::new(ChargePoint::FunctionCall)
            .work(Integer::from(3_u64))
            .size(LimitKind::IntegerBits, 4)
            .results(1);
        if general {
            charge = charge
                .size(LimitKind::TextScalars, 2)
                .size(LimitKind::UnitEdges, 2);
        }
        let before = cloned.clone();
        assert_eq!(
            cloned.charge(charge).unwrap_err(),
            Incomplete {
                limit_kind: LimitKind::WorkUnits,
                limit: 60,
                consumed: 60,
                next_charge: Integer::from(3_u64),
                charge_point: ChargePoint::FunctionCall,
            }
        );
        assert_eq!(cloned, before);
        assert_eq!(sibling.consumed_work(), 60);
        assert_eq!(original_worker.limits().work_units, 100);
        original_worker.charge(candidate(1)).unwrap();
        assert_eq!(child.consumed_work(), 61);
    }
}

#[trace("FR-359-AC-23")]
#[test]
fn narrowing_intersects_every_scalar_ceiling_and_cannot_widen() {
    let parent_limits = ScalarLimits {
        integer_bits: 1,
        decimal_digits: 3,
        scale_expansion: 5,
        text_input_bytes: 7,
        text_scalars: 9,
        normalized_scalars: 11,
        unit_edges: 13,
        value_occurrences: 15,
        work_units: 17,
        result_units: 19,
        projection_bytes: 21,
    };
    let requested = ScalarLimits {
        integer_bits: 2,
        decimal_digits: 2,
        scale_expansion: 6,
        text_input_bytes: 6,
        text_scalars: 10,
        normalized_scalars: 10,
        unit_edges: 14,
        value_occurrences: 14,
        work_units: 18,
        result_units: 18,
        projection_bytes: 20,
    };
    let expected = ScalarLimits {
        integer_bits: 1,
        decimal_digits: 2,
        scale_expansion: 5,
        text_input_bytes: 6,
        text_scalars: 9,
        normalized_scalars: 10,
        unit_edges: 13,
        value_occurrences: 14,
        work_units: 17,
        result_units: 18,
        projection_bytes: 20,
    };
    let parent = WorkScope::new(parent_limits);
    let child = parent.narrow(requested);
    assert_eq!(*child.meter().limits(), expected);
    assert_eq!(*child.narrow(parent_limits).meter().limits(), expected);
    assert_eq!(*parent.meter().limits(), parent_limits);
    let zero = ScalarLimits {
        integer_bits: 0,
        decimal_digits: 0,
        scale_expansion: 0,
        text_input_bytes: 0,
        text_scalars: 0,
        normalized_scalars: 0,
        unit_edges: 0,
        value_occurrences: 0,
        work_units: 0,
        result_units: 0,
        projection_bytes: 0,
    };
    assert_eq!(
        *child.narrow(zero).narrow(parent_limits).meter().limits(),
        zero
    );
}

#[trace("FR-359-AC-23")]
#[test]
fn narrowing_below_admitted_work_preserves_prefix_and_denies_zero() {
    let parent = WorkScope::new(limits(100));
    parent.meter().charge(candidate(40)).unwrap();
    let mut meter = parent.narrow(limits(30)).meter();
    assert_eq!(meter.consumed(LimitKind::WorkUnits), 40);
    assert_eq!(meter.consumed(LimitKind::ResultUnits), 0);
    let before = meter.clone();
    let refusal = meter.charge(candidate(0)).unwrap_err();
    assert_eq!((refusal.limit, refusal.consumed), (30, 40));
    assert_eq!(refusal.next_charge, Integer::zero());
    assert_eq!(meter, before);
    assert_eq!(parent.consumed_work(), 40);
}

#[trace("FR-359-AC-23")]
#[test]
fn narrowed_equality_plans_reserve_effective_remainder_atomically() {
    for native in [false, true] {
        let parent = WorkScope::new(limits(100));
        parent.meter().charge(candidate(40)).unwrap();
        let mut meter = parent.narrow(limits(44)).meter();
        let run = |meter: &mut Meter| {
            if native {
                meter.charge_plan_one_pair()
            } else {
                meter.charge_plan(&Integer::one())
            }
        };
        run(&mut meter).unwrap();
        run(&mut meter).unwrap();
        assert_eq!(parent.consumed_work(), 42);
        let before = meter.clone();
        let refusal = run(&mut meter).unwrap_err();
        assert_eq!(refusal.limit_kind, LimitKind::WorkUnits);
        assert_eq!((refusal.limit, refusal.consumed), (44, 42));
        assert_eq!(refusal.next_charge, Integer::from(3_u64));
        assert_eq!(refusal.charge_point, ChargePoint::EqualityPlan);
        assert_eq!(meter, before);
        let mut no_results = parent
            .narrow(ScalarLimits {
                result_units: 0,
                ..limits(100)
            })
            .meter();
        let before = no_results.clone();
        assert_eq!(
            run(&mut no_results).unwrap_err().limit_kind,
            LimitKind::ResultUnits
        );
        assert_eq!(no_results, before);
        assert_eq!(parent.consumed_work(), 42);
    }
}

#[trace("FR-359-AC-23")]
#[test]
fn narrowed_cancellation_observer_precedes_injection_and_bound_denial() {
    let parent = WorkScope::new(limits(100));
    parent.meter().charge(candidate(40)).unwrap();
    let child = parent.narrow(limits(30));
    let observed = child.clone();
    let cancel = Cancel::observing(move || assert_eq!(observed.consumed_work(), 40));
    cancel.cancel(crate::CancelCause::Deadline);
    let mut meter = child
        .meter()
        .with_cancel(cancel.clone())
        .with_injected_denial(InjectedDenial {
            point: ChargePoint::ModelCandidate,
            occurrence: NonZeroU64::new(1).unwrap(),
        });
    let refusal = meter.charge(candidate(1)).unwrap_err();
    assert_eq!((refusal.limit, refusal.consumed), (40, 40));
    assert_eq!(cancel.tripped(), Some(crate::CancelCause::Deadline));
    let live = Cancel::new();
    meter = meter.with_cancel(live.clone());
    let refusal = meter.charge(candidate(1)).unwrap_err();
    assert_eq!((refusal.limit, refusal.consumed), (40, 40));
    assert_eq!(live.tripped(), None);
    let before = meter.clone();
    let refusal = meter.charge(candidate(1)).unwrap_err();
    assert_eq!((refusal.limit, refusal.consumed), (30, 40));
    assert_eq!(meter, before);
    assert_eq!(parent.consumed_work(), 40);
}

#[trace("FR-359-AC-23")]
#[test]
fn concurrent_parent_and_narrowed_meters_charge_one_owner() {
    let parent = WorkScope::new(limits(100));
    parent.meter().charge(candidate(59)).unwrap();
    let child = parent.narrow(limits(60));
    let start = Arc::new(std::sync::Barrier::new(2));
    let worker_start = Arc::clone(&start);
    let mut original = parent.meter();
    let worker = std::thread::spawn(move || {
        worker_start.wait();
        original.charge(candidate(1)).unwrap();
    });
    let mut meter = child.meter();
    start.wait();
    let result = meter.charge(candidate(1));
    worker.join().unwrap();
    match result {
        Ok(()) => assert_eq!(parent.consumed_work(), 61),
        Err(refusal) => {
            assert_eq!((refusal.limit, refusal.consumed), (60, 60));
            assert_eq!(refusal.next_charge, Integer::one());
            assert_eq!(parent.consumed_work(), 60);
            assert_eq!(meter.admission_count(), 0);
        }
    }
    assert_eq!(child.consumed_work(), parent.consumed_work());
}
