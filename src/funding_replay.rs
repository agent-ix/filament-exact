// SPDX-License-Identifier: AGPL-3.0-or-later
//! Replay helpers that test one step-order rule (FR-419) over any owner.
//!
//! The helpers know nothing about this crate's request type: the caller's
//! event type `Ev` and error type `Er` are generic. An owner under test runs
//! inside a closure that receives a gate; the owner calls the gate before each
//! native action and the helper permits or denies it. Enable the
//! `funding-replay` feature in a dev-dependency; it does not imply
//! `test-support`, so the Meter fast path is unchanged.
//!
//! These functions panic on a violation, as test assertions do.

use alloc::vec::Vec;
use core::fmt::Debug;

/// The gate an owner calls with each event. A denial carries the event index.
pub type Gate<'a, Ev> = dyn FnMut(Ev) -> Result<(), usize> + 'a;

/// The events and the outcome of one run.
#[derive(Debug)]
pub struct Recording<Ev, T, Er> {
    /// Every event the owner sent to the gate, in order.
    pub events: Vec<Ev>,
    /// The owner's result.
    pub outcome: Result<T, Er>,
}

/// Run `owner` with every event permitted and record the trace.
pub fn record_all_permit<Ev: Clone, T, Er>(
    mut owner: impl FnMut(&mut Gate<'_, Ev>) -> Result<T, Er>,
) -> Recording<Ev, T, Er> {
    let mut events = Vec::new();
    let outcome = owner(&mut |event| {
        events.push(event);
        Ok(())
    });
    Recording { events, outcome }
}

/// Deny each event index in turn and assert the original error returns.
///
/// For denied index `i` the owner must return `expected_error(i)`, send no
/// event after `i`, and send exactly the all-permit events up to and including
/// `i`. Returns the all-permit recording, which must have succeeded.
pub fn assert_deny_each<Ev, T, Er>(
    mut owner: impl FnMut(&mut Gate<'_, Ev>) -> Result<T, Er>,
    expected_error: impl Fn(usize) -> Er,
) -> Recording<Ev, T, Er>
where
    Ev: Clone + PartialEq + Debug,
    T: Debug,
    Er: PartialEq + Debug,
{
    let all = record_all_permit(&mut owner);
    assert!(
        all.outcome.is_ok(),
        "the all-permit run must succeed: {:?}",
        all.outcome.as_ref().err()
    );
    for denied in 0..all.events.len() {
        let mut seen = Vec::new();
        let outcome = owner(&mut |event| {
            let at = seen.len();
            seen.push(event);
            if at == denied {
                Err(at)
            } else {
                Ok(())
            }
        });
        assert_eq!(
            outcome.as_ref().err(),
            Some(&expected_error(denied)),
            "denying event {denied} must return the original error"
        );
        assert_eq!(
            seen,
            all.events[..=denied],
            "denying event {denied} must stop the trace there, equal to the all-permit prefix"
        );
    }
    all
}

/// Sweep zero, `total - 1`, `total` and `total + 1`.
///
/// `total` is the measured all-permit usage in the caller's own unit.
/// `run(limit)` executes the owner under that limit. Limits below `total`
/// must return an error `is_denied` accepts; limits at or above it must
/// succeed with `expected`.
pub fn assert_limit_sweep<T, Er>(
    total: u64,
    mut run: impl FnMut(u64) -> Result<T, Er>,
    is_denied: impl Fn(&Er) -> bool,
    expected: &T,
) where
    T: PartialEq + Debug,
    Er: Debug,
{
    // A zero total has no limit below it.
    let below = [0, total.saturating_sub(1)];
    for limit in below.into_iter().filter(|limit| *limit < total) {
        match run(limit) {
            Err(error) if is_denied(&error) => {}
            other => panic!("limit {limit} below measured total {total}: {other:?}"),
        }
    }
    for limit in [total, total.saturating_add(1)] {
        match run(limit) {
            Ok(value) => assert_eq!(&value, expected, "limit {limit}"),
            Err(error) => panic!("limit {limit} at or above measured total {total}: {error:?}"),
        }
    }
}

/// What one event or native action is, for the step-order check.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum StepClass {
    /// Caller admission of a real traversal, iteration or copy step.
    Work,
    /// Caller admission of the actual newly initialized length.
    Retain,
    /// Caller admission of the full next physical block.
    Capacity,
    /// The native allocation itself.
    Allocate,
    /// The native initialization or copy itself.
    Write,
    /// An owner's step boundary. Work, Retain and Capacity admitted before it
    /// do not count for a later step. An owner emits it at every step boundary
    /// that follows an allocation with no Retain (a moved value) or that
    /// leaves Work, Retain or Capacity pending because the step does not
    /// write (a worklist pop). Without it the next step inherits them: a write
    /// after a moved-value allocation is rejected. A step that ends at a write,
    /// or at an allocation that had a Retain, needs none.
    StepEnd,
}

/// A step-order violation at one trace index.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OrderViolation {
    /// Index of the offending event.
    pub index: usize,
    /// The broken rule.
    pub rule: &'static str,
}

/// Check the step-order rule over a trace without fixing one sequence.
///
/// `classify` maps an event or native action to its class, or `None` for one
/// the rule does not constrain. A trace must carry the owner's native
/// [`StepClass::Allocate`] and [`StepClass::Write`] markers, which also end a
/// step. The rule:
/// - an allocation follows a Capacity event and consumes it;
/// - a Retain never arrives while a Capacity is pending, whatever Work lies
///   between them, so Capacity before Retain (the count-pass order) fails;
/// - a write follows its Work and its Retain and ends the step;
/// - a step with Capacity and no Retain ends at its allocation, taking its
///   Work with it;
/// - a [`StepClass::StepEnd`] marker ends the step, dropping any Work, Retain
///   or Capacity not yet used by a write.
///
/// - a write after an allocation that had no Retain fails, unless a
///   [`StepClass::StepEnd`] or an allocation with a Retain comes between them
///   (the count-pass order, Capacity and allocation before the Retain they
///   serve).
///
/// A copy's Work may come before or after its allocation; only the write needs
/// it. A step with Capacity and no Retain is valid when it never writes (a moved
/// value).
pub fn check_step_order<Ev>(
    trace: &[Ev],
    classify: impl Fn(&Ev) -> Option<StepClass>,
) -> Result<(), OrderViolation> {
    let (mut work, mut retain, mut capacity) = (false, false, false);
    // The last allocation had no Retain, so it served a moved value.
    let mut unretained = false;
    for (index, event) in trace.iter().enumerate() {
        let Some(class) = classify(event) else {
            continue;
        };
        let fail = |rule| Err(OrderViolation { index, rule });
        match class {
            StepClass::Work => work = true,
            StepClass::Retain => {
                if capacity {
                    return fail("Retain must precede the Capacity it serves");
                }
                retain = true;
            }
            StepClass::Capacity => capacity = true,
            StepClass::Allocate => {
                if !capacity {
                    return fail("allocation before its Capacity event");
                }
                capacity = false;
                unretained = !retain;
                if !retain {
                    // A step with no new length never writes: it ends here and
                    // its Work does not carry into the next step.
                    work = false;
                }
            }
            StepClass::Write => {
                if unretained {
                    return fail("write after an allocation that had no Retain");
                }
                if !retain {
                    return fail("write before its Retain event");
                }
                if !work {
                    return fail("write before its Work event");
                }
                work = false;
                retain = false;
            }
            StepClass::StepEnd => {
                (work, retain, capacity) = (false, false, false);
                unretained = false;
            }
        }
    }
    Ok(())
}

/// Panic unless [`check_step_order`] accepts the trace.
pub fn assert_step_order<Ev: Debug>(trace: &[Ev], classify: impl Fn(&Ev) -> Option<StepClass>) {
    if let Err(violation) = check_step_order(trace, classify) {
        panic!("step order violated: {violation:?} in {trace:?}");
    }
}

#[cfg(test)]
mod tests {
    use ix_trace_rs::trace;

    use super::*;

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    enum Fake {
        Initialize(usize),
        Reserve(usize),
        Work,
        Allocate,
        Write,
        End,
    }

    fn class(event: &Fake) -> Option<StepClass> {
        Some(match event {
            Fake::Initialize(_) => StepClass::Retain,
            Fake::Reserve(_) => StepClass::Capacity,
            Fake::Work => StepClass::Work,
            Fake::Allocate => StepClass::Allocate,
            Fake::Write => StepClass::Write,
            Fake::End => StepClass::StepEnd,
        })
    }

    #[trace("FR-419-AC-3")]
    #[test]
    fn a_copys_work_may_precede_or_follow_its_allocation() {
        let (init, reserve) = (Fake::Initialize(4), Fake::Reserve(4));
        // Work after the allocation (copy_text_controlled), before the Retain
        // (prepare_push), between Retain and Capacity (render append), and
        // before the allocation.
        for trace in [
            [init, reserve, Fake::Allocate, Fake::Work, Fake::Write],
            [Fake::Work, init, reserve, Fake::Allocate, Fake::Write],
            [init, Fake::Work, reserve, Fake::Allocate, Fake::Write],
            [init, reserve, Fake::Work, Fake::Allocate, Fake::Write],
        ] {
            assert_eq!(check_step_order(&trace, class), Ok(()), "{trace:?}");
        }
    }

    #[trace("FR-419-AC-8")]
    #[test]
    fn named_owner_trace_shapes_pass_the_step_order_check() {
        let (init, reserve) = (Fake::Initialize(4), Fake::Reserve(4));
        // Exact render append that reallocates: Initialize, realloc Work,
        // Reserve, allocate, Work, write; then a pop; then an append in
        // spare capacity.
        let render = [
            init,
            Fake::Work,
            reserve,
            Fake::Allocate,
            Fake::Work,
            Fake::Write,
            Fake::Work,
            Fake::End,
            init,
            Fake::Work,
            Fake::Write,
        ];
        assert_eq!(check_step_order(&render, class), Ok(()));
        // Exact prepare_push on a full vector, then a push with room.
        let push = [
            Fake::Work,
            init,
            Fake::Work,
            reserve,
            Fake::Allocate,
            Fake::Write,
            Fake::Work,
            init,
            Fake::Write,
        ];
        assert_eq!(check_step_order(&push, class), Ok(()));
        // Semantic-value append, as the events a caller sees: Work,
        // InitializePayload, Work{0}, Reserve. It carries no native markers.
        let append = [Fake::Work, init, Fake::Work, reserve];
        assert_eq!(check_step_order(&append, class), Ok(()));
        // An IR-shaped traversal: Work, Retain, Capacity, allocate.
        let ir = [Fake::Work, init, reserve, Fake::Allocate];
        assert_eq!(check_step_order(&ir, class), Ok(()));
        // Boxed and a vector() step that allocates and never writes, each
        // followed by a full conforming step once the owner marks its end.
        let boxed_then_copy = [
            Fake::Work,
            reserve,
            Fake::Allocate,
            init,
            reserve,
            Fake::Allocate,
            Fake::End,
            init,
            reserve,
            Fake::Allocate,
            Fake::Work,
            Fake::Write,
        ];
        assert_eq!(check_step_order(&boxed_then_copy, class), Ok(()));
    }

    #[trace("FR-419-AC-6")]
    #[test]
    fn a_write_after_an_allocation_without_retain_fails_unless_the_step_ends() {
        // The count-pass order as an owner would run it: the block is
        // requested and allocated before the first write's Retain.
        let count_pass = [
            Fake::Reserve(64),
            Fake::Allocate,
            Fake::Work,
            Fake::Initialize(4),
            Fake::Write,
        ];
        assert!(matches!(
            check_step_order(&count_pass, class),
            Err(OrderViolation { index: 4, .. })
        ));
        // Without the step end, a write into existing capacity after a moved
        // value's allocation is rejected.
        let boxed_then_write = [
            Fake::Work,
            Fake::Reserve(8),
            Fake::Allocate,
            Fake::Work,
            Fake::Initialize(4),
            Fake::Write,
        ];
        assert!(check_step_order(&boxed_then_write, class).is_err());
        // A moved value's allocation, then a step that ends it first, passes.
        let moved_then_write = [
            Fake::Work,
            Fake::Reserve(8),
            Fake::Allocate,
            Fake::End,
            Fake::Work,
            Fake::Initialize(4),
            Fake::Write,
        ];
        assert_eq!(check_step_order(&moved_then_write, class), Ok(()));
        // So does a later allocation that has its own Retain.
        let regrown = [
            Fake::Work,
            Fake::Reserve(8),
            Fake::Allocate,
            Fake::Initialize(4),
            Fake::Reserve(8),
            Fake::Allocate,
            Fake::Work,
            Fake::Write,
        ];
        assert_eq!(check_step_order(&regrown, class), Ok(()));
    }

    #[trace("FR-419-AC-7")]
    #[test]
    fn a_retain_from_a_step_that_never_writes_does_not_carry_into_the_next() {
        // vector(): Retain, Capacity, allocate, no write. The next step has
        // its own Work and Capacity but no Retain, and writes.
        let steps = |end: Option<Fake>| {
            let mut trace = vec![Fake::Initialize(8), Fake::Reserve(8), Fake::Allocate];
            trace.extend(end);
            trace.extend([Fake::Work, Fake::Reserve(8), Fake::Allocate, Fake::Write]);
            trace
        };
        // Without a marker the old rule cannot tell the steps apart.
        assert_eq!(check_step_order(&steps(None), class), Ok(()));
        assert!(matches!(
            check_step_order(&steps(Some(Fake::End)), class),
            Err(OrderViolation { index: 7, .. })
        ));
    }

    #[trace("FR-419-AC-7")]
    #[test]
    fn work_before_a_pop_does_not_count_as_a_later_writes_work() {
        let steps = |end: Option<Fake>| {
            let mut trace = vec![Fake::Work];
            trace.extend(end);
            trace.extend([
                Fake::Initialize(1),
                Fake::Reserve(1),
                Fake::Allocate,
                Fake::Write,
            ]);
            trace
        };
        assert_eq!(check_step_order(&steps(None), class), Ok(()));
        assert!(matches!(
            check_step_order(&steps(Some(Fake::End)), class),
            Err(OrderViolation { index: 5, .. })
        ));
    }

    // Initialize, Reserve, allocate, Work, write.
    fn copy_text(gate: &mut Gate<'_, Fake>, trace: &mut Vec<Fake>) -> Result<usize, usize> {
        gate(Fake::Initialize(4))?;
        gate(Fake::Reserve(4))?;
        trace.push(Fake::Allocate);
        gate(Fake::Work)?;
        trace.push(Fake::Write);
        Ok(4)
    }

    #[trace("FR-419-AC-1")]
    #[test]
    fn denying_each_event_returns_the_original_error_at_the_all_permit_prefix() {
        let all = assert_deny_each(|gate| copy_text(gate, &mut Vec::new()), |index| index);
        assert_eq!(all.events.len(), 3);
        assert_eq!(all.outcome, Ok(4));
    }

    #[trace("FR-419-AC-1")]
    #[test]
    #[should_panic(expected = "original error")]
    fn a_converted_error_fails_the_deny_each_check() {
        assert_deny_each(
            |gate| copy_text(gate, &mut Vec::new()).map_err(|index| index + 100),
            |index| index,
        );
    }

    #[trace("FR-419-AC-1")]
    #[test]
    #[should_panic(expected = "stop the trace")]
    fn an_owner_that_continues_after_a_denial_fails_the_deny_each_check() {
        assert_deny_each(
            |gate: &mut Gate<'_, Fake>| {
                let first = gate(Fake::Work);
                gate(Fake::Work)?;
                first.map(|()| 0)
            },
            |index| index,
        );
    }

    #[trace("FR-419-AC-2")]
    #[test]
    fn the_sweep_denies_below_and_succeeds_at_and_above_the_measured_total() {
        let owner = |limit: u64| {
            let mut spent = 0_u64;
            let mut gate = |cost: u64| {
                spent += cost;
                if spent > limit {
                    Err("denied")
                } else {
                    Ok(())
                }
            };
            gate(3)?;
            gate(4)?;
            Ok::<_, &str>(7)
        };
        assert_limit_sweep(7, owner, |error| *error == "denied", &7);
        // A zero total is never below any limit.
        assert_limit_sweep(0, |_| Ok::<_, &str>(1), |_| true, &1);
    }

    #[trace("FR-419-AC-2")]
    #[test]
    #[should_panic(expected = "below measured total")]
    fn a_sweep_fails_when_the_owner_never_denies() {
        assert_limit_sweep(7, |_| Ok::<_, &str>(7), |_| true, &7);
    }

    #[trace("FR-419-AC-3")]
    #[test]
    fn conforming_owners_pass_the_step_order_check() {
        let mut copy_shaped = Vec::new();
        let all = record_all_permit(|gate| copy_text(gate, &mut copy_shaped));
        // The native actions interleave with admission events in this order.
        let trace = [
            all.events[0],
            all.events[1],
            Fake::Allocate,
            all.events[2],
            Fake::Write,
        ];
        assert_eq!(check_step_order(&trace, class), Ok(()));
        // A moved value: Work, Reserve, allocate; no Retain and no write.
        let moved = [Fake::Work, Fake::Reserve(8), Fake::Allocate];
        assert_step_order(&moved, class);
    }

    #[trace("FR-419-AC-6")]
    #[test]
    fn a_mis_ordered_owner_fails_the_step_order_check() {
        let allocate_first = [Fake::Allocate, Fake::Reserve(4), Fake::Work, Fake::Write];
        assert!(matches!(
            check_step_order(&allocate_first, class),
            Err(OrderViolation { index: 0, .. })
        ));
        let capacity_first = [Fake::Reserve(4), Fake::Initialize(4)];
        assert!(matches!(
            check_step_order(&capacity_first, class),
            Err(OrderViolation { index: 1, .. })
        ));
        let write_first = [Fake::Work, Fake::Reserve(4), Fake::Allocate, Fake::Write];
        assert!(matches!(
            check_step_order(&write_first, class),
            Err(OrderViolation { index: 3, .. })
        ));
        let no_work = [
            Fake::Initialize(1),
            Fake::Reserve(1),
            Fake::Allocate,
            Fake::Write,
        ];
        assert!(check_step_order(&no_work, class).is_err());
        // The removed count-pass order: capacity first, then work and retain.
        // A moved-value step ends at its allocation; the next step needs its own Work.
        let moved_then_write = [
            Fake::Work,
            Fake::Reserve(8),
            Fake::Allocate,
            Fake::Initialize(4),
            Fake::Reserve(4),
            Fake::Allocate,
            Fake::Write,
        ];
        assert!(matches!(
            check_step_order(&moved_then_write, class),
            Err(OrderViolation { index: 6, .. })
        ));
        let count_pass = [
            Fake::Reserve(64),
            Fake::Work,
            Fake::Initialize(4),
            Fake::Allocate,
            Fake::Write,
        ];
        assert!(matches!(
            check_step_order(&count_pass, class),
            Err(OrderViolation { index: 2, .. })
        ));
    }
}
