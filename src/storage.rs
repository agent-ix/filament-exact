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

/// A shared retained payload. Its storage reservation follows the last owner;
/// cloning shares the payload and lease without allocating.
pub struct StorageBox<T>(triomphe::Arc<StorageBoxInner<T>>);

struct StorageBoxInner<T> {
    value: T,
    _storage: Option<StorageLease>,
    /// The subtree measure a value-descriptor link retains; other payloads
    /// leave it at its default and never read it.
    measure: crate::value::Measure,
}

impl<T> StorageBox<T> {
    pub(crate) fn new(value: T) -> Self {
        Self(triomphe::Arc::new(StorageBoxInner {
            value,
            _storage: None,
            measure: crate::value::Measure::default(),
        }))
    }

    /// Record the measure of the descriptor subtree this fresh link holds.
    pub(crate) fn with_measure(mut self, measure: crate::value::Measure) -> Self {
        triomphe::Arc::get_mut(&mut self.0)
            .expect("a fresh link is unshared")
            .measure = measure;
        self
    }

    /// The measure recorded when this link was formed.
    pub(crate) fn measure(&self) -> &crate::value::Measure {
        &self.0.measure
    }

    pub(crate) fn get_mut(value: &mut Self) -> Option<&mut T> {
        triomphe::Arc::get_mut(&mut value.0).map(|inner| &mut inner.value)
    }
    #[cfg(test)]
    pub(crate) fn as_ptr(value: &Self) -> *const T {
        &value.0.value
    }
    pub(crate) fn try_unwrap(self) -> Result<(T, Option<StorageLease>), Self> {
        triomphe::Arc::try_unwrap(self.0)
            .map(|inner| (inner.value, inner._storage))
            .map_err(Self)
    }

    pub(crate) fn allocation_bytes() -> Result<usize, core::alloc::LayoutError> {
        core::alloc::Layout::new::<core::sync::atomic::AtomicUsize>()
            .extend(core::alloc::Layout::new::<StorageBoxInner<T>>())
            .map(|(layout, _)| layout.pad_to_align().size())
    }

    /// Admit one immutable shared allocation, including its inline value and
    /// owner metadata, under the caller's bounds and storage owner.
    /// Any nested owned allocation inside `value` must already have been
    /// admitted and carry its own lease; those leases move with `value`.
    /// Cloning the returned box shares the allocation and its lease.
    ///
    /// # Errors
    /// Returns the original cancellation, capacity, storage-limit or
    /// allocation stop. A refused admission retains no shared allocation.
    #[implements("FR-418-AC-2", "FR-418-AC-15", "FR-418-AC-16")]
    pub fn admitted(
        value: T,
        bounds: &crate::Bounds,
        storage: &StorageBudget,
    ) -> Result<Self, Stop> {
        bounds.poll()?;
        let bytes = Self::allocation_bytes().map_err(|_| {
            Stop::Physical(PhysicalStop::Capacity {
                requested: Needed::Unrepresentable,
            })
        })?;
        let lease = storage.reserve(crate::length_amount(bytes))?;
        Self::try_new(value, Some(lease)).map_err(|_| {
            Stop::Physical(PhysicalStop::Allocation {
                requested_bytes: bytes,
            })
        })
    }

    pub(crate) fn try_new(value: T, storage: Option<StorageLease>) -> Result<Self, ()> {
        triomphe::Arc::try_new(StorageBoxInner {
            value,
            _storage: storage,
            measure: crate::value::Measure::default(),
        })
        .map(Self)
        .map_err(|_| ())
    }
}
impl<T> Clone for StorageBox<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}
impl<T> core::ops::Deref for StorageBox<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0.value
    }
}
impl<T> AsRef<T> for StorageBox<T> {
    fn as_ref(&self) -> &T {
        self
    }
}
impl<T: core::fmt::Debug> core::fmt::Debug for StorageBox<T> {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        self.0.value.fmt(formatter)
    }
}
impl<T: PartialEq> PartialEq for StorageBox<T> {
    fn eq(&self, other: &Self) -> bool {
        self.0.value == other.0.value
    }
}
impl<T: Eq> Eq for StorageBox<T> {}
impl<T: core::hash::Hash> core::hash::Hash for StorageBox<T> {
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        self.0.value.hash(state);
    }
}
impl<T: PartialOrd> PartialOrd for StorageBox<T> {
    fn partial_cmp(&self, other: &Self) -> Option<core::cmp::Ordering> {
        self.0.value.partial_cmp(&other.0.value)
    }
}
impl<T: Ord> Ord for StorageBox<T> {
    fn cmp(&self, other: &Self) -> core::cmp::Ordering {
        self.0.value.cmp(&other.0.value)
    }
}

impl<'a, T> IntoIterator for &'a StorageBox<alloc::vec::Vec<T>> {
    type Item = &'a T;
    type IntoIter = core::slice::Iter<'a, T>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

#[cfg(test)]
impl<T: Clone> core::ops::DerefMut for StorageBox<T> {
    fn deref_mut(&mut self) -> &mut T {
        if triomphe::Arc::get_mut(&mut self.0).is_none() {
            self.0 = triomphe::Arc::new(StorageBoxInner {
                value: self.0.value.clone(),
                _storage: None,
                measure: self.0.measure,
            });
        }
        &mut triomphe::Arc::get_mut(&mut self.0)
            .expect("unique test copy")
            .value
    }
}
