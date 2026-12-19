// SPDX-License-Identifier: AGPL-3.0-or-later
//! Live byte reservations shared by the owners of operation storage.

use alloc::sync::Arc;
use spin::Mutex;

use ix_trace_rs::implements;

use crate::{Needed, PhysicalStop, Stop, StorageClass};

/// A byte budget for one class of live storage.
#[derive(Clone, Debug)]
pub struct StorageBudget {
    shared: Arc<Shared>,
}

#[derive(Debug)]
struct Shared {
    class: StorageClass,
    bound: u64,
    live: Mutex<u64>,
}

/// A reservation of live storage bytes. Moving it transfers ownership.
#[derive(Debug)]
#[must_use]
pub struct StorageLease {
    budget: StorageBudget,
    bytes: u64,
}

impl StorageBudget {
    /// Create an independent owner with a fixed live byte maximum.
    pub fn new(class: StorageClass, bound: u64) -> Self {
        Self {
            shared: Arc::new(Shared {
                class,
                bound,
                live: Mutex::new(0),
            }),
        }
    }

    /// The maximum live bytes.
    pub fn bound(&self) -> u64 {
        self.shared.bound
    }

    /// Live bytes in all leases of this owner.
    pub fn live(&self) -> u64 {
        *self.shared.live.lock()
    }

    /// Acquire bytes before an allocation or growth. Drop reclaims them.
    #[implements("FR-418-AC-15", "FR-418-AC-16")]
    pub fn reserve(&self, bytes: u64) -> Result<StorageLease, Stop> {
        self.grow(bytes)?;
        Ok(StorageLease {
            budget: self.clone(),
            bytes,
        })
    }

    fn grow(&self, bytes: u64) -> Result<(), Stop> {
        let mut live = self.shared.live.lock();
        let needed = Needed::from_size(u128::from(*live) + u128::from(bytes));
        let next = live.checked_add(bytes).filter(|next| *next <= self.bound());
        match next {
            Some(next) => {
                *live = next;
                Ok(())
            }
            None => Err(Stop::Physical(PhysicalStop::WorkspaceLimit {
                class: self.shared.class,
                bound: self.bound(),
                requested: needed,
            })),
        }
    }

    fn release(&self, bytes: u64) {
        let mut live = self.shared.live.lock();
        *live -= bytes;
    }
}

impl StorageLease {
    /// Bytes covered by this lease.
    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    /// Reserve additional bytes before growth, or release bytes after shrink.
    /// A denied growth leaves the lease and its owner unchanged.
    #[implements("FR-418-AC-15")]
    pub fn resize(&mut self, bytes: u64) -> Result<(), Stop> {
        if bytes > self.bytes {
            self.budget.grow(bytes - self.bytes)?;
        } else {
            self.budget.release(self.bytes - bytes);
        }
        self.bytes = bytes;
        Ok(())
    }

    /// Split ownership of retained storage without changing the live total.
    #[implements("FR-418-AC-15")]
    pub fn split(&mut self, bytes: u64) -> Option<Self> {
        self.bytes = self.bytes.checked_sub(bytes)?;
        Some(Self {
            budget: self.budget.clone(),
            bytes,
        })
    }

    /// Combine two leases belonging to the same storage owner without
    /// reserving or releasing their bytes again.
    pub fn merge(&mut self, mut other: Self) -> Result<(), Self> {
        if !Arc::ptr_eq(&self.budget.shared, &other.budget.shared) {
            return Err(other);
        }
        let Some(bytes) = self.bytes.checked_add(other.bytes) else {
            return Err(other);
        };
        self.bytes = bytes;
        other.bytes = 0;
        Ok(())
    }
}

impl Drop for StorageLease {
    fn drop(&mut self) {
        self.budget.release(self.bytes);
    }
}
