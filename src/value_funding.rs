// SPDX-License-Identifier: AGPL-3.0-or-later
//! Mechanical admission shared by the value operation owners (FR-418).

use alloc::alloc::{handle_alloc_error, Layout};
use alloc::vec::Vec;
use core::cmp::Ordering;
use core::convert::Infallible;
use ix_trace_rs::implements;

use crate::identity_copy::{array_bytes, retype, IdentityCopyError};

/// One mechanical operation, requested before its execution.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ValueFundingRequest {
    /// Actual newly initialized numeric length, independent of capacity.
    InitializeInteger {
        /// Already initialized prefix of this buffer, zero for a whole copy.
        previous_limbs32: usize,
        /// Newly initialized base-2^32 limbs, including high-zero work limbs.
        /// For 64-bit logical limbs charge the difference between rounded
        /// previous-plus-new and previous lengths, times eight bytes.
        initialized_limbs32: usize,
    },
    /// Actual newly initialized nonnumeric native buffer length. Container
    /// entries describe newly occupied native slots; separately owned child
    /// buffers have their own events. Moving an owned value or replacing an
    /// initialized slot does not initialize its retained length again.
    InitializePayload {
        /// Whether the initialized bytes are temporary workspace or kept in the result.
        retention: ValueRetention,
        /// Bytes initialized, excluding an existing prefix moved during growth.
        initialized_bytes: usize,
    },
    /// The full size of the next native storage block.
    Reserve {
        /// Bytes requested from the allocator, without refunds on release.
        bytes: usize,
    },
}

/// Lifetime role of a newly initialized nonnumeric buffer.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ValueRetention {
    /// Workspace released before the operation returns.
    Temporary,
    /// Bytes retained by the operation's returned value.
    Kept,
}

/// Original caller refusal, impossible capacity, or admitted allocator failure.
pub type ValueFundingError<E> = IdentityCopyError<E>;

/// Compare borrowed octets in native lexicographic order through the caller's
/// original policy. Each byte and the final length comparison is admitted
/// before execution; no owned string or value wrapper is constructed.
#[implements("FR-418-AC-2", "FR-418-AC-6")]
pub fn compare_bytes_with_funding<E>(
    left: &[u8],
    right: &[u8],
    before: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
) -> Result<Ordering, ValueFundingError<E>> {
    Funding::new(before).bytes(left, right)
}

pub(crate) struct Funding<'a, E> {
    policy: &'a mut dyn FnMut(ValueFundingRequest) -> Result<(), E>,
    pub(crate) native: fn(usize) -> bool,
    cancel: Option<crate::Cancel>,
    storage: Option<crate::StorageBudget>,
}

pub(crate) struct SortedIndices {
    indices: Vec<usize>,
    _lease: Option<crate::StorageLease>,
}

/// Iterative traversal storage with a lease covering the allocated capacity.
pub(crate) struct Worklist<T> {
    entries: Vec<T>,
    lease: Option<crate::StorageLease>,
}

impl<T> Worklist<T> {
    pub(crate) fn new() -> Self {
        Self {
            entries: Vec::new(),
            lease: None,
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(crate) fn pop(&mut self) -> Option<T> {
        self.entries.pop()
    }
}

impl core::ops::Deref for SortedIndices {
    type Target = [usize];

    fn deref(&self) -> &Self::Target {
        &self.indices
    }
}

impl<'a, E> Funding<'a, E> {
    pub(crate) fn new(policy: &'a mut dyn FnMut(ValueFundingRequest) -> Result<(), E>) -> Self {
        Self {
            policy,
            native: |_| true,
            cancel: None,
            storage: None,
        }
    }

    pub(crate) fn observe(&mut self, cancel: crate::Cancel) {
        self.cancel = Some(cancel);
    }

    pub(crate) fn storage(&mut self, storage: &crate::StorageBudget) {
        self.storage = Some(storage.clone());
    }

    pub(crate) fn workspace(
        &self,
        count: usize,
        bytes_per_item: usize,
    ) -> Result<Option<crate::StorageLease>, ValueFundingError<E>> {
        let bytes = count
            .checked_mul(bytes_per_item)
            .ok_or(IdentityCopyError::Capacity {
                requested: usize::MAX,
            })?;
        let Some(storage) = &self.storage else {
            return Ok(None);
        };
        let bytes =
            u64::try_from(bytes).map_err(|_| IdentityCopyError::Capacity { requested: bytes })?;
        storage.reserve(bytes).map(Some).map_err(|stop| match stop {
            crate::Stop::Physical(cause) => IdentityCopyError::Storage(cause),
            crate::Stop::ValueLimit { .. }
            | crate::Stop::Cancelled { .. }
            | crate::Stop::Semantic(_) => {
                unreachable!("storage budget returns only a physical stop")
            }
        })
    }

    pub(crate) fn grow_workspace(
        &self,
        lease: &mut Option<crate::StorageLease>,
        additional: usize,
    ) -> Result<(), ValueFundingError<E>> {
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

    pub(crate) fn push_pending<T>(
        &mut self,
        pending: &mut Worklist<T>,
        value: T,
    ) -> Result<(), ValueFundingError<E>> {
        let (_, growth) =
            push_plan::<T>(pending.entries.len(), pending.entries.capacity()).map_err(retype)?;
        if let Some(capacity) = growth {
            let bytes = array_bytes::<T>(capacity).map_err(retype)?;
            if let Some(lease) = &mut pending.lease {
                let bytes = u64::try_from(bytes)
                    .map_err(|_| IdentityCopyError::Capacity { requested: bytes })?;
                lease.resize(bytes).map_err(|stop| match stop {
                    crate::Stop::Physical(cause) => IdentityCopyError::Storage(cause),
                    crate::Stop::ValueLimit { .. }
                    | crate::Stop::Cancelled { .. }
                    | crate::Stop::Semantic(_) => {
                        unreachable!("storage budget returns only a physical stop")
                    }
                })?;
            } else {
                pending.lease = self.workspace(capacity, core::mem::size_of::<T>())?;
            }
        }
        self.push(&mut pending.entries, value)
    }

    #[implements("FR-418-AC-11", "FR-418-AC-13")]
    pub(crate) fn initialize_payload(
        &mut self,
        retention: ValueRetention,
        initialized_bytes: usize,
    ) -> Result<(), ValueFundingError<E>> {
        (self.policy)(ValueFundingRequest::InitializePayload {
            retention,
            initialized_bytes,
        })
        .map_err(IdentityCopyError::Policy)
    }
    #[implements("FR-418-AC-11")]
    pub(crate) fn initialize_integer(
        &mut self,
        previous_limbs32: usize,
        initialized_limbs32: usize,
    ) -> Result<(), ValueFundingError<E>> {
        (self.policy)(ValueFundingRequest::InitializeInteger {
            previous_limbs32,
            initialized_limbs32,
        })
        .map_err(IdentityCopyError::Policy)
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn absolute(
        &mut self,
        value: &crate::Integer,
    ) -> Result<crate::Integer, ValueFundingError<E>> {
        self.poll()?;
        let mut adapter = NumericReservation {
            funding: self,
            failure: None,
        };
        let result = value.abs_reserved(&mut adapter);
        adapter.finish(result)
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9", "FR-418-AC-11")]
    pub(crate) fn shift_left(
        &mut self,
        value: &crate::Integer,
        shift: u64,
    ) -> Result<crate::Integer, ValueFundingError<E>> {
        self.poll()?;
        if value.is_zero() {
            return self.integer_units(0);
        }
        let factor = self.power(&crate::Integer::from(2_i64), shift)?;
        self.multiply(value, &factor)
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9", "FR-418-AC-11")]
    pub(crate) fn shift_right(
        &mut self,
        value: &crate::Integer,
        shift: u64,
    ) -> Result<crate::Integer, ValueFundingError<E>> {
        self.poll()?;
        if !value.is_negative() && shift >= value.magnitude_bits() {
            return self.integer_units(0);
        }
        let factor = self.power(&crate::Integer::from(2_i64), shift)?;
        let divisor = crate::NonZeroInteger::from_proven_nonzero(&factor);
        self.divide_floor(value, divisor)
            .map(|(quotient, _)| quotient)
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn boxed<T>(
        &mut self,
        value: T,
    ) -> Result<alloc::boxed::Box<T>, ValueFundingError<E>> {
        let bytes = core::mem::size_of::<T>();
        self.poll()?;
        // The already initialized value moves into Box; this is not another
        // initialization or adoption of its payload.
        if bytes != 0 {
            self.block(bytes)?;
        }
        trybox::or_drop(value).map_err(|_| IdentityCopyError::Allocation { requested: bytes })
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn add(
        &mut self,
        left: &crate::Integer,
        right: &crate::Integer,
    ) -> Result<crate::Integer, ValueFundingError<E>> {
        let mut adapter = NumericReservation {
            funding: self,
            failure: None,
        };
        let result = left.add_reserved(right, &mut adapter);
        adapter.finish(result)
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn subtract(
        &mut self,
        left: &crate::Integer,
        right: &crate::Integer,
    ) -> Result<crate::Integer, ValueFundingError<E>> {
        let mut adapter = NumericReservation {
            funding: self,
            failure: None,
        };
        let result = left.sub_reserved(right, &mut adapter);
        adapter.finish(result)
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn copy_rational(
        &mut self,
        value: &crate::Rational,
    ) -> Result<crate::Rational, ValueFundingError<E>> {
        let mut adapter = NumericReservation {
            funding: self,
            failure: None,
        };
        let result = value.try_clone_with_budget(&mut adapter);
        adapter.finish(result)
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn copy_unit(
        &mut self,
        value: &crate::UnitId,
    ) -> Result<crate::UnitId, ValueFundingError<E>> {
        let mut adapter = NumericReservation {
            funding: self,
            failure: None,
        };
        let result = value.try_clone_with_budget(&mut adapter);
        adapter.finish(result)
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    pub(crate) fn copy_decimal(
        &mut self,
        value: &crate::Decimal,
    ) -> Result<crate::Decimal, ValueFundingError<E>> {
        let mut adapter = NumericReservation {
            funding: self,
            failure: None,
        };
        let result = value.try_clone_with_budget(&mut adapter);
        adapter.finish(result)
    }
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    pub(crate) fn copy_quantity(
        &mut self,
        value: &crate::Quantity,
    ) -> Result<crate::Quantity, ValueFundingError<E>> {
        let mut adapter = NumericReservation {
            funding: self,
            failure: None,
        };
        let result = value.try_clone_with_budget(&mut adapter);
        adapter.finish(result)
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn copy_integer(
        &mut self,
        value: &crate::Integer,
    ) -> Result<crate::Integer, ValueFundingError<E>> {
        let mut adapter = NumericReservation {
            funding: self,
            failure: None,
        };
        let result = value.copy_reserved(&mut adapter);
        adapter.finish(result)
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn divide_floor(
        &mut self,
        value: &crate::Integer,
        by: crate::NonZeroInteger<'_>,
    ) -> Result<(crate::Integer, crate::Integer), ValueFundingError<E>> {
        let mut adapter = NumericReservation {
            funding: self,
            failure: None,
        };
        let result = value.div_mod_floor_reserved(by, &mut adapter);
        adapter.finish(result)
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9", "FR-418-AC-11")]
    pub(crate) fn power(
        &mut self,
        base: &crate::Integer,
        exponent: u64,
    ) -> Result<crate::Integer, ValueFundingError<E>> {
        let exponent = self.integer_units(exponent)?;
        self.power_integer(base, &exponent)
    }
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    pub(crate) fn power_integer(
        &mut self,
        base: &crate::Integer,
        exponent: &crate::Integer,
    ) -> Result<crate::Integer, ValueFundingError<E>> {
        let mut adapter = NumericReservation {
            funding: self,
            failure: None,
        };
        let result = base.pow_reserved(exponent, &mut adapter);
        adapter.finish(result)
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn multiply(
        &mut self,
        left: &crate::Integer,
        right: &crate::Integer,
    ) -> Result<crate::Integer, ValueFundingError<E>> {
        let mut adapter = NumericReservation {
            funding: self,
            failure: None,
        };
        let result = left.mul_reserved(right, &mut adapter);
        adapter.finish(result)
    }

    #[implements("FR-418-AC-2", "FR-418-AC-3", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn poll(&mut self) -> Result<(), ValueFundingError<E>> {
        if let Some(cancel) = &self.cancel {
            if cancel.poll() {
                if let Some(cause) = cancel.cause() {
                    return Err(IdentityCopyError::Cancelled(cause));
                }
            }
        }
        Ok(())
    }

    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn block(&mut self, bytes: usize) -> Result<(), ValueFundingError<E>> {
        (self.policy)(ValueFundingRequest::Reserve { bytes }).map_err(IdentityCopyError::Policy)?;
        #[cfg(test)]
        native_trace::allocate();
        if !(self.native)(bytes) {
            return Err(IdentityCopyError::Allocation { requested: bytes });
        }
        Ok(())
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4")]
    pub(crate) fn reserve<T>(
        &mut self,
        values: &mut Vec<T>,
        capacity: usize,
    ) -> Result<(), ValueFundingError<E>> {
        if capacity <= values.capacity() {
            return Ok(());
        }
        let bytes = array_bytes::<T>(capacity).map_err(retype)?;
        // A native reallocation may copy every initialized element once.
        // Admit that finite copy bound before asking for the new block.
        self.poll()?;
        (self.policy)(ValueFundingRequest::Reserve { bytes }).map_err(IdentityCopyError::Policy)?;
        #[cfg(test)]
        native_trace::allocate();
        if !(self.native)(bytes) {
            return Err(IdentityCopyError::Allocation { requested: bytes });
        }
        values
            .try_reserve_exact(capacity - values.len())
            .map_err(|_| IdentityCopyError::Allocation { requested: bytes })
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11", "FR-418-AC-13")]
    pub(crate) fn vector<T>(
        &mut self,
        retention: ValueRetention,
        initialized_len: usize,
    ) -> Result<Vec<T>, ValueFundingError<E>> {
        let bytes = array_bytes::<T>(initialized_len).map_err(retype)?;
        let mut values = Vec::new();
        if initialized_len != 0 {
            self.initialize_payload(retention, bytes)?;
            self.reserve(&mut values, initialized_len)?;
        }
        Ok(values)
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    pub(crate) fn sorted_indices<F>(
        &mut self,
        count: usize,
        mut compare: impl FnMut(usize, usize, &mut Self) -> Result<Ordering, F>,
    ) -> Result<SortedIndices, F>
    where
        F: From<ValueFundingError<E>>,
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
    pub(crate) fn push<T>(
        &mut self,
        values: &mut Vec<T>,
        value: T,
    ) -> Result<(), ValueFundingError<E>> {
        self.prepare_push(values)?;
        values.push(value);
        self.wrote();
        Ok(())
    }

    /// Marks a completed native write in a test trace; nothing in production.
    pub(crate) fn wrote(&self) {
        #[cfg(test)]
        native_trace::write();
    }

    /// Marks the end of a step that performs no write (a worklist pop), in a
    /// test trace; nothing in production.
    pub(crate) fn step_ended(&self) {
        #[cfg(test)]
        native_trace::step_end();
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11", "FR-419-AC-4")]
    pub(crate) fn prepare_push<T>(
        &mut self,
        values: &mut Vec<T>,
    ) -> Result<(), ValueFundingError<E>> {
        // Count and layout come before any event of the step (FR-419-4).
        let (bytes, grown) = push_plan::<T>(values.len(), values.capacity()).map_err(retype)?;
        self.poll()?;
        self.initialize_payload(ValueRetention::Temporary, bytes)?;
        if let Some(capacity) = grown {
            self.reserve(values, capacity)?;
        }
        Ok(())
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    pub(crate) fn integer_units(
        &mut self,
        value: u64,
    ) -> Result<crate::Integer, ValueFundingError<E>> {
        self.poll()?;
        self.initialize_integer(0, (64 - value.leading_zeros()).max(1).div_ceil(32) as usize)?;
        Ok(crate::Integer::from(value))
    }

    #[implements("FR-418-AC-2", "FR-418-AC-6")]
    pub(crate) fn bytes(
        &mut self,
        left: &[u8],
        right: &[u8],
    ) -> Result<Ordering, ValueFundingError<E>> {
        for (a, b) in left.iter().zip(right) {
            self.poll()?;
            let order = a.cmp(b);
            if order.is_ne() {
                return Ok(order);
            }
        }
        self.poll()?;
        Ok(left.len().cmp(&right.len()))
    }
}

#[implements("FR-418-AC-1")]
pub(crate) fn permitting<T>(
    operation: impl FnOnce(&mut Funding<'_, Infallible>) -> Result<T, ValueFundingError<Infallible>>,
) -> T {
    match operation(&mut Funding::new(&mut |_| Ok(()))) {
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

pub(crate) fn bounded<T>(
    bounds: &crate::Bounds,
    storage: &crate::StorageBudget,
    operation: impl FnOnce(&mut Funding<'_, Infallible>) -> Result<T, ValueFundingError<Infallible>>,
) -> T {
    permitting(|funding| {
        funding.observe(bounds.cancel().clone());
        funding.storage(storage);
        operation(funding)
    })
}

/// Adapter only for the existing storage-only numeric interface. It retains
/// the first typed refusal; it owns neither counters nor an entitlement.
pub(crate) struct NumericReservation<'a, 'p, E> {
    pub(crate) funding: &'a mut Funding<'p, E>,
    pub(crate) failure: Option<ValueFundingError<E>>,
}

impl<E> NumericReservation<'_, '_, E> {
    fn retain(
        &mut self,
        result: Result<(), ValueFundingError<E>>,
    ) -> Result<(), crate::ReservationDenied> {
        match result {
            Ok(()) => Ok(()),
            Err(error) => {
                self.failure = Some(error);
                Err(crate::ReservationDenied)
            }
        }
    }
    #[implements("FR-418-AC-2", "FR-418-AC-4")]
    pub(crate) fn finish<T>(
        &mut self,
        result: Result<T, crate::IntegerReserveError>,
    ) -> Result<T, ValueFundingError<E>> {
        match result {
            Ok(value) => Ok(value),
            Err(crate::IntegerReserveError::Denied) => Err(self
                .failure
                .take()
                .expect("denied adapter retains the caller refusal")),
            Err(crate::IntegerReserveError::Allocation { requested }) => {
                if core::alloc::Layout::array::<u8>(requested).is_err() {
                    Err(IdentityCopyError::Capacity { requested })
                } else {
                    Err(IdentityCopyError::Allocation { requested })
                }
            }
        }
    }
}

impl<E> crate::IntegerDecimalBudget for NumericReservation<'_, '_, E> {}

impl<E> crate::Reservation for NumericReservation<'_, '_, E> {
    fn reserve_block(
        &mut self,
        bytes: usize,
    ) -> Result<Option<crate::StorageLease>, crate::ReservationDenied> {
        let result = (|| {
            self.funding.block(bytes)?;
            let Some(storage) = &self.funding.storage else {
                return Ok(None);
            };
            let requested = u64::try_from(bytes)
                .map_err(|_| IdentityCopyError::Capacity { requested: bytes })?;
            storage
                .reserve(requested)
                .map(Some)
                .map_err(|stop| match stop {
                    crate::Stop::Physical(cause) => IdentityCopyError::Storage(cause),
                    crate::Stop::ValueLimit { .. }
                    | crate::Stop::Cancelled { .. }
                    | crate::Stop::Semantic(_) => {
                        unreachable!("storage budget returns only a physical stop")
                    }
                })
        })();
        match result {
            Ok(lease) => Ok(lease),
            Err(error) => {
                self.failure = Some(error);
                Err(crate::ReservationDenied)
            }
        }
    }
    #[implements("FR-418-AC-11")]
    fn initialize_payload(
        &mut self,
        retention: ValueRetention,
        initialized_bytes: usize,
    ) -> Result<(), crate::ReservationDenied> {
        let result = self
            .funding
            .initialize_payload(retention, initialized_bytes);
        self.retain(result)
    }
    #[implements("FR-418-AC-11")]
    fn initialize_integer(
        &mut self,
        previous_limbs32: usize,
        initialized_limbs32: usize,
    ) -> Result<(), crate::ReservationDenied> {
        let result = self
            .funding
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
            (self.funding.policy)(ValueFundingRequest::Reserve { bytes })
                .map_err(IdentityCopyError::Policy)?;
            if !(self.funding.native)(bytes) {
                return Err(IdentityCopyError::Allocation { requested: bytes });
            }
            Ok(())
        })();
        self.retain(result)
    }
    #[implements("FR-418-AC-2")]
    fn poll(&mut self) -> Result<(), crate::ReservationDenied> {
        let result = self.funding.poll();
        self.retain(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ix_trace_rs::trace;

    #[trace("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    #[test]
    fn fixed_zero_shift_and_runtime_exponent_payloads_are_admitted_before_creation() {
        for left in [false, true] {
            let mut events = Vec::new();
            let mut callback = |event| {
                events.push(event);
                Ok::<_, &'static str>(())
            };
            let mut funding = Funding::new(&mut callback);
            funding.native = |_| panic!("inline zero has no allocation");
            let result = if left {
                funding.shift_left(&crate::Integer::zero(), 123)
            } else {
                funding.shift_right(&crate::Integer::zero(), 123)
            };
            assert_eq!(result, Ok(crate::Integer::zero()));
            assert_eq!(
                events,
                [
                    ValueFundingRequest::Work { units: 1 },
                    ValueFundingRequest::Work { units: 1 },
                    ValueFundingRequest::InitializeInteger {
                        previous_limbs32: 0,
                        initialized_limbs32: 1
                    }
                ]
            );
        }
        let mut events = Vec::new();
        let mut callback = |event| {
            events.push(event);
            if matches!(event, ValueFundingRequest::InitializeInteger { .. }) {
                Err("exponent init")
            } else {
                Ok(())
            }
        };
        let mut funding = Funding::new(&mut callback);
        funding.native = |_| panic!("denied exponent never reaches arithmetic allocation");
        assert_eq!(
            funding.power(&crate::Integer::from(2_i64), 13),
            Err(IdentityCopyError::Policy("exponent init"))
        );
        assert_eq!(
            events,
            [
                ValueFundingRequest::Work { units: 1 },
                ValueFundingRequest::InitializeInteger {
                    previous_limbs32: 0,
                    initialized_limbs32: 1
                }
            ]
        );
    }

    #[trace("FR-418-AC-4")]
    #[test]
    fn capacity_is_refused_before_policy_and_allocator() {
        let mut requests = Vec::new();
        let mut callback = |request| {
            requests.push(request);
            Ok::<_, ()>(())
        };
        let mut funding = Funding::new(&mut callback);
        funding.native = |_| panic!("impossible capacity never reaches native allocator");
        let mut values = Vec::<u64>::new();
        assert_eq!(
            funding.reserve(&mut values, usize::MAX),
            Err(IdentityCopyError::Capacity {
                requested: usize::MAX
            })
        );
        let impossible = (isize::MAX as usize / 8) + 1;
        assert_eq!(
            funding.reserve(&mut values, impossible),
            Err(IdentityCopyError::Capacity {
                requested: impossible * 8
            })
        );
        assert_eq!(values.capacity(), 0);
        assert!(requests.is_empty());
    }

    #[trace("FR-418-AC-2", "FR-418-AC-4")]
    #[test]
    fn reservation_denial_precedes_native_request_and_keeps_typed_cause() {
        let mut callback = |_| Err("original refusal");
        let mut funding = Funding::new(&mut callback);
        funding.native = |_| panic!("policy denied before the native request");
        let mut values = Vec::<u64>::new();
        assert_eq!(
            funding.reserve(&mut values, 3),
            Err(IdentityCopyError::Policy("original refusal"))
        );
        assert_eq!(values.capacity(), 0);
    }

    #[trace("FR-418-AC-4")]
    #[test]
    fn admitted_native_failure_retains_requested_block_and_borrowed_inputs() {
        let left = crate::Rational::new(
            crate::Integer::one()
                .shifted_left(160)
                .add(&crate::Integer::one()),
            crate::Integer::from(3_i64),
        )
        .unwrap();
        let right = crate::Rational::new(
            crate::Integer::one().shifted_left(160),
            crate::Integer::from(3_i64),
        )
        .unwrap();
        let mut requests = Vec::new();
        let mut callback = |request| {
            requests.push(request);
            Ok::<_, ()>(())
        };
        let mut funding = Funding::new(&mut callback);
        funding.native = |_| false;
        let result = left.compare_funded(&right, &mut funding);
        let Some(ValueFundingRequest::Reserve { bytes }) = requests.last() else {
            panic!("numeric owner must request actual product storage");
        };
        assert_eq!(
            result,
            Err(IdentityCopyError::Allocation { requested: *bytes })
        );
        assert!(left > right);
    }

    #[cfg(feature = "funding-replay")]
    #[trace("FR-419-AC-8")]
    #[test]
    fn push_owner_keeps_step_order_with_native_actions_marked() {
        use native_trace as trace;
        trace::start();
        let mut policy = |request| {
            trace::event(request);
            Ok::<(), ()>(())
        };
        let mut funding = Funding::new(&mut policy);
        let mut values: Vec<u64> = Vec::new();
        // The first push grows (Work, Initialize, Work, Reserve, allocate,
        // write); the second has room (Work, Initialize, write).
        funding.push(&mut values, 1).unwrap();
        funding.push(&mut values, 2).unwrap();
        let steps = trace::finish();
        assert_eq!(steps.len(), 9);
        crate::funding_replay::assert_step_order(&steps, trace::class);
    }

    #[trace("FR-419-AC-4")]
    #[test]
    fn push_checks_count_and_layout_before_its_first_event() {
        // A full vector whose doubled count overflows, and one whose doubled
        // block is an impossible layout, are refused by the plan that
        // `prepare_push` computes before its first event.
        assert!(matches!(
            push_plan::<u64>(usize::MAX, usize::MAX),
            Err(IdentityCopyError::Capacity { .. })
        ));
        let half = isize::MAX as usize / 8;
        assert!(matches!(
            push_plan::<u64>(half, half),
            Err(IdentityCopyError::Capacity { .. })
        ));
        assert_eq!(push_plan::<u64>(3, 8), Ok((8, None)));
        assert_eq!(push_plan::<u64>(0, 0), Ok((8, Some(4))));
        let mut values: Vec<u64> = Vec::new();
        let mut events = Vec::new();
        let mut policy = |event| {
            events.push(event);
            Ok::<(), ()>(())
        };
        Funding::new(&mut policy).prepare_push(&mut values).unwrap();
        assert!(matches!(
            events.first(),
            Some(ValueFundingRequest::Work { .. })
        ));
    }
}

/// A thread-local log of caller events and native actions, so tests can check
/// step order on real owners (FR-419).
#[cfg(test)]
pub(crate) mod native_trace {
    use alloc::vec::Vec;
    use core::cell::RefCell;

    use super::ValueFundingRequest;

    #[derive(Clone, Debug, PartialEq)]
    pub(crate) enum Step {
        Event(ValueFundingRequest),
        Allocate,
        Write,
        End,
    }

    std::thread_local! {
        static LOG: RefCell<Option<Vec<Step>>> = const { RefCell::new(None) };
    }

    fn push(step: Step) {
        LOG.with(|log| {
            if let Some(log) = log.borrow_mut().as_mut() {
                log.push(step);
            }
        });
    }

    pub(crate) fn allocate() {
        push(Step::Allocate);
    }

    pub(crate) fn write() {
        push(Step::Write);
    }

    pub(crate) fn step_end() {
        push(Step::End);
    }

    pub(crate) fn event(request: ValueFundingRequest) {
        push(Step::Event(request));
    }

    /// Start recording on this thread, discarding any earlier log.
    pub(crate) fn start() {
        LOG.with(|log| *log.borrow_mut() = Some(Vec::new()));
    }

    /// Stop recording and return the log.
    pub(crate) fn finish() -> Vec<Step> {
        LOG.with(|log| log.borrow_mut().take().unwrap_or_default())
    }

    #[cfg(feature = "funding-replay")]
    pub(crate) fn class(step: &Step) -> Option<crate::funding_replay::StepClass> {
        use crate::funding_replay::StepClass;
        Some(match step {
            Step::Event(ValueFundingRequest::Work { .. }) => StepClass::Work,
            Step::Event(
                ValueFundingRequest::InitializeInteger { .. }
                | ValueFundingRequest::InitializePayload { .. },
            ) => StepClass::Retain,
            Step::Event(ValueFundingRequest::Reserve { .. }) => StepClass::Capacity,
            Step::Allocate => StepClass::Allocate,
            Step::Write => StepClass::Write,
            Step::End => StepClass::StepEnd,
        })
    }
}

/// The bytes of one new element and the doubled capacity when the vector is
/// full, with count and layout checked before any funding event.
#[implements("FR-419-AC-4")]
fn push_plan<T>(
    len: usize,
    capacity: usize,
) -> Result<(usize, Option<usize>), IdentityCopyError<Infallible>> {
    let bytes = array_bytes::<T>(1)?;
    if len != capacity {
        return Ok((bytes, None));
    }
    let grown = len
        .max(2)
        .checked_mul(2)
        .ok_or(IdentityCopyError::Capacity {
            requested: usize::MAX,
        })?;
    array_bytes::<T>(grown)?;
    Ok((bytes, Some(grown)))
}
