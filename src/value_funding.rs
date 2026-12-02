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

    #[implements("FR-418-AC-2", "FR-418-AC-3")]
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

    #[implements("FR-418-AC-2")]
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

impl<E> Funding<'_, E> {
    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn variant_equal(
        &mut self,
        left: &crate::VariantId,
        right: &crate::VariantId,
    ) -> Result<bool, ValueFundingError<E>> {
        Ok(left.owner().compare_funded(right.owner(), self)?.is_eq()
            && self
                .bytes(left.case().as_bytes(), right.case().as_bytes())?
                .is_eq())
    }

    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn unit_equal(
        &mut self,
        left: &crate::UnitId,
        right: &crate::UnitId,
    ) -> Result<bool, ValueFundingError<E>> {
        self.work(1)?;
        match (left, right) {
            (crate::UnitId::Declared(a), crate::UnitId::Declared(b)) => {
                Ok(a.compare_funded(b, self)?.is_eq())
            }
            (crate::UnitId::Compound(a), crate::UnitId::Compound(b)) => {
                if a.len() != b.len() {
                    return Ok(false);
                }
                for ((a, x), (b, y)) in a.iter().zip(b.iter()) {
                    self.work(1)?;
                    if a.compare_funded(b, self)?.is_ne() || x.compare_funded(y, self)?.is_ne() {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn effective_compare(
        &mut self,
        left: &crate::EffectiveId,
        right: &crate::EffectiveId,
    ) -> Result<Ordering, ValueFundingError<E>> {
        self.work(1)?;
        let (a, b) = (left.owner_chain(), right.owner_chain());
        let order = a.len().cmp(&b.len());
        if order.is_ne() {
            return Ok(order);
        }
        for (a, b) in a.iter().zip(b) {
            self.work(1)?;
            let order = self.bytes(a.package().as_bytes(), b.package().as_bytes())?;
            if order.is_ne() {
                return Ok(order);
            }
            let order = self.bytes(a.node().as_bytes(), b.node().as_bytes())?;
            if order.is_ne() {
                return Ok(order);
            }
        }
        Ok(Ordering::Equal)
    }

    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn reference_compare(
        &mut self,
        left: &crate::ObjectReference,
        right: &crate::ObjectReference,
    ) -> Result<Ordering, ValueFundingError<E>> {
        let order = left
            .universe()
            .root_type()
            .compare_funded(right.universe().root_type(), self)?;
        if order.is_ne() {
            return Ok(order);
        }
        let order = self.effective_compare(left.object_type(), right.object_type())?;
        if order.is_ne() {
            return Ok(order);
        }
        self.bytes(
            left.object().as_str().as_bytes(),
            right.object().as_str().as_bytes(),
        )
    }

    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn interval_equal(
        &mut self,
        left: &crate::IntegerInterval,
        right: &crate::IntegerInterval,
    ) -> Result<bool, ValueFundingError<E>> {
        Ok(left.lower().compare_funded(right.lower(), self)?.is_eq()
            && left.upper().compare_funded(right.upper(), self)?.is_eq())
    }

    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn rational_domain_equal(
        &mut self,
        left: &crate::RationalDomain,
        right: &crate::RationalDomain,
    ) -> Result<bool, ValueFundingError<E>> {
        Ok(self.interval_equal(left.numerator(), right.numerator())?
            && self.interval_equal(left.denominator(), right.denominator())?)
    }

    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn decimal_type_equal(
        &mut self,
        left: &crate::DecimalType,
        right: &crate::DecimalType,
    ) -> Result<bool, ValueFundingError<E>> {
        Ok(left.lower().compare_funded(right.lower(), self)?.is_eq()
            && left.upper().compare_funded(right.upper(), self)?.is_eq()
            && left.min_scale() == right.min_scale()
            && left.max_scale() == right.max_scale()
            && left.rounding() == right.rounding())
    }

    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn quantity_equal(
        &mut self,
        left: &crate::Quantity,
        right: &crate::Quantity,
    ) -> Result<bool, ValueFundingError<E>> {
        // Quantity derives equality in magnitude, unit field order.
        Ok(left
            .magnitude()
            .numerator()
            .compare_funded(right.magnitude().numerator(), self)?
            .is_eq()
            && left
                .magnitude()
                .denominator()
                .compare_funded(right.magnitude().denominator(), self)?
                .is_eq()
            && self.unit_equal(left.unit(), right.unit())?)
    }

    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn bounded_quantity_equal(
        &mut self,
        left: &crate::BoundedQuantityType,
        right: &crate::BoundedQuantityType,
    ) -> Result<bool, ValueFundingError<E>> {
        if !self.unit_equal(left.unit(), right.unit())? {
            return Ok(false);
        }
        for (a, b) in [(left.min(), right.min()), (left.max(), right.max())] {
            self.work(1)?;
            match (a, b) {
                (Some(a), Some(b)) if self.quantity_equal(a, b)? => {}
                (None, None) => {}
                _ => return Ok(false),
            }
        }
        Ok(true)
    }

    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn carried_quantity_equal(
        &mut self,
        left: &crate::CarriedQuantityType,
        right: &crate::CarriedQuantityType,
    ) -> Result<bool, ValueFundingError<E>> {
        use crate::QuantityCarrier;
        if !self.unit_equal(left.unit(), right.unit())? {
            return Ok(false);
        }
        self.work(1)?;
        match (left.carrier(), right.carrier()) {
            (QuantityCarrier::Decimal(a), QuantityCarrier::Decimal(b)) => {
                self.decimal_type_equal(a, b)
            }
            (
                QuantityCarrier::Integer {
                    domain: a,
                    rounding: x,
                },
                QuantityCarrier::Integer {
                    domain: b,
                    rounding: y,
                },
            ) => Ok(self.interval_equal(a, b)? && x == y),
            (QuantityCarrier::Rational(a), QuantityCarrier::Rational(b)) => {
                self.rational_domain_equal(a, b)
            }
            _ => Ok(false),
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
