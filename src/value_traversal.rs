// SPDX-License-Identifier: AGPL-3.0-or-later
//! Mechanical admission shared by the value operation owners (FR-418).

use alloc::alloc::{handle_alloc_error, Layout};
use alloc::vec::Vec;
use core::cmp::Ordering;
use core::convert::Infallible;
use ix_trace_rs::implements;

use crate::identity_copy::{array_bytes, retype, IdentityCopyError};
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

/// Lifetime role of a newly initialized nonnumeric buffer.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum ValueRetention {
    /// Workspace released before the operation returns.
    Temporary,
    /// Bytes retained by the operation's returned value.
    Kept,
}

/// Original caller refusal, impossible capacity, or admitted allocator failure.
pub(crate) type OperationError<E> = IdentityCopyError<E>;

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Traversal<'a, E> {
    marker: core::marker::PhantomData<E>,
    #[cfg(test)]
    pub(crate) native: fn(usize) -> bool,
    cancel: Option<&'a crate::Cancel>,
    storage: Option<crate::StorageBudget>,
}

#[cfg(verus_keep_ghost)]
verus! {

impl<E> Traversal<'_, E> {
    pub(crate) closed spec fn cancel_scope(&self) -> Option<int> {
        match &self.cancel {
            Some(cancel) => Some(crate::verus_kernel_model::cancel_identity(cancel)),
            None => None,
        }
    }

    pub(crate) closed spec fn has_storage(&self) -> bool {
        self.storage.is_some()
    }

    pub(crate) closed spec fn storage_scope(&self) -> Option<int> {
        match &self.storage {
            Some(storage) => Some(crate::verus_kernel_model::storage_identity(storage)),
            None => None,
        }
    }
}

impl<T> Worklist<T> {
    pub(crate) closed spec fn entries_view(&self) -> Seq<T> {
        self.entries@
    }

    pub(crate) closed spec fn capacity_view(&self) -> usize {
        crate::verus_kernel_model::vec_capacity(&self.entries)
    }

    pub(crate) closed spec fn lease_bytes(&self) -> Option<u64> {
        match &self.lease {
            Some(lease) => Some(lease.reserved_bytes()),
            None => None,
        }
    }

    pub(crate) closed spec fn lease_scope(&self) -> Option<int> {
        match &self.lease {
            Some(lease) => Some(lease.owner_scope()),
            None => None,
        }
    }
}

}

pub(crate) struct SortedIndices {
    indices: Vec<usize>,
    _lease: Option<crate::StorageLease>,
}

/// Iterative traversal storage with a lease covering the allocated capacity.
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Worklist<T> {
    entries: Vec<T>,
    lease: Option<crate::StorageLease>,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl<T> Worklist<T> {
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        result.entries_view().len() == 0,
        result.lease_bytes().is_none(),
        result.lease_scope().is_none(),
        result.capacity_view() == if crate::verus_kernel_model::element_bytes::<T>() == 0 {
            usize::MAX
        } else { 0 },
    ))]
    pub(crate) fn new() -> Self {
        Self {
            entries: empty_worklist_entries(),
            lease: None,
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        result == (self.entries_view().len() == 0)
    ))]
    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        final(self).capacity_view() == old(self).capacity_view(),
        final(self).lease_bytes() == old(self).lease_bytes(),
        final(self).lease_scope() == old(self).lease_scope(),
        if old(self).entries_view().len() == 0 {
            result.is_none() && final(self).entries_view() == old(self).entries_view()
        } else {
            result == Some(old(self).entries_view().last())
                && final(self).entries_view() == old(self).entries_view().drop_last()
        },
    ))]
    pub(crate) fn pop(&mut self) -> Option<T> {
        pop_worklist_entry(&mut self.entries)
    }
}

impl<T> Worklist<T> {
    #[cfg(feature = "json-object")]
    pub(crate) fn into_parts(self) -> (Vec<T>, Option<crate::StorageLease>) {
        (self.entries, self.lease)
    }
}

// The Vec allocation and capacity are owned by the standard library.
#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result@.len() == 0,
    crate::verus_kernel_model::vec_capacity(&result)
        == if crate::verus_kernel_model::element_bytes::<T>() == 0 { usize::MAX } else { 0 },
))]
#[cfg_attr(verus_keep_ghost, verifier::external_body)]
fn empty_worklist_entries<T>() -> Vec<T> {
    Vec::new()
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    crate::verus_kernel_model::vec_capacity(final(entries))
        == crate::verus_kernel_model::vec_capacity(old(entries)),
    if old(entries)@.len() == 0 {
        result.is_none() && final(entries)@ == old(entries)@
    } else {
        result == Some(old(entries)@.last()) && final(entries)@ == old(entries)@.drop_last()
    },
))]
#[cfg_attr(verus_keep_ghost, verifier::external_body)]
fn pop_worklist_entry<T>(entries: &mut Vec<T>) -> Option<T> {
    entries.pop()
}

#[cfg_attr(verus_keep_ghost, verus_spec(
    requires old(entries)@.len() < crate::verus_kernel_model::vec_capacity(old(entries)),
    ensures
        final(entries)@ == old(entries)@.push(entry),
        crate::verus_kernel_model::vec_capacity(final(entries))
            == crate::verus_kernel_model::vec_capacity(old(entries)),
))]
#[cfg_attr(verus_keep_ghost, verifier::external_body)]
fn append_worklist_entry<T>(entries: &mut Vec<T>, entry: T) {
    entries.push(entry);
}

impl<T> core::ops::Deref for Worklist<T> {
    type Target = [T];

    fn deref(&self) -> &Self::Target {
        &self.entries
    }
}

impl<T> core::ops::DerefMut for Worklist<T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.entries
    }
}

impl core::ops::Deref for SortedIndices {
    type Target = [usize];

    fn deref(&self) -> &Self::Target {
        &self.indices
    }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl<'a, E> Traversal<'a, E> {
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        result.cancel_scope().is_none(), !result.has_storage(), result.storage_scope().is_none(),
    ))]
    pub(crate) fn new() -> Self {
        Self {
            marker: core::marker::PhantomData,
            #[cfg(test)]
            native: |_| true,
            cancel: None,
            storage: None,
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(ensures
        final(self).cancel_scope() == old(self).cancel_scope(), final(self).has_storage(),
        final(self).storage_scope() == Some(crate::verus_kernel_model::storage_identity(storage)),
    ))]
    pub(crate) fn storage(&mut self, storage: &crate::StorageBudget) {
        self.storage = Some(storage.clone());
    }
}

impl<'a, E> Traversal<'a, E> {
    pub(crate) fn checkpoint(&mut self, index: usize) -> Result<(), OperationError<E>> {
        if index != 0 && index % 256 == 0 {
            self.poll()?;
        }
        Ok(())
    }

    pub(crate) fn cancel(&self) -> Option<&crate::Cancel> {
        self.cancel
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        match result {
            Ok(Some(lease)) => self.has_storage()
                && lease.reserved_bytes() as int == count as int * bytes_per_item as int
                && Some(lease.owner_scope()) == self.storage_scope(),
            Ok(None) => !self.has_storage() && self.storage_scope().is_none(),
            Err(IdentityCopyError::Storage(_) | IdentityCopyError::Capacity { .. }) => true,
            Err(_) => false,
        },
    ))]
    pub(crate) fn workspace(
        &self,
        count: usize,
        bytes_per_item: usize,
    ) -> Result<Option<crate::StorageLease>, OperationError<E>> {
        let Some(bytes) = count.checked_mul(bytes_per_item) else {
            return Err(IdentityCopyError::Capacity {
                requested: usize::MAX,
            });
        };
        if bytes > isize::MAX as usize {
            return Err(IdentityCopyError::Capacity { requested: bytes });
        }
        let Some(storage) = &self.storage else {
            return Ok(None);
        };
        if bytes as u128 > u64::MAX as u128 {
            return Err(IdentityCopyError::Capacity { requested: bytes });
        }
        match storage.reserve(bytes as u64) {
            Ok(lease) => Ok(Some(lease)),
            Err(crate::Stop::Physical(cause)) => Err(IdentityCopyError::Storage(cause)),
            Err(
                crate::Stop::ValueLimit { .. }
                | crate::Stop::Cancelled { .. }
                | crate::Stop::Semantic(_),
            ) => {
                unreachable!("storage budget returns only a physical stop")
            }
        }
    }

    pub(crate) fn grow_workspace(
        &self,
        lease: &mut Option<crate::StorageLease>,
        additional: usize,
    ) -> Result<(), OperationError<E>> {
        match lease {
            Some(lease) => {
                let amount =
                    u64::try_from(additional).map_err(|_| IdentityCopyError::Capacity {
                        requested: additional,
                    })?;
                let next =
                    lease
                        .bytes()
                        .checked_add(amount)
                        .ok_or(IdentityCopyError::Capacity {
                            requested: usize::MAX,
                        })?;
                lease.resize(next).map_err(|stop| match stop {
                    crate::Stop::Physical(cause) => IdentityCopyError::Storage(cause),
                    crate::Stop::ValueLimit { .. }
                    | crate::Stop::Cancelled { .. }
                    | crate::Stop::Semantic(_) => {
                        unreachable!("storage budget returns only a physical stop")
                    }
                })
            }
            None => {
                *lease = self.workspace(additional, 1)?;
                Ok(())
            }
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(result =>
        requires old(pending).entries_view().len() == 0,
            old(pending).capacity_view() == 0,
            old(pending).lease_bytes().is_none(),
        ensures result matches Ok(()) ==> (
            final(pending).entries_view() == old(pending).entries_view().push(value)
            && final(pending).capacity_view() >= 4
            && final(pending).lease_scope() == old(self).storage_scope()
            && final(self).has_storage() == old(self).has_storage()
            && final(self).cancel_scope() == old(self).cancel_scope()
            && final(self).storage_scope() == old(self).storage_scope()
            && if old(self).has_storage() {
                final(pending).lease_bytes().is_some()
                && final(pending).lease_bytes().unwrap() as int
                    == 4 * crate::verus_kernel_model::element_bytes::<T>() as int
            } else { final(pending).lease_bytes().is_none() }
        ),
    ))]
    pub(crate) fn push_pending<T>(
        &mut self,
        pending: &mut Worklist<T>,
        value: T,
    ) -> Result<(), OperationError<E>> {
        let (_, growth) = match push_plan::<T>(pending.entries.len(), pending.entries.capacity()) {
            Ok(plan) => plan,
            Err(error) => return Err(retype(error)),
        };
        if let Some(capacity) = growth {
            // The old allocation remains live during the pollable move.
            let lease = match self.workspace(capacity, core::mem::size_of::<T>()) {
                Ok(lease) => lease,
                Err(error) => return Err(error),
            };
            if let Err(error) = self.prepare_push(&mut pending.entries) {
                return Err(error);
            }
            pending.lease = lease;
            append_worklist_entry(&mut pending.entries, value);
            return Ok(());
        }
        self.push(&mut pending.entries, value)
    }

    #[implements("FR-418-AC-13")]
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        final(self).has_storage() == old(self).has_storage(),
        final(self).cancel_scope() == old(self).cancel_scope(),
        final(self).storage_scope() == old(self).storage_scope(),
    ))]
    pub(crate) fn initialize_payload(
        &mut self,
        retention: ValueRetention,
        initialized_bytes: usize,
    ) -> Result<(), OperationError<E>> {
        self.poll()
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn absolute(
        &mut self,
        value: &crate::Integer,
    ) -> Result<crate::Integer, OperationError<E>> {
        integer_operation(value.abs_limbs(self.cancel()))
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn shift_left(
        &mut self,
        value: &crate::Integer,
        shift: u64,
    ) -> Result<crate::Integer, OperationError<E>> {
        if value.is_zero() {
            return self.integer_units(0);
        }
        let factor = self.power(&crate::Integer::from(2_i64), shift)?;
        self.multiply(value, &factor)
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn shift_right(
        &mut self,
        value: &crate::Integer,
        shift: u64,
    ) -> Result<crate::Integer, OperationError<E>> {
        if !value.is_negative() && shift >= value.magnitude_bits() {
            return self.integer_units(0);
        }
        let factor = self.power(&crate::Integer::from(2_i64), shift)?;
        let divisor = crate::NonZeroInteger::from_proven_nonzero(&factor);
        self.divide_floor(value, divisor)
            .map(|(quotient, _)| quotient)
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn boxed<T>(&mut self, value: T) -> Result<crate::StorageBox<T>, OperationError<E>> {
        self.boxed_with_storage(value, None)
    }

    pub(crate) fn boxed_with_storage<T>(
        &mut self,
        value: T,
        mut lease: Option<crate::StorageLease>,
    ) -> Result<crate::StorageBox<T>, OperationError<E>> {
        let bytes = crate::StorageBox::<T>::allocation_bytes().map_err(|_| {
            IdentityCopyError::Capacity {
                requested: usize::MAX,
            }
        })?;
        self.grow_workspace(&mut lease, bytes)?;
        self.block(bytes)?;
        crate::StorageBox::try_new(value, lease)
            .map_err(|_| IdentityCopyError::Allocation { requested: bytes })
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn add(
        &mut self,
        left: &crate::Integer,
        right: &crate::Integer,
    ) -> Result<crate::Integer, OperationError<E>> {
        integer_operation(left.add_limbs(right, self.cancel()))
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn subtract(
        &mut self,
        left: &crate::Integer,
        right: &crate::Integer,
    ) -> Result<crate::Integer, OperationError<E>> {
        integer_operation(left.sub_limbs(right, self.cancel()))
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn copy_rational(
        &mut self,
        value: &crate::Rational,
    ) -> Result<crate::Rational, OperationError<E>> {
        integer_operation(value.copy_parts(self.cancel()))
    }

    pub(crate) fn copy_rational_for_owner(
        &mut self,
        value: &crate::Rational,
    ) -> Result<crate::Rational, OperationError<E>> {
        let mut adapter = OwnedCopy {
            traversal: self,
            failure: None,
        };
        let result = value.try_clone_with_budget(&mut adapter);
        adapter.finish(result)
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn copy_unit(
        &mut self,
        value: &crate::UnitId,
    ) -> Result<crate::UnitId, OperationError<E>> {
        let mut adapter = OwnedCopy {
            traversal: self,
            failure: None,
        };
        let result = value.try_clone_with_budget(&mut adapter);
        adapter.finish(result)
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub(crate) fn copy_quantity(
        &mut self,
        value: &crate::Quantity,
    ) -> Result<crate::Quantity, OperationError<E>> {
        let mut adapter = OwnedCopy {
            traversal: self,
            failure: None,
        };
        let result = value.try_clone_with_budget(&mut adapter);
        adapter.finish(result)
    }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl<'a, E> Traversal<'a, E> {
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        value.retained_inline().is_some() && value.normalized_inline().is_some() && result is Ok
            ==> result->Ok_0.preserves_inline_copy(value),
    ))]
    pub(crate) fn copy_decimal(
        &mut self,
        value: &crate::Decimal,
    ) -> Result<crate::Decimal, OperationError<E>> {
        let mut adapter = OwnedCopy {
            traversal: self,
            failure: None,
        };
        let result = value.try_clone_with_budget(&mut adapter);
        adapter.finish(result)
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(ensures
        final(self).cancel_scope() == Some(crate::verus_kernel_model::cancel_identity(&cancel))
    ))]
    pub(crate) fn observe(&mut self, cancel: &'a crate::Cancel) {
        self.cancel = Some(cancel);
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    #[cfg_attr(verus_keep_ghost, verus_spec(result =>
        requires value.inline_view().is_some(),
        ensures result matches Ok(copy) ==> copy.inline_view() == value.inline_view()
    ))]
    pub(crate) fn copy_integer(
        &mut self,
        value: &crate::Integer,
    ) -> Result<crate::Integer, OperationError<E>> {
        integer_operation(value.copy_value_limbs(self.cancel()))
    }

    pub(crate) fn copy_integer_for_owner(
        &mut self,
        value: &crate::Integer,
    ) -> Result<crate::Integer, OperationError<E>> {
        let mut owner = OwnedCopy {
            traversal: self,
            failure: None,
        };
        let result = value.try_clone_with_budget(&mut owner);
        owner.finish(result)
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    #[cfg_attr(verus_keep_ghost, verus_spec(result =>
        requires value.inline_view().is_some(), by.inline_view() == Some(10),
        ensures
            result matches Ok((quotient, remainder)) ==> (
                quotient.inline_view().is_some() && remainder.inline_view().is_some()
                && value.inline_view().unwrap() as int
                    == quotient.inline_view().unwrap() as int * 10 + remainder.inline_view().unwrap() as int
                && 0 <= remainder.inline_view().unwrap() < 10
            )
    ))]
    pub(crate) fn divide_floor(
        &mut self,
        value: &crate::Integer,
        by: crate::NonZeroInteger<'_>,
    ) -> Result<(crate::Integer, crate::Integer), OperationError<E>> {
        integer_operation(value.div_mod_floor_limbs(by, self.cancel()))
    }
}

impl<'a, E> Traversal<'a, E> {
    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn power(
        &mut self,
        base: &crate::Integer,
        exponent: u64,
    ) -> Result<crate::Integer, OperationError<E>> {
        let exponent = self.integer_units(exponent)?;
        self.power_integer(base, &exponent)
    }
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub(crate) fn power_integer(
        &mut self,
        base: &crate::Integer,
        exponent: &crate::Integer,
    ) -> Result<crate::Integer, OperationError<E>> {
        integer_operation(base.pow_limbs(exponent, self.cancel()))
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn multiply(
        &mut self,
        left: &crate::Integer,
        right: &crate::Integer,
    ) -> Result<crate::Integer, OperationError<E>> {
        self.multiply_with(left, right, crate::native_integer::widened_i64_product)
    }

    pub(crate) fn multiply_with(
        &mut self,
        left: &crate::Integer,
        right: &crate::Integer,
        multiply: impl FnOnce(i64, i64) -> i128,
    ) -> Result<crate::Integer, OperationError<E>> {
        integer_operation(left.mul_limbs_with(right, self.cancel(), multiply))
    }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl<E> Traversal<'_, E> {
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        match result {
            Ok(()) | Err(IdentityCopyError::Cancelled(_)) => true,
            _ => false,
        }
    ))]
    pub(crate) fn initialize_integer(
        &mut self,
        previous_limbs32: usize,
        initialized_limbs32: usize,
    ) -> Result<(), OperationError<E>> {
        self.poll()
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        final(self).has_storage() == old(self).has_storage(),
        final(self).cancel_scope() == old(self).cancel_scope(),
        final(self).storage_scope() == old(self).storage_scope(),
        match result {
            Ok(()) | Err(IdentityCopyError::Cancelled(_)) => true,
            _ => false,
        }
    ))]
    pub(crate) fn poll(&mut self) -> Result<(), OperationError<E>> {
        if let Some(cancel) = &self.cancel {
            if cancel.poll() {
                if let Some(cause) = cancel.cause() {
                    return Err(IdentityCopyError::Cancelled(cause));
                }
            }
        }
        Ok(())
    }
}

impl<'a, E> Traversal<'a, E> {
    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn block(&mut self, bytes: usize) -> Result<(), OperationError<E>> {
        #[cfg(test)]
        if !(self.native)(bytes) {
            return Err(IdentityCopyError::Allocation { requested: bytes });
        }
        Ok(())
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4")]
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        final(self).has_storage() == old(self).has_storage(),
        final(self).cancel_scope() == old(self).cancel_scope(),
        final(self).storage_scope() == old(self).storage_scope(),
        old(values)@.len() == 0 && result.is_ok() ==> (
            final(values)@ == old(values)@
            && crate::verus_kernel_model::vec_capacity(final(values)) >= capacity
        ),
    ))]
    pub(crate) fn reserve<T>(
        &mut self,
        values: &mut Vec<T>,
        capacity: usize,
    ) -> Result<(), OperationError<E>> {
        if capacity <= values.capacity() {
            return Ok(());
        }
        let bytes = match array_bytes::<T>(capacity) {
            Ok(bytes) => bytes,
            Err(error) => return Err(retype(error)),
        };
        // A native reallocation may copy every initialized element once.
        // Admit that finite copy bound before asking for the new block.
        if let Err(error) = self.poll() {
            return Err(error);
        }
        if let Err(error) = self.poll() {
            return Err(error);
        }
        #[cfg(test)]
        if !(self.native)(bytes) {
            return Err(IdentityCopyError::Allocation { requested: bytes });
        }
        if self.storage.is_none() || values.is_empty() {
            let additional = capacity - values.len();
            return reserve_native(values, additional, bytes);
        }
        self.move_to_reserved(values, capacity, bytes)
    }

    // The verified root has no existing entries to move. Descendants use
    // the ordinary path, with one poll for each moved value.
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        final(self).has_storage() == old(self).has_storage(),
        final(self).cancel_scope() == old(self).cancel_scope(),
        final(self).storage_scope() == old(self).storage_scope(),
    ))]
    #[cfg_attr(verus_keep_ghost, verifier::external_body)]
    fn move_to_reserved<T>(
        &mut self,
        values: &mut Vec<T>,
        capacity: usize,
        bytes: usize,
    ) -> Result<(), OperationError<E>> {
        // Allocate before taking the old vector. Moving one element per poll
        // avoids an allocator's opaque bulk reallocation of initialized values.
        let mut replacement = Vec::new();
        replacement
            .try_reserve_exact(capacity)
            .map_err(|_| IdentityCopyError::Allocation { requested: bytes })?;
        let previous = core::mem::take(values);
        for value in previous {
            self.poll()?;
            replacement.push(value);
        }
        *values = replacement;
        Ok(())
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-13")]
    pub(crate) fn vector<T>(
        &mut self,
        retention: ValueRetention,
        initialized_len: usize,
    ) -> Result<Vec<T>, OperationError<E>> {
        let bytes = array_bytes::<T>(initialized_len).map_err(retype)?;
        let mut values = Vec::new();
        if initialized_len != 0 {
            self.initialize_payload(retention, bytes)?;
            self.reserve(&mut values, initialized_len)?;
        }
        Ok(values)
    }

    pub(crate) fn worklist_with_capacity<T>(
        &mut self,
        count: usize,
    ) -> Result<Worklist<T>, OperationError<E>> {
        let lease = self.workspace(count, core::mem::size_of::<T>())?;
        let entries = self.vector(ValueRetention::Temporary, count)?;
        Ok(Worklist { entries, lease })
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub(crate) fn sorted_indices<F>(
        &mut self,
        count: usize,
        mut compare: impl FnMut(usize, usize, &mut Self) -> Result<Ordering, F>,
    ) -> Result<SortedIndices, F>
    where
        F: From<OperationError<E>>,
    {
        let source_lease = self.workspace(count, core::mem::size_of::<usize>())?;
        let _output_lease = self.workspace(count, core::mem::size_of::<usize>())?;
        let mut source = self.vector(ValueRetention::Temporary, count)?;
        let mut output = self.vector(ValueRetention::Temporary, count)?;
        for index in 0..count {
            self.push(&mut source, index)?;
            self.push(&mut output, 0)?;
        }
        let mut width = 1_usize;
        while width < count {
            let mut start = 0;
            while start < count {
                let middle = start.saturating_add(width).min(count);
                let end = middle.saturating_add(width).min(count);
                let (mut left, mut right) = (start, middle);
                for target in &mut output[start..end] {
                    self.poll()?;
                    let take_left = left < middle
                        && (right == end
                            || compare(source[left], source[right], self)? != Ordering::Greater);
                    *target = if take_left {
                        let value = source[left];
                        left += 1;
                        value
                    } else {
                        let value = source[right];
                        right += 1;
                        value
                    };
                }
                start = end;
            }
            core::mem::swap(&mut source, &mut output);
            width = width.saturating_mul(2);
        }
        Ok(SortedIndices {
            indices: source,
            _lease: source_lease,
        })
    }

    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    #[cfg_attr(verus_keep_ghost, verus_spec)]
    pub(crate) fn push<T>(
        &mut self,
        values: &mut Vec<T>,
        value: T,
    ) -> Result<(), OperationError<E>> {
        if let Err(error) = self.prepare_push(values) {
            return Err(error);
        }
        values.push(value);
        Ok(())
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-419-AC-1")]
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        final(self).has_storage() == old(self).has_storage(),
        final(self).cancel_scope() == old(self).cancel_scope(),
        final(self).storage_scope() == old(self).storage_scope(),
        old(values)@.len() == 0
            && crate::verus_kernel_model::vec_capacity(old(values)) == 0
            && result.is_ok() ==> (
                final(values)@ == old(values)@
                && crate::verus_kernel_model::vec_capacity(final(values)) >= 4
            ),
    ))]
    pub(crate) fn prepare_push<T>(&mut self, values: &mut Vec<T>) -> Result<(), OperationError<E>> {
        // Count and layout come before any event of the step (FR-419-4).
        let (bytes, grown) = match push_plan::<T>(values.len(), values.capacity()) {
            Ok(plan) => plan,
            Err(error) => return Err(retype(error)),
        };
        if let Err(error) = self.poll() {
            return Err(error);
        }
        if let Err(error) = self.initialize_payload(ValueRetention::Temporary, bytes) {
            return Err(error);
        }
        if let Some(capacity) = grown {
            return self.reserve(values, capacity);
        }
        Ok(())
    }
}

// Actual allocator admission; Rust permits a larger capacity than requested.
#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result.is_ok() ==> (
        final(values)@ == old(values)@
        && crate::verus_kernel_model::vec_capacity(final(values)) as int
            >= old(values)@.len() + additional as int
    ),
    result.is_err() ==> result == Err(IdentityCopyError::Allocation { requested: bytes }),
))]
#[cfg_attr(verus_keep_ghost, verifier::external_body)]
fn reserve_native<T, E>(
    values: &mut Vec<T>,
    additional: usize,
    bytes: usize,
) -> Result<(), OperationError<E>> {
    values
        .try_reserve_exact(additional)
        .map_err(|_| IdentityCopyError::Allocation { requested: bytes })
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl<E> Traversal<'_, E> {
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        result matches Ok(integer) ==> integer.inline_view() == Some(value as i128)
    ))]
    pub(crate) fn integer_units(
        &mut self,
        value: u64,
    ) -> Result<crate::Integer, OperationError<E>> {
        Ok(crate::Integer::small128(value as i128))
    }
}

impl<'a, E> Traversal<'a, E> {
    #[implements("FR-418-AC-2", "FR-418-AC-6", "FR-418-AC-31")]
    pub(crate) fn bytes(
        &mut self,
        left: &[u8],
        right: &[u8],
    ) -> Result<Ordering, OperationError<E>> {
        for (at, (a, b)) in left.iter().zip(right).enumerate() {
            self.checkpoint(at)?;
            let order = a.cmp(b);
            if order.is_ne() {
                return Ok(order);
            }
        }
        Ok(left.len().cmp(&right.len()))
    }
}

#[implements("FR-418-AC-1")]
pub(crate) fn permitting<T>(
    operation: impl FnOnce(&mut Traversal<'_, Infallible>) -> Result<T, OperationError<Infallible>>,
) -> T {
    match operation(&mut Traversal::new()) {
        Ok(value) => value,
        Err(IdentityCopyError::Policy(never)) => match never {},
        Err(IdentityCopyError::Cancelled(_)) => unreachable!("unbounded copy has no cancel handle"),
        Err(IdentityCopyError::Storage(_)) => unreachable!("unbounded copy has no storage budget"),
        Err(
            IdentityCopyError::Allocation { requested } | IdentityCopyError::Capacity { requested },
        ) => {
            handle_alloc_error(Layout::from_size_align(requested, 1).unwrap_or(Layout::new::<u8>()))
        }
    }
}

/// A public bounded operation always has an explicit physical/cancellation stop channel.
pub(crate) trait BoundedOutput {
    fn stopped(stop: crate::Stop) -> Self;
}
impl<T> BoundedOutput for crate::Outcome<T> {
    fn stopped(stop: crate::Stop) -> Self {
        Self::Stopped(stop)
    }
}
impl<T> BoundedOutput for Result<T, crate::Stop> {
    fn stopped(stop: crate::Stop) -> Self {
        Err(stop)
    }
}
impl<T> BoundedOutput for Result<crate::Outcome<T>, crate::IllTyped> {
    fn stopped(stop: crate::Stop) -> Self {
        Ok(crate::Outcome::Stopped(stop))
    }
}

pub(crate) fn scalar<T: BoundedOutput>(
    bounds: &crate::Bounds,
    operation: impl FnOnce(&mut Traversal<'_, Infallible>) -> Result<T, OperationError<Infallible>>,
) -> T {
    finish(operation(&mut scalar_traversal(bounds)))
}

pub(crate) fn scalar_traversal(bounds: &crate::Bounds) -> Traversal<'_, Infallible> {
    let mut traversal = Traversal::new();
    traversal.observe(bounds.cancel());
    traversal
}

fn finish<T: BoundedOutput>(result: Result<T, OperationError<Infallible>>) -> T {
    match result {
        Ok(result) => result,
        Err(error) => match crate::operation_result::access_stop(error) {
            Ok(stop) => T::stopped(stop),
            Err(never) => crate::identity_copy::eliminate_infallible(never),
        },
    }
}

pub(crate) fn bounded<T: BoundedOutput>(
    bounds: &crate::Bounds,
    storage: &crate::StorageBudget,
    operation: impl FnOnce(&mut Traversal<'_, Infallible>) -> Result<T, OperationError<Infallible>>,
) -> T {
    let mut traversal = owned_traversal(bounds, storage);
    finish(operation(&mut traversal))
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result.cancel_scope() == Some(bounds.cancel_scope_identity()), result.has_storage(),
    result.storage_scope() == Some(crate::verus_kernel_model::storage_identity(storage)),
))]
pub(crate) fn owned_traversal<'a>(
    bounds: &'a crate::Bounds,
    storage: &crate::StorageBudget,
) -> Traversal<'a, Infallible> {
    let mut traversal = Traversal::new();
    traversal.observe(bounds.cancel());
    traversal.storage(storage);
    traversal
}

pub(crate) fn integer_operation<T, E>(
    result: Result<T, crate::IntegerError>,
) -> Result<T, OperationError<E>> {
    result.map_err(|error| match error {
        crate::IntegerError::Cancelled(cause) => IdentityCopyError::Cancelled(cause),
        crate::IntegerError::Allocation { requested } => {
            if core::alloc::Layout::array::<u8>(requested).is_err() {
                IdentityCopyError::Capacity { requested }
            } else {
                IdentityCopyError::Allocation { requested }
            }
        }
        crate::IntegerError::Denied => unreachable!("arithmetic has no storage owner"),
    })
}

/// Storage policy used only by explicit retained copies.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verifier::reject_recursive_types(E))]
pub(crate) struct OwnedCopy<'a, 'p, E> {
    pub(crate) traversal: &'a mut Traversal<'p, E>,
    pub(crate) failure: Option<OperationError<E>>,
}

impl<E> OwnedCopy<'_, '_, E> {
    fn retain(
        &mut self,
        result: Result<(), OperationError<E>>,
    ) -> Result<(), crate::ReservationDenied> {
        match result {
            Ok(()) => Ok(()),
            Err(error) => {
                self.failure = Some(error);
                Err(crate::ReservationDenied)
            }
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl<E> OwnedCopy<'_, '_, E> {
    #[implements("FR-418-AC-2", "FR-418-AC-4")]
    #[cfg_attr(verus_keep_ghost, verus_spec(output => ensures
        match result {
            Ok(value) => output == Ok(value),
            Err(_) => output.is_err(),
        }
    ))]
    pub(crate) fn finish<T>(
        &mut self,
        result: Result<T, crate::IntegerError>,
    ) -> Result<T, OperationError<E>> {
        match result {
            Ok(value) => Ok(value),
            Err(error) => Err(self.finish_failure(error)),
        }
    }

    #[cfg_attr(verus_keep_ghost, verifier::external_body)]
    fn finish_failure(&mut self, error: crate::IntegerError) -> OperationError<E> {
        match error {
            crate::IntegerError::Cancelled(cause) => IdentityCopyError::Cancelled(cause),
            crate::IntegerError::Denied => self
                .failure
                .take()
                .expect("denied adapter retains the caller refusal"),
            crate::IntegerError::Allocation { requested } => {
                if core::alloc::Layout::array::<u8>(requested).is_err() {
                    IdentityCopyError::Capacity { requested }
                } else {
                    IdentityCopyError::Allocation { requested }
                }
            }
        }
    }
}

impl<E> crate::IntegerDecimalBudget for OwnedCopy<'_, '_, E> {}

impl<E> crate::Reservation for OwnedCopy<'_, '_, E> {
    fn reserve_block(
        &mut self,
        bytes: usize,
    ) -> Result<Option<crate::StorageLease>, crate::ReservationDenied> {
        let result = (|| {
            let Some(storage) = &self.traversal.storage else {
                self.traversal.block(bytes)?;
                return Ok(None);
            };
            let requested = u64::try_from(bytes)
                .map_err(|_| IdentityCopyError::Capacity { requested: bytes })?;
            let lease = storage
                .reserve(requested)
                .map(Some)
                .map_err(|stop| match stop {
                    crate::Stop::Physical(cause) => IdentityCopyError::Storage(cause),
                    crate::Stop::ValueLimit { .. }
                    | crate::Stop::Cancelled { .. }
                    | crate::Stop::Semantic(_) => {
                        unreachable!("storage budget returns only a physical stop")
                    }
                })?;
            self.traversal.block(bytes)?;
            Ok(lease)
        })();
        match result {
            Ok(lease) => Ok(lease),
            Err(error) => {
                self.failure = Some(error);
                Err(crate::ReservationDenied)
            }
        }
    }

    fn initialize_payload(
        &mut self,
        retention: ValueRetention,
        initialized_bytes: usize,
    ) -> Result<(), crate::ReservationDenied> {
        let result = self
            .traversal
            .initialize_payload(retention, initialized_bytes);
        self.retain(result)
    }

    fn initialize_integer(
        &mut self,
        previous_limbs32: usize,
        initialized_limbs32: usize,
    ) -> Result<(), crate::ReservationDenied> {
        let result = self
            .traversal
            .initialize_integer(previous_limbs32, initialized_limbs32);
        self.retain(result)
    }
    #[implements("FR-418-AC-2", "FR-418-AC-4")]
    fn reserve(&mut self, bytes: usize) -> Result<(), crate::ReservationDenied> {
        let result = (|| {
            // Integer blocks contain u32 limbs. Check their native layout before
            // the policy, even though the integer owner's historical error
            // envelope combines native capacity and allocation failures.
            let _ = array_bytes::<u32>(bytes / 4).map_err(retype)?;
            self.traversal.poll()?;
            #[cfg(test)]
            if !(self.traversal.native)(bytes) {
                return Err(IdentityCopyError::Allocation { requested: bytes });
            }
            Ok(())
        })();
        self.retain(result)
    }
    #[implements("FR-418-AC-2")]
    fn poll(&mut self) -> Result<(), crate::ReservationDenied> {
        let result = self.traversal.poll();
        self.retain(result)
    }
}

/// The bytes of one new element and the doubled capacity when the vector is
/// full, with count and layout checked before any traversal event.
#[implements("FR-419-AC-1")]
#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result matches Ok((bytes, grown)) ==> (
        bytes == crate::verus_kernel_model::element_bytes::<T>()
        && if len != capacity { grown.is_none() } else {
            grown.is_some() && grown.unwrap() as int == if len < 2 { 4 } else { len as int * 2 }
        }
    ),
))]
fn push_plan<T>(
    len: usize,
    capacity: usize,
) -> Result<(usize, Option<usize>), IdentityCopyError<Infallible>> {
    let bytes = match array_bytes::<T>(1) {
        Ok(bytes) => bytes,
        Err(error) => return Err(error),
    };
    if len != capacity {
        return Ok((bytes, None));
    }
    let minimum = if len < 2 { 2 } else { len };
    let Some(grown) = minimum.checked_mul(2) else {
        return Err(IdentityCopyError::Capacity {
            requested: usize::MAX,
        });
    };
    match array_bytes::<T>(grown) {
        Ok(_) => Ok((bytes, Some(grown))),
        Err(error) => Err(error),
    }
}
