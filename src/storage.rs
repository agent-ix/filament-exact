// SPDX-License-Identifier: AGPL-3.0-or-later
//! Live byte reservations shared by the owners of operation storage.

use alloc::sync::Arc;
use spin::Mutex;

use ix_trace_rs::implements;
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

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
    live: Mutex<Usage>,
}

#[derive(Default)]
struct Usage {
    current: u64,
    peak: u64,
}

// Keep budget diagnostics independent of allocation history.
impl core::fmt::Debug for Usage {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        self.current.fmt(formatter)
    }
}

/// A reservation of live storage bytes. Moving it transfers ownership.
#[cfg_attr(verus_keep_ghost, verus_verify)]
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
                live: Mutex::new(Usage::default()),
            }),
        }
    }

    /// The maximum live bytes.
    pub fn bound(&self) -> u64 {
        self.shared.bound
    }

    /// Live bytes in all leases of this owner.
    pub fn live(&self) -> u64 {
        self.shared.live.lock().current
    }

    /// Largest simultaneous live reservation on this owner since creation.
    /// Clones share the peak. Releases and denied growth leave it unchanged.
    #[must_use]
    pub fn peak_live(&self) -> u64 {
        self.shared.live.lock().peak
    }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl StorageBudget {
    /// Acquire bytes before an allocation or growth. Drop reclaims them.
    #[implements("FR-418-AC-15", "FR-418-AC-16")]
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        match result {
            Ok(lease) => lease.reserved_bytes() == bytes
                && lease.owner_scope() == crate::verus_kernel_model::storage_identity(self),
            Err(stop) => stop is Physical,
        }
    ))]
    pub fn reserve(&self, bytes: u64) -> Result<StorageLease, Stop> {
        if let Err(stop) = self.grow(bytes) {
            return Err(Stop::Physical(stop));
        }
        Ok(StorageLease {
            budget: self.clone(),
            bytes,
        })
    }

    // The mutex owner decides admission at the time of this call. The
    // verifier makes no assumption about which requests it will admit.
    #[cfg_attr(verus_keep_ghost, verifier::external_body)]
    fn grow(&self, bytes: u64) -> Result<(), PhysicalStop> {
        let mut live = self.shared.live.lock();
        let needed = Needed::from_size(u128::from(live.current) + u128::from(bytes));
        let next = live
            .current
            .checked_add(bytes)
            .filter(|next| *next <= self.bound());
        match next {
            Some(next) => {
                live.current = next;
                live.peak = live.peak.max(next);
                Ok(())
            }
            None => Err(PhysicalStop::WorkspaceLimit {
                class: self.shared.class,
                bound: self.bound(),
                requested: needed,
            }),
        }
    }
}

impl StorageBudget {
    fn release(&self, bytes: u64) {
        let mut live = self.shared.live.lock();
        live.current -= bytes;
    }
}

#[cfg(verus_keep_ghost)]
verus! {

impl StorageLease {
    /// Bytes recorded in the reservation returned by the actual owner.
    pub closed spec fn reserved_bytes(&self) -> u64 {
        self.bytes
    }

    pub closed spec fn owner_scope(&self) -> int {
        crate::verus_kernel_model::storage_identity(&self.budget)
    }
}

} // verus!

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl StorageLease {
    /// Bytes covered by this lease.
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures result == self.reserved_bytes()))]
    pub fn bytes(&self) -> u64 {
        self.bytes
    }
}

impl StorageLease {
    /// Reserve additional bytes before growth, or release bytes after shrink.
    /// A denied growth leaves the lease and its owner unchanged.
    #[implements("FR-418-AC-15")]
    pub fn resize(&mut self, bytes: u64) -> Result<(), Stop> {
        if bytes > self.bytes {
            self.budget
                .grow(bytes - self.bytes)
                .map_err(Stop::Physical)?;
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
}

impl<T> StorageBox<T> {
    pub(crate) fn new(value: T) -> Self {
        Self(triomphe::Arc::new(StorageBoxInner {
            value,
            _storage: None,
        }))
    }

    pub(crate) fn ptr_eq(a: &Self, b: &Self) -> bool {
        triomphe::Arc::ptr_eq(&a.0, &b.0)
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

    pub(crate) fn try_unowned(value: T) -> Result<Self, crate::Stop> {
        let requested_bytes = Self::allocation_bytes().map_err(|_| {
            Stop::Physical(PhysicalStop::Capacity {
                requested: Needed::Unrepresentable,
            })
        })?;
        Self::try_new(value, None).map_err(|()| {
            crate::Stop::Physical(crate::PhysicalStop::Allocation { requested_bytes })
        })
    }

    pub(crate) fn try_new(value: T, storage: Option<StorageLease>) -> Result<Self, ()> {
        triomphe::Arc::try_new(StorageBoxInner {
            value,
            _storage: storage,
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
            });
        }
        &mut triomphe::Arc::get_mut(&mut self.0)
            .expect("unique test copy")
            .value
    }
}

#[cfg(test)]
mod tests {
    use ix_trace_rs::trace;

    use super::{StorageBudget, StorageClass};

    #[test]
    #[trace("FR-418-AC-15")]
    fn peak_live_retains_transient_growth_only_for_this_owner() {
        let budget = StorageBudget::new(StorageClass::Workspace, 32);
        let owner = budget.clone();
        assert_eq!(budget.peak_live(), 0);
        let mut retained = budget.reserve(8).expect("retained");
        {
            let mut scratch = owner.reserve(8).expect("scratch");
            assert!(scratch.resize(25).is_err());
            assert_eq!((owner.live(), owner.peak_live()), (16, 16));
            scratch.resize(24).expect("exact fit");
            scratch.resize(4).expect("shrink");
        }
        assert_eq!((budget.live(), budget.peak_live()), (8, 32));
        let part = retained.split(3).expect("split");
        retained.merge(part).expect("merge");
        assert_eq!((owner.live(), owner.peak_live()), (8, 32));
        drop(retained);
        drop(budget);
        assert_eq!((owner.live(), owner.peak_live()), (0, 32));
        let fresh = StorageBudget::new(StorageClass::Workspace, 32);
        assert_eq!((fresh.live(), fresh.peak_live()), (0, 0));
    }

    #[test]
    #[trace("FR-418-AC-15")]
    fn peak_live_never_adds_disjoint_lifetimes_or_denied_growth() {
        let owner = StorageBudget::new(StorageClass::Workspace, u64::MAX);
        drop(owner.reserve(12).expect("first"));
        let held = owner.reserve(10).expect("second");
        assert!(owner.reserve(u64::MAX).is_err());
        assert_eq!((owner.live(), owner.peak_live()), (10, 12));
        drop(held);
        assert_eq!((owner.live(), owner.peak_live()), (0, 12));
    }
}
