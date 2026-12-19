// SPDX-License-Identifier: AGPL-3.0-or-later
//! Preallocated deferred destruction shared by structural and value nodes.

use alloc::boxed::Box;
use core::fmt;
use ix_trace_rs::implements;
use spin::Mutex;

pub(crate) trait PendingDrop {
    type Item;
    fn pop_drop(&mut self) -> Option<Self::Item>;
}
impl<T> PendingDrop for alloc::vec::Vec<T> {
    type Item = T;
    #[implements("FR-418-AC-4", "FR-418-AC-5")]
    fn pop_drop(&mut self) -> Option<T> {
        self.pop()
    }
}

pub(crate) struct DropFrame<T> {
    pub(crate) pending: T,
    pub(crate) next: Option<Box<Self>>,
    pub(crate) storage: Option<crate::StorageLease>,
}
impl<T: Default> Clone for DropFrame<T> {
    #[implements("FR-418-AC-4", "FR-418-AC-5")]
    fn clone(&self) -> Self {
        Self {
            pending: T::default(),
            next: None,
            storage: None,
        }
    }
}
impl<T> fmt::Debug for DropFrame<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DropFrame")
    }
}

struct State<T> {
    head: Option<Box<DropFrame<T>>>,
    draining: bool,
}
pub(crate) struct DropQueue<T>(Mutex<State<T>>);
impl<T: PendingDrop> DropQueue<T> {
    #[implements("FR-418-AC-4", "FR-418-AC-5")]
    pub(crate) const fn new() -> Self {
        Self(Mutex::new(State {
            head: None,
            draining: false,
        }))
    }
    #[implements("FR-418-AC-4", "FR-418-AC-5")]
    pub(crate) fn enqueue(&self, mut frame: Box<DropFrame<T>>) {
        let mut queue = self.0.lock();
        frame.next = queue.head.take();
        queue.head = Some(frame);
        if queue.draining {
            return;
        }
        queue.draining = true;
        drop(queue);
        loop {
            let next = {
                let mut queue = self.0.lock();
                match queue.head.take() {
                    Some(mut frame) => {
                        queue.head = frame.next.take();
                        Some(frame)
                    }
                    None => {
                        queue.draining = false;
                        None
                    }
                }
            };
            let Some(mut frame) = next else {
                break;
            };
            while let Some(item) = frame.pending.pop_drop() {
                drop(item);
            }
        }
    }
}
