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
    /// Bounded mechanical work, in component or fixed-width arithmetic steps.
    Work {
        /// Number of steps admitted by this request.
        units: u64,
    },
    /// The full size of the next native storage block.
    Reserve {
        /// Bytes requested from the allocator, without refunds on release.
        bytes: usize,
    },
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
    native: fn(usize) -> bool,
}

impl<'a, E> Funding<'a, E> {
    pub(crate) fn new(policy: &'a mut dyn FnMut(ValueFundingRequest) -> Result<(), E>) -> Self {
        Self {
            policy,
            native: |_| true,
        }
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn absolute(
        &mut self,
        value: &crate::Integer,
    ) -> Result<crate::Integer, ValueFundingError<E>> {
        self.work(1)?;
        let mut adapter = NumericReservation {
            funding: self,
            failure: None,
        };
        let result = value.abs_reserved(&mut adapter);
        adapter.finish(result)
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn shift_left(
        &mut self,
        value: &crate::Integer,
        shift: u64,
    ) -> Result<crate::Integer, ValueFundingError<E>> {
        self.work(1)?;
        if value.is_zero() {
            return Ok(crate::Integer::zero());
        }
        let factor = self.power(&crate::Integer::from(2_i64), shift)?;
        self.multiply(value, &factor)
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn shift_right(
        &mut self,
        value: &crate::Integer,
        shift: u64,
    ) -> Result<crate::Integer, ValueFundingError<E>> {
        self.work(1)?;
        if !value.is_negative() && shift >= value.magnitude_bits() {
            return Ok(crate::Integer::zero());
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
        self.work(1)?;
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

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn copy_integer(
        &mut self,
        value: &crate::Integer,
    ) -> Result<crate::Integer, ValueFundingError<E>> {
        let mut adapter = NumericReservation {
            funding: self,
            failure: None,
        };
        let result = value.try_clone_with_budget(&mut adapter);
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

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn power(
        &mut self,
        base: &crate::Integer,
        exponent: u64,
    ) -> Result<crate::Integer, ValueFundingError<E>> {
        let mut adapter = NumericReservation {
            funding: self,
            failure: None,
        };
        let result = base.pow_reserved(&crate::Integer::from(exponent), &mut adapter);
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
    pub(crate) fn work(&mut self, units: u64) -> Result<(), ValueFundingError<E>> {
        (self.policy)(ValueFundingRequest::Work { units }).map_err(IdentityCopyError::Policy)
    }

    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn block(&mut self, bytes: usize) -> Result<(), ValueFundingError<E>> {
        (self.policy)(ValueFundingRequest::Reserve { bytes }).map_err(IdentityCopyError::Policy)?;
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
        self.work(crate::accounting::length_amount(values.len()))?;
        (self.policy)(ValueFundingRequest::Reserve { bytes }).map_err(IdentityCopyError::Policy)?;
        if !(self.native)(bytes) {
            return Err(IdentityCopyError::Allocation { requested: bytes });
        }
        values
            .try_reserve_exact(capacity - values.len())
            .map_err(|_| IdentityCopyError::Allocation { requested: bytes })
    }

    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn push<T>(
        &mut self,
        values: &mut Vec<T>,
        value: T,
    ) -> Result<(), ValueFundingError<E>> {
        self.work(1)?;
        if values.len() == values.capacity() {
            let capacity =
                values
                    .len()
                    .max(2)
                    .checked_mul(2)
                    .ok_or(IdentityCopyError::Capacity {
                        requested: usize::MAX,
                    })?;
            self.reserve(values, capacity)?;
        }
        values.push(value);
        Ok(())
    }

    #[implements("FR-418-AC-2", "FR-418-AC-6")]
    pub(crate) fn bytes(
        &mut self,
        left: &[u8],
        right: &[u8],
    ) -> Result<Ordering, ValueFundingError<E>> {
        for (a, b) in left.iter().zip(right) {
            self.work(1)?;
            let order = a.cmp(b);
            if order.is_ne() {
                return Ok(order);
            }
        }
        self.work(1)?;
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
        Err(
            IdentityCopyError::Allocation { requested } | IdentityCopyError::Capacity { requested },
        ) => {
            handle_alloc_error(Layout::from_size_align(requested, 1).unwrap_or(Layout::new::<u8>()))
        }
    }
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

impl<E> crate::IntegerDecimalBudget for NumericReservation<'_, '_, E> {
    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    fn work(&mut self, units: u64) -> Result<(), crate::ReservationDenied> {
        let result = self.funding.work(units);
        self.retain(result)
    }
}

impl<E> crate::Reservation for NumericReservation<'_, '_, E> {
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
    fn mechanical_work(&mut self, units: u64) -> Result<(), crate::ReservationDenied> {
        let result = self.funding.work(units);
        self.retain(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ix_trace_rs::trace;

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
}
