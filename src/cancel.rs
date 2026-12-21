// SPDX-License-Identifier: AGPL-3.0-or-later
//! Cancellation of a lifecycle operation.
//!
//! [`Cancel`] is a cloneable handle the caller owns. Any clone can cancel it
//! from any thread, with a [`CancelCause`]. The library reads no clock: a
//! frontend that owns a timer cancels with [`CancelCause::Deadline`].
//!
//! Operations poll the shared handle directly at their bounded traversal points.

#[cfg(any(test, feature = "test-support"))]
use alloc::boxed::Box;
use alloc::sync::Arc;
use core::fmt;
use core::sync::atomic::{AtomicU8, Ordering};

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

    /// The cause this handle was cancelled with, if it was.
    pub fn cause(&self) -> Option<CancelCause> {
        CancelCause::from_code(self.shared.state.load(Ordering::Acquire))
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
                let _ = self.shared.tripped.compare_exchange(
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
        CancelCause::from_code(self.shared.tripped.load(Ordering::Acquire))
    }
}

impl Default for Cancel {
    fn default() -> Self {
        Self::new()
    }
}

impl PartialEq for Cancel {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.shared, &other.shared)
    }
}

impl Eq for Cancel {}

impl fmt::Debug for Cancel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Cancel")
            .field("cause", &self.cause())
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
}
