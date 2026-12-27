// SPDX-License-Identifier: AGPL-3.0-or-later
//! Cancellation of a lifecycle operation.
//!
//! [`Cancel`] is a cloneable handle the caller owns. Any clone can cancel it
//! from any thread, with a [`CancelCause`]. A frontend can supply an expiry
//! test for a scoped view. The frontend owns the clock.
//!
//! Operations poll the shared handle directly at their bounded traversal points.

#[cfg(any(not(kani), test, feature = "test-support"))]
use alloc::boxed::Box;
use alloc::sync::Arc;
use core::fmt;
#[cfg(not(kani))]
use core::panic::RefUnwindSafe;
use core::sync::atomic::{AtomicU8, Ordering};

#[cfg(not(kani))]
use ix_trace_rs::implements;

/// Why a [`Cancel`] handle was cancelled.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum CancelCause {
    /// The caller asked for it.
    Requested,
    /// The frontend that owns the timer reached its deadline.
    Deadline,
}

const LIVE: u8 = 0;
const REQUESTED: u8 = 1;
const DEADLINE: u8 = 2;

impl CancelCause {
    const fn code(self) -> u8 {
        match self {
            Self::Requested => REQUESTED,
            Self::Deadline => DEADLINE,
        }
    }

    const fn from_code(code: u8) -> Option<Self> {
        match code {
            REQUESTED => Some(Self::Requested),
            DEADLINE => Some(Self::Deadline),
            _ => None,
        }
    }
}

/// A cancellation handle. Clones share one state, and two handles are equal
/// when they are clones of one another.
#[derive(Clone)]
pub struct Cancel {
    shared: Arc<Shared>,
    #[cfg(not(kani))]
    deadline: Option<Arc<ScopedDeadline>>,
}

struct Shared {
    /// The cause this handle was cancelled with, or [`LIVE`].
    state: AtomicU8,
    /// The cause a poll saw, or [`LIVE`] while none has.
    tripped: AtomicU8,
    /// Called at every [`Cancel::poll`], so a caller can watch the polls
    /// an operation makes.
    #[cfg(any(test, feature = "test-support"))]
    observer: Option<Box<dyn Fn() + Send + Sync>>,
}

#[cfg(not(kani))]
struct ScopedDeadline {
    expired: Box<dyn Fn() -> bool + Send + Sync + RefUnwindSafe>,
    enclosing: Option<Arc<Self>>,
    tripped: AtomicU8,
}

#[cfg(not(kani))]
impl ScopedDeadline {
    fn expired(&self) -> bool {
        let mut scope = Some(self);
        while let Some(current) = scope {
            if (current.expired)() {
                return true;
            }
            scope = current.enclosing.as_deref();
        }
        false
    }
}

#[cfg(not(kani))]
impl Drop for ScopedDeadline {
    fn drop(&mut self) {
        let mut enclosing = self.enclosing.take();
        while let Some(mut scope) = enclosing.and_then(Arc::into_inner) {
            enclosing = scope.enclosing.take();
        }
    }
}

impl Cancel {
    /// A live handle.
    pub fn new() -> Self {
        Self {
            shared: Arc::new(Shared {
                state: AtomicU8::new(LIVE),
                tripped: AtomicU8::new(LIVE),
                #[cfg(any(test, feature = "test-support"))]
                observer: None,
            }),
            #[cfg(not(kani))]
            deadline: None,
        }
    }

    /// Derive a read-only deadline over this handle's caller state and enclosing deadlines.
    /// `expired` belongs to the caller's clock and must stay true once its deadline passes.
    /// Polling the derived view records its own first denial. A scoped expiry leaves this
    /// handle and other views unchanged. Explicit cancellation still belongs to the same caller.
    /// The expiry test can run during polling and when reading the cause directly.
    #[cfg(not(kani))]
    #[must_use]
    #[implements("FR-383-AC-2", "FR-383-AC-3")]
    pub fn with_deadline(
        &self,
        expired: impl Fn() -> bool + Send + Sync + RefUnwindSafe + 'static,
    ) -> Self {
        Self {
            shared: Arc::clone(&self.shared),
            deadline: Some(Arc::new(ScopedDeadline {
                expired: Box::new(expired),
                enclosing: self.deadline.clone(),
                tripped: AtomicU8::new(LIVE),
            })),
        }
    }

    /// A live handle that calls `observer` at every poll made under it, before
    /// the poll reads the handle. This is intended for deterministic
    /// cancellation tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn observing(observer: impl Fn() + Send + Sync + 'static) -> Self {
        Self::with_observer(Some(Box::new(observer)))
    }

    #[cfg(any(test, feature = "test-support"))]
    fn with_observer(observer: Option<Box<dyn Fn() + Send + Sync>>) -> Self {
        Self {
            shared: Arc::new(Shared {
                state: AtomicU8::new(LIVE),
                tripped: AtomicU8::new(LIVE),
                observer,
            }),
            #[cfg(not(kani))]
            deadline: None,
        }
    }

    /// Cancel with `cause`. The first cancellation wins; a later one with
    /// another cause changes nothing.
    pub fn cancel(&self, cause: CancelCause) {
        // A lost race means a cause is already recorded, which is the one to
        // keep.
        let _ = self.shared.state.compare_exchange(
            LIVE,
            cause.code(),
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }

    /// The observed cause, caller cancellation or expired scoped deadline, if any.
    pub fn cause(&self) -> Option<CancelCause> {
        let observed = self.observed_cause();
        #[cfg(not(kani))]
        if let Some(scope) = &self.deadline {
            return observed.or_else(|| {
                let expired = scope.expired();
                self.observed_cause()
                    .or(expired.then_some(CancelCause::Deadline))
            });
        }
        observed
    }

    /// One poll: `true` when the poll must be denied because this
    /// handle is cancelled. A denial is recorded for [`Self::tripped`].
    pub fn poll(&self) -> bool {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(observer) = &self.shared.observer {
            observer();
        }
        match self.cause() {
            Some(cause) => {
                // The first denial's cause is kept, as the handle's is.
                let _ = self.denial().compare_exchange(
                    LIVE,
                    cause.code(),
                    Ordering::AcqRel,
                    Ordering::Acquire,
                );
                true
            }
            None => false,
        }
    }

    /// The cause of the cancellation a poll saw, if any poll did. A
    /// handle cancelled after the last poll of an operation is not
    /// tripped, and that operation's result stands.
    pub fn tripped(&self) -> Option<CancelCause> {
        CancelCause::from_code(self.denial().load(Ordering::Acquire))
    }

    fn denial(&self) -> &AtomicU8 {
        #[cfg(not(kani))]
        if let Some(scope) = &self.deadline {
            return &scope.tripped;
        }
        &self.shared.tripped
    }

    fn observed_cause(&self) -> Option<CancelCause> {
        let caller = CancelCause::from_code(self.shared.state.load(Ordering::Acquire));
        #[cfg(not(kani))]
        if let Some(scope) = &self.deadline {
            return CancelCause::from_code(scope.tripped.load(Ordering::Acquire)).or(caller);
        }
        caller
    }
}

impl Default for Cancel {
    fn default() -> Self {
        Self::new()
    }
}

impl PartialEq for Cancel {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.shared, &other.shared) && core::ptr::eq(self.denial(), other.denial())
    }
}

impl Eq for Cancel {}

impl fmt::Debug for Cancel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Cancel")
            .field("cause", &self.observed_cause())
            .field("tripped", &self.tripped())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::{Cancel, CancelCause};

    #[test]
    fn a_live_handle_denies_no_poll() {
        let cancel = Cancel::new();
        assert!(!cancel.poll());
        assert_eq!(cancel.tripped(), None);
    }

    #[test]
    fn the_first_cancellation_and_the_first_denial_keep_their_cause() {
        let cancel = Cancel::new();
        let other = cancel.clone();
        other.cancel(CancelCause::Deadline);
        other.cancel(CancelCause::Requested);
        assert_eq!(cancel.cause(), Some(CancelCause::Deadline));
        assert!(cancel.poll());
        assert_eq!(cancel.tripped(), Some(CancelCause::Deadline));
    }

    #[test]
    fn a_cancellation_no_poll_saw_is_not_a_trip() {
        let cancel = Cancel::new();
        cancel.cancel(CancelCause::Requested);
        assert_eq!(cancel.tripped(), None);
    }

    #[test]
    fn the_observer_sees_each_poll() {
        use alloc::sync::Arc;
        use core::sync::atomic::{AtomicU64, Ordering};
        let seen = Arc::new(AtomicU64::new(0));
        let counter = Arc::clone(&seen);
        let cancel = Cancel::observing(move || {
            counter.fetch_add(1, Ordering::Relaxed);
        });
        assert!(!cancel.poll());
        assert!(!cancel.poll());
        assert_eq!(seen.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn the_observer_can_cancel_at_the_exact_poll() {
        use alloc::sync::{Arc, Weak};
        use core::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Mutex;

        let slot = Arc::new(Mutex::new(None::<Cancel>));
        let observed_slot: Weak<Mutex<Option<Cancel>>> = Arc::downgrade(&slot);
        let polls = Arc::new(AtomicUsize::new(0));
        let observed_polls = Arc::clone(&polls);
        let cancel = Cancel::observing(move || {
            if observed_polls.fetch_add(1, Ordering::Relaxed) == 1 {
                if let Some(cancel) = observed_slot
                    .upgrade()
                    .and_then(|slot| slot.lock().ok().and_then(|guard| guard.clone()))
                {
                    cancel.cancel(CancelCause::Requested);
                }
            }
        });
        *slot.lock().expect("fresh cancellation slot") = Some(cancel.clone());

        assert!(!cancel.poll());
        assert!(cancel.poll());
        assert_eq!(polls.load(Ordering::Relaxed), 2);
        assert_eq!(cancel.tripped(), Some(CancelCause::Requested));
    }

    #[cfg(not(kani))]
    mod deadline {
        use alloc::sync::Arc;
        use core::panic::AssertUnwindSafe;
        use core::sync::atomic::{AtomicBool, Ordering};

        use ix_trace_rs::trace;

        use crate::{Bounds, Cancel, CancelCause, Stop, ValueLimits};

        #[trace("FR-383-AC-2", "FR-421-AC-2")]
        #[test]
        fn bounds_and_clones_observe_the_same_expiry_without_tripping_siblings() {
            let caller = Cancel::new();
            let expired = Arc::new(AtomicBool::new(false));
            let scoped = caller.with_deadline({
                let expired = expired.clone();
                move || expired.load(Ordering::Acquire)
            });
            let sibling = caller.with_deadline(|| false);
            let bounds = Bounds::new(
                ValueLimits {
                    integer_bits: 64,
                    decimal_digits: 64,
                    scale_expansion: 64,
                    text_input_bytes: 64,
                    text_scalars: 64,
                    normalized_scalars: 64,
                    unit_edges: 64,
                    value_occurrences: 64,
                },
                scoped.clone(),
            );
            assert_eq!(bounds.poll(), Ok(()));
            expired.store(true, Ordering::Release);
            assert_eq!(
                bounds.poll(),
                Err(Stop::Cancelled {
                    cause: CancelCause::Deadline
                })
            );
            assert_eq!(scoped, *bounds.cancel());
            assert_ne!(scoped, sibling);
            assert_eq!(scoped.tripped(), Some(CancelCause::Deadline));
            assert!(!caller.poll());
            assert_eq!(caller.tripped(), None);
            assert!(!sibling.poll());
        }

        #[trace("FR-383-AC-2")]
        #[test]
        fn nested_scopes_stop_on_either_deadline() {
            let caller = Cancel::new();
            let outer = caller.with_deadline(|| true);
            let inner = outer.with_deadline(|| false);
            assert!(inner.poll());
            assert_eq!(inner.tripped(), Some(CancelCause::Deadline));
            assert_eq!(outer.tripped(), None);

            let outer = caller.with_deadline(|| false);
            let inner = outer.with_deadline(|| true);
            assert!(inner.poll());
            assert_eq!(inner.tripped(), Some(CancelCause::Deadline));
            assert!(!outer.poll());
            assert!(!caller.poll());
        }

        #[trace("FR-383-AC-3")]
        #[test]
        fn first_observed_expiry_and_already_recorded_caller_cancellation_are_distinct() {
            let caller = Cancel::new();
            let first = caller.with_deadline(|| true);
            let second = caller.with_deadline(|| true);
            assert!(first.poll());
            caller.cancel(CancelCause::Requested);
            assert_eq!(first.cause(), Some(CancelCause::Deadline));
            assert_eq!(first.tripped(), Some(CancelCause::Deadline));
            assert!(second.poll());
            assert_eq!(second.cause(), Some(CancelCause::Requested));
            assert_eq!(second.tripped(), Some(CancelCause::Requested));
            assert_eq!(caller.tripped(), None);
        }

        #[trace("FR-383-AC-3")]
        #[test]
        fn caller_cancellation_during_the_expiry_check_wins() {
            let caller = Cancel::new();
            let requested = AssertUnwindSafe(caller.clone());
            let scoped = caller.with_deadline(move || {
                requested.cancel(CancelCause::Requested);
                true
            });
            assert!(scoped.poll());
            assert_eq!(scoped.cause(), Some(CancelCause::Requested));
            assert_eq!(scoped.tripped(), Some(CancelCause::Requested));
        }

        #[trace("FR-383-AC-2")]
        #[test]
        fn debug_formatting_only_reads_observed_state() {
            let caller = Cancel::new();
            let called = Arc::new(AtomicBool::new(false));
            let scoped = caller.with_deadline({
                let called = called.clone();
                move || {
                    called.store(true, Ordering::Release);
                    true
                }
            });
            let before = format!("{scoped:?}");
            assert!(before.contains("cause: None"));
            assert!(!called.load(Ordering::Acquire));
            assert!(scoped.poll());
            assert!(called.load(Ordering::Acquire));
            let after = format!("{scoped:?}");
            assert!(after.contains("cause: Some(Deadline)"));
        }
    }
}
