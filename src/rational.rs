// SPDX-License-Identifier: AGPL-3.0-or-later
//! Canonical exact rationals (QSpec FR-140 loss records).
//!
//! `Rational`'s arithmetic (`add`/`sub`/`neg`/`mul`/`div`/`pow`,
//! `divided_by_power_of_ten`/`divided_by_power_of_two`) is unmetered and
//! exact, the same discipline [`crate::integer::Integer`]'s own arithmetic
//! carries: a caller admits the operation through the shared accounting
//! schedule before calling it.
//! `divided_by_power_of_ten`/`divided_by_power_of_two` take a
//! caller-supplied exponent with no bound of their own, so an uncharged call
//! can build an arbitrarily large `BigInt`; callers bound or charge the
//! exponent first, exactly as [`Integer::pow`](crate::integer::Integer::pow)
//! and [`Integer::shifted_left`](crate::integer::Integer::shifted_left)
//! already require of their own callers.

#[cfg(kani)]
mod agreement;

use core::cmp::Ordering;
use core::fmt;
use ix_trace_rs::implements;

use crate::accounting_v2::{
    AdmissionResult, BulkPhase, Cursor, EventDescriptor, EventKind, GrantRequest, PreflightOutcome,
    PreflightStop, SizeIncrement,
};
use crate::integer::{
    Integer, IntegerDecimalBudget, IntegerInterval, IntegerReserveError, NonZeroInteger,
};
use crate::numeric::ArithmeticOperator;
use crate::reservation::{Reservation, ReservationDenied};

/// A reduced rational: positive denominator, `gcd(numerator, denominator) = 1`,
/// and zero is exactly `0/1`. Construction is the only way to obtain one.
#[derive(Debug, Eq)]
pub struct Rational {
    numerator: Integer,
    denominator: Integer,
}

/// A rational with a zero denominator was requested.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("zero rational denominator")]
pub struct ZeroDenominator;

/// Reserved rational construction refused its denominator or storage.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[implements("FR-416-AC-4")]
pub enum RationalReserveError {
    /// The denominator was zero, before any storage request.
    #[error(transparent)]
    ZeroDenominator(#[from] ZeroDenominator),
    /// The caller denied storage or the allocator refused an admitted block.
    #[error(transparent)]
    Reserve(#[from] IntegerReserveError),
}

/// A cursor-based rational normalization stopped before producing a value.
#[doc(hidden)]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RationalV2Error {
    /// The denominator is zero; no accounting event was committed.
    ZeroDenominator(ZeroDenominator),
    /// A logical grant, cancellation or cursor-shape failure stopped execution.
    Admission(AdmissionResult),
    /// Pre-route cancellation or semantic-size checks stopped execution.
    Preflight(PreflightStop),
    /// Cancellation was observed during a bounded physical chunk.
    CancellationObserved,
    /// The checked reference envelope cannot be represented by host counters.
    SizeOverflow,
    /// The reserved mathematical kernel or physical allocator failed.
    Kernel(RationalReserveError),
    /// The kernel requested more canonical scratch capacity than the proved bound.
    CapacityBoundExceeded,
}

impl Rational {
    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn equal_funded<E>(
        &self,
        other: &Self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<bool, crate::ValueFundingError<E>> {
        Ok(self
            .numerator
            .compare_funded(&other.numerator, funding)?
            .is_eq()
            && self
                .denominator
                .compare_funded(&other.denominator, funding)?
                .is_eq())
    }
}

impl Rational {
    #[implements("FR-379-AC-8")]
    pub(crate) fn retained_bytes(&self) -> usize {
        self.numerator
            .retained_bytes()
            .saturating_add(self.denominator.retained_bytes())
    }

    /// Normalize `numerator/denominator`, refusing a zero denominator.
    pub fn new(numerator: Integer, denominator: Integer) -> Result<Self, ZeroDenominator> {
        if denominator.is_zero() {
            return Err(ZeroDenominator);
        }
        Ok(Self::reduce(numerator, denominator))
    }

    /// Normalize a rational with the v2 reference Euclidean reduction kernel.
    ///
    /// The caller must admit the v2 `RationalGcd` reference envelope before
    /// entering this value-dependent algorithm. [`Self::v2_gcd_work_units`]
    /// computes that envelope from the maximum operand bit length. Scratch and
    /// output storage are still requested through `reservation`; this method
    /// does not select a logical event locus or commit v2 work grants. A v2
    /// owner must do those steps through its `Cursor` before calling here.
    ///
    /// This is the reservation-only mathematical kernel. Accounted callers
    /// should use [`Self::new_v2`] so the work envelope and result retention
    /// are admitted through their canonical cursor.
    #[implements("FR-416-AC-2", "FR-416-AC-4", "FR-418-AC-2")]
    pub fn new_v2_reserved(
        numerator: &Integer,
        denominator: &Integer,
        reservation: &mut (impl Reservation + ?Sized),
    ) -> Result<Self, RationalReserveError> {
        if denominator.is_zero() {
            return Err(ZeroDenominator.into());
        }

        // QSL-4874's reference path is Euclid over non-negative magnitudes,
        // using base-2 long division for each remainder.
        let mut left = numerator.abs_reserved(reservation)?;
        let mut right = denominator.abs_reserved(reservation)?;
        while !right.is_zero() {
            let divisor =
                NonZeroInteger::try_from(&right).expect("positive Euclidean divisor is nonzero");
            let (_, remainder) = left.div_mod_floor_reserved(divisor, reservation)?;
            left = right;
            right = remainder;
        }

        let divisor =
            NonZeroInteger::try_from(&left).expect("a nonzero denominator gives a nonzero gcd");
        let mut reduced_numerator = numerator.exact_div_reserved(divisor, reservation)?;
        let mut reduced_denominator = denominator.exact_div_reserved(divisor, reservation)?;
        if reduced_denominator.is_negative() {
            let minus_one = Integer::from(-1_i64);
            reduced_numerator = reduced_numerator.mul_reserved(&minus_one, reservation)?;
            reduced_denominator = reduced_denominator.mul_reserved(&minus_one, reservation)?;
        }
        Ok(Self {
            numerator: reduced_numerator,
            denominator: reduced_denominator,
        })
    }

    /// Number of v2 `RationalGcd` work grants for the reference envelope.
    ///
    /// `max_operand_bits` is the larger canonical magnitude bit length; zero
    /// is treated as one. The reference contract grants one block per 256
    /// bit-update slots in `64 * (b + 1)^3`. `None` means checked arithmetic
    /// cannot represent the full envelope and the caller must refuse before
    /// running the kernel.
    #[doc = "This planner is part of the unreleased v2 reference policy."]
    #[implements("FR-416-AC-2", "FR-416-AC-4")]
    pub const fn v2_gcd_work_units(max_operand_bits: u64) -> Option<u64> {
        let b = if max_operand_bits == 0 {
            1
        } else {
            max_operand_bits
        };
        let Some(width) = b.checked_add(1) else {
            return None;
        };
        let Some(square) = width.checked_mul(width) else {
            return None;
        };
        let Some(cube) = square.checked_mul(width) else {
            return None;
        };
        let Some(slots) = cube.checked_mul(64) else {
            return None;
        };
        let Some(rounded) = slots.checked_add(255) else {
            return None;
        };
        Some(rounded / 256)
    }

    /// Canonical scratch capacity for the v2 Euclidean reference route.
    ///
    /// The returned byte count is a total across the operation, so temporary
    /// buffers released before completion do not reduce it. `None` means the
    /// conservative bound cannot be represented by the host counters.
    #[doc = "This planner is part of the unreleased v2 reference policy."]
    #[implements("FR-416-AC-2", "FR-416-AC-4")]
    pub const fn v2_gcd_capacity_bytes(max_operand_bits: u64) -> Option<u64> {
        let b = if max_operand_bits == 0 {
            1
        } else {
            max_operand_bits
        };
        let limbs = b.div_ceil(32);
        let digits = limbs.div_ceil(2);
        let Some(divisions) = b.checked_mul(2) else {
            return None;
        };
        let Some(divisions) = divisions.checked_add(2) else {
            return None;
        };
        let Some(division_digits) = digits.checked_mul(16) else {
            return None;
        };
        let Some(division_bytes) = division_digits.checked_add(16) else {
            return None;
        };
        let Some(division_capacity) = divisions.checked_mul(division_bytes) else {
            return None;
        };
        let Some(abs_capacity) = limbs.checked_mul(8) else {
            return None;
        };
        let Some(sign_limbs) = limbs.checked_add(1) else {
            return None;
        };
        let Some(sign_capacity) = sign_limbs.checked_mul(8) else {
            return None;
        };
        let Some(base_capacity) = abs_capacity.checked_add(sign_capacity) else {
            return None;
        };
        division_capacity.checked_add(base_capacity)
    }

    /// Reduce borrowed `numerator/denominator` through the caller's one
    /// accounting cursor. The full size-derived scratch and compute envelopes
    /// are admitted before entering the value-dependent Euclidean kernel; the
    /// result-retention event commits only after successful normalization.
    #[doc(hidden)]
    #[implements("FR-416-AC-2", "FR-416-AC-4", "FR-418-AC-2")]
    #[allow(clippy::result_large_err)]
    pub fn new_v2(
        numerator: &Integer,
        denominator: &Integer,
        cursor: &mut Cursor<'_>,
        next_pending: EventDescriptor,
        reservation: &mut (impl Reservation + ?Sized),
    ) -> Result<Self, RationalV2Error> {
        if denominator.is_zero() {
            return Err(RationalV2Error::ZeroDenominator(ZeroDenominator));
        }

        let bits = numerator.magnitude_bits().max(denominator.magnitude_bits());
        let sizes = alloc::vec![SizeIncrement {
            kind: crate::accounting::LimitKind::IntegerBits,
            amount: bits,
        }];
        let capacity_bytes = grant_rational_gcd_schedule(bits, sizes, cursor, None)?;

        let value =
            run_rational_v2_kernel(numerator, denominator, cursor, reservation, capacity_bytes)?;

        commit_rational_result_retention(cursor, next_pending)?;
        Ok(value)
    }

    /// Normalize borrowed `numerator/denominator`, admitting every temporary
    /// and result limb block through the caller's existing `reservation`.
    /// The result is reduced with a positive denominator; zero is `0/1`.
    /// Neither input is changed or cloned. Zero and inline arithmetic request
    /// no storage, except where an intermediate exceeds the inline range.
    ///
    /// The optional [`Reservation::mechanical_work`] and
    /// [`Reservation::initialize_integer`] hooks admit native limb work and
    /// actual initialized numeric length, including canonical zero's inline
    /// `0/1` parts. Their defaults permit without a debit or cancellation poll,
    /// so a storage-only reservation still controls only allocation. A
    /// reservation retains its precise denial cause externally;
    /// [`crate::ReservationDenied`] itself carries no cause.
    ///
    /// # Errors
    ///
    /// [`RationalReserveError::ZeroDenominator`] before any storage request
    /// for a zero denominator, including `0/0`. [`RationalReserveError::Reserve`]
    /// preserves the Integer owner's denial or allocation details. Failure
    /// returns no partial rational and releases temporary storage; prior
    /// reservation admissions are not refunded.
    #[implements(
        "FR-416-AC-1",
        "FR-416-AC-2",
        "FR-416-AC-3",
        "FR-416-AC-4",
        "FR-416-AC-5",
        "FR-418-AC-2",
        "FR-418-AC-9",
        "FR-418-AC-11"
    )]
    pub fn new_reserved(
        numerator: &Integer,
        denominator: &Integer,
        reservation: &mut (impl Reservation + ?Sized),
    ) -> Result<Self, RationalReserveError> {
        if denominator.is_zero() {
            return Err(ZeroDenominator.into());
        }
        if numerator.is_zero() {
            reservation
                .mechanical_work(1)
                .map_err(|_| IntegerReserveError::Denied)?;
            reservation
                .initialize_integer(0, 1)
                .map_err(|_| IntegerReserveError::Denied)?;
            return Self::from_integer_reserved(Integer::zero(), reservation).map_err(Into::into);
        }
        let divisor = numerator.gcd_reserved(denominator, reservation)?;
        // Divide both parts by a gcd with the denominator's sign. In particular,
        // this avoids unreserved negation of a large part or inline minimum.
        let divisor = if denominator.is_negative() {
            divisor.mul_reserved(&Integer::from(-1_i64), reservation)?
        } else {
            divisor
        };
        // The nonzero denominator makes the gcd nonzero; its sign is immaterial.
        let divisor = NonZeroInteger::from_proven_nonzero(&divisor);
        Ok(Self {
            numerator: numerator.exact_div_reserved(divisor, reservation)?,
            denominator: denominator.exact_div_reserved(divisor, reservation)?,
        })
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn normalize_funded<E>(
        numerator: &Integer,
        denominator: &Integer,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Result<Self, ZeroDenominator>, crate::ValueFundingError<E>> {
        funding.work(1)?;
        let mut adapter = crate::value_funding::NumericReservation {
            funding,
            failure: None,
        };
        match Self::new_reserved(numerator, denominator, &mut adapter) {
            Ok(value) => Ok(Ok(value)),
            Err(RationalReserveError::ZeroDenominator(error)) => Ok(Err(error)),
            Err(RationalReserveError::Reserve(error)) => adapter.finish(Err(error)),
        }
    }

    /// Copy the original numerator and denominator through a caller budget.
    /// The stored fraction is preserved as-is; this does not reduce or
    /// otherwise reconstruct it.
    #[implements("FR-390-AC-10")]
    pub fn try_clone_with_budget(
        &self,
        budget: &mut (impl IntegerDecimalBudget + ?Sized),
    ) -> Result<Self, IntegerReserveError> {
        budget.work(1).map_err(|_| IntegerReserveError::Denied)?;
        Ok(Self {
            numerator: self.numerator.try_clone_with_budget(budget)?,
            denominator: self.denominator.try_clone_with_budget(budget)?,
        })
    }

    /// A rational from the parts of an existing one, kept as they are: the
    /// caller copied them from a normalized rational, so nothing is reduced.
    pub(crate) fn from_copied_parts(numerator: Integer, denominator: Integer) -> Self {
        Self {
            numerator,
            denominator,
        }
    }

    /// Reduce a fraction whose denominator is known to be nonzero.
    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    fn reduce(numerator: Integer, denominator: Integer) -> Self {
        crate::value_funding::permitting(|funding| {
            Self::normalize_funded(&numerator, &denominator, funding)
        })
        .expect("reduce receives a proven nonzero denominator")
    }

    /// The exact integer `value/1`.
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    pub fn from_integer(value: Integer) -> Self {
        crate::value_funding::permitting(|funding| Self::from_integer_funded(value, funding))
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    pub(crate) fn from_integer_funded<E>(
        value: Integer,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Self, crate::ValueFundingError<E>> {
        let mut adapter = crate::value_funding::NumericReservation {
            funding,
            failure: None,
        };
        let result = Self::from_integer_reserved(value, &mut adapter);
        adapter.finish(result)
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    fn from_integer_reserved(
        value: Integer,
        reservation: &mut (impl Reservation + ?Sized),
    ) -> Result<Self, IntegerReserveError> {
        reservation
            .mechanical_work(1)
            .map_err(|_| IntegerReserveError::Denied)?;
        reservation
            .initialize_integer(0, 1)
            .map_err(|_| IntegerReserveError::Denied)?;
        Ok(Self {
            numerator: value,
            denominator: Integer::one(),
        })
    }

    /// Reduced signed numerator.
    pub fn numerator(&self) -> &Integer {
        &self.numerator
    }

    /// Reduced positive denominator.
    pub fn denominator(&self) -> &Integer {
        &self.denominator
    }

    /// Whether the value is an integer.
    pub fn is_integer(&self) -> bool {
        self.denominator == Integer::one()
    }

    /// The exact value `self / 10^exponent`. Callers bound or charge
    /// `exponent` before calling.
    pub fn divided_by_power_of_ten(&self, exponent: u64) -> Self {
        let denominator = self.denominator.mul(&Integer::power_of_ten(exponent));
        let divisor = self.numerator.gcd(&denominator);
        // The positive denominator times 10^exponent stays positive, so its
        // gcd is nonzero even when the numerator is zero.
        let divisor = NonZeroInteger::from_proven_nonzero(&divisor);
        Self {
            numerator: self.numerator.exact_div(divisor),
            denominator: denominator.exact_div(divisor),
        }
    }

    /// Whether the value is zero.
    pub fn is_zero(&self) -> bool {
        self.numerator.is_zero()
    }

    /// The exact value `self / 2^exponent` (IEEE exact conversions). Total:
    /// the power-of-two denominator is never zero. Callers bound or charge
    /// `exponent` before calling.
    pub fn divided_by_power_of_two(&self, exponent: u64) -> Self {
        let power = Integer::from_big(num_bigint::BigInt::from(1_u8) << exponent);
        Self::reduce(self.numerator.clone(), self.denominator.mul(&power))
    }

    /// `maxparts(r)` from the shared accounting schedule.
    pub fn max_part_bits(&self) -> u64 {
        self.numerator
            .magnitude_bits()
            .max(self.denominator.magnitude_bits())
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn arithmetic_parts_funded<E>(
        operation: crate::RationalArithmetic<'_>,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<(Integer, Integer), crate::ValueFundingError<E>> {
        use crate::RationalArithmetic;
        Ok(match operation {
            RationalArithmetic::Add(left, right) => {
                let first = funding.multiply(left.numerator(), right.denominator())?;
                let second = funding.multiply(right.numerator(), left.denominator())?;
                (
                    funding.add(&first, &second)?,
                    funding.multiply(left.denominator(), right.denominator())?,
                )
            }
            RationalArithmetic::Subtract(left, right) => {
                let first = funding.multiply(left.numerator(), right.denominator())?;
                let second = funding.multiply(right.numerator(), left.denominator())?;
                (
                    funding.subtract(&first, &second)?,
                    funding.multiply(left.denominator(), right.denominator())?,
                )
            }
            RationalArithmetic::Multiply(left, right) => (
                funding.multiply(left.numerator(), right.numerator())?,
                funding.multiply(left.denominator(), right.denominator())?,
            ),
            RationalArithmetic::Divide(left, right) => (
                funding.multiply(left.numerator(), right.denominator())?,
                funding.multiply(left.denominator(), right.numerator())?,
            ),
            RationalArithmetic::Negate(operand) => (
                funding.subtract(&Integer::zero(), operand.numerator())?,
                funding.copy_integer(operand.denominator())?,
            ),
        })
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    fn arithmetic_unlimited(operation: crate::RationalArithmetic<'_>) -> Self {
        crate::value_funding::permitting(|funding| Self::arithmetic_funded(operation, funding))
    }

    /// Exact `self + other`. Unmetered; a caller charges before calling.
    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub fn add(&self, other: &Self) -> Self {
        Self::arithmetic_unlimited(crate::RationalArithmetic::Add(self, other))
    }

    /// Exact `self - other`. Unmetered; a caller charges before calling.
    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub fn sub(&self, other: &Self) -> Self {
        Self::arithmetic_unlimited(crate::RationalArithmetic::Subtract(self, other))
    }

    /// Exact `-self`.
    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub fn neg(&self) -> Self {
        crate::value_funding::permitting(|funding| self.neg_funded(funding))
    }

    /// Exact `self × other`. Unmetered; a caller charges before calling.
    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub fn mul(&self, other: &Self) -> Self {
        Self::arithmetic_unlimited(crate::RationalArithmetic::Multiply(self, other))
    }

    /// Exact `self / other`, or None for a zero divisor. Unmetered; a
    /// caller charges before calling.
    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub fn div(&self, other: &Self) -> Option<Self> {
        crate::value_funding::permitting(|funding| self.div_funded(other, funding))
    }

    /// Exact raw addition, admitting native work/storage without semantic Meter charges.
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub fn add_with_funding<E>(
        &self,
        other: &Self,
        before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<Self, crate::ValueFundingError<E>> {
        Self::arithmetic_funded(
            crate::RationalArithmetic::Add(self, other),
            &mut crate::value_funding::Funding::new(before),
        )
    }

    /// Exact raw subtraction, admitting native work/storage without semantic Meter charges.
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub fn sub_with_funding<E>(
        &self,
        other: &Self,
        before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<Self, crate::ValueFundingError<E>> {
        Self::arithmetic_funded(
            crate::RationalArithmetic::Subtract(self, other),
            &mut crate::value_funding::Funding::new(before),
        )
    }

    /// Exact raw multiplication, admitting native work/storage without semantic Meter charges.
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub fn mul_with_funding<E>(
        &self,
        other: &Self,
        before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<Self, crate::ValueFundingError<E>> {
        Self::arithmetic_funded(
            crate::RationalArithmetic::Multiply(self, other),
            &mut crate::value_funding::Funding::new(before),
        )
    }

    /// Exact raw division, retaining None for a zero divisor.
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub fn div_with_funding<E>(
        &self,
        other: &Self,
        before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<Option<Self>, crate::ValueFundingError<E>> {
        self.div_funded(other, &mut crate::value_funding::Funding::new(before))
    }
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub(crate) fn div_funded<E>(
        &self,
        other: &Self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Option<Self>, crate::ValueFundingError<E>> {
        funding.work(1)?;
        if other.is_zero() {
            return Ok(None);
        }
        Self::arithmetic_funded(crate::RationalArithmetic::Divide(self, other), funding).map(Some)
    }
    /// Exact raw negation without semantic Meter charges.
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub fn neg_with_funding<E>(
        &self,
        before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<Self, crate::ValueFundingError<E>> {
        self.neg_funded(&mut crate::value_funding::Funding::new(before))
    }
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn neg_funded<E>(
        &self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Self, crate::ValueFundingError<E>> {
        let (numerator, denominator) =
            Self::arithmetic_parts_funded(crate::RationalArithmetic::Negate(self), funding)?;
        Ok(Self {
            numerator,
            denominator,
        })
    }
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn arithmetic_funded<E>(
        operation: crate::RationalArithmetic<'_>,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Self, crate::ValueFundingError<E>> {
        let (numerator, denominator) = Self::arithmetic_parts_funded(operation, funding)?;
        Ok(Self::normalize_funded(&numerator, &denominator, funding)?
            .expect("rational operation has a proven nonzero denominator"))
    }
    /// Exact self^exponent, or None for zero raised to a negative power.
    /// Callers bound the result size before calling.
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub fn pow(&self, exponent: &Integer) -> Option<Self> {
        crate::value_funding::permitting(|funding| self.pow_funded(exponent, funding))
    }
    /// Raw Integer-exponent power with native admission and no scalar charges.
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub fn pow_with_funding<E>(
        &self,
        exponent: &Integer,
        before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<Option<Self>, crate::ValueFundingError<E>> {
        self.pow_funded(exponent, &mut crate::value_funding::Funding::new(before))
    }
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn pow_funded<E>(
        &self,
        exponent: &Integer,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Option<Self>, crate::ValueFundingError<E>> {
        let numerator = funding.power_integer(&self.numerator, exponent)?;
        let denominator = funding.power_integer(&self.denominator, exponent)?;
        funding.work(1)?;
        if exponent.is_negative() {
            funding.work(1)?;
            if numerator.is_zero() {
                return Ok(None);
            }
            Self::normalize_funded(&denominator, &numerator, funding).map(Result::ok)
        } else {
            Self::normalize_funded(&numerator, &denominator, funding).map(Result::ok)
        }
    }
    /// Reduced-part native equality without cross-product allocation or
    /// additional semantic Meter charges.
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub fn same_with_funding<E>(
        &self,
        other: &Self,
        before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<bool, crate::ValueFundingError<E>> {
        self.equal_funded(other, &mut crate::value_funding::Funding::new(before))
    }

    /// Borrowed native rational ordering without scalar Meter charges.
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub fn compare_with_funding<E>(
        &self,
        other: &Self,
        before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<Ordering, crate::ValueFundingError<E>> {
        self.compare_funded(other, &mut crate::value_funding::Funding::new(before))
    }
}

impl Rational {
    #[implements("FR-418-AC-1", "FR-418-AC-2", "FR-418-AC-4")]
    pub(crate) fn compare_funded<E>(
        &self,
        other: &Self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Ordering, crate::ValueFundingError<E>> {
        let mut reservation = crate::value_funding::NumericReservation {
            funding,
            failure: None,
        };
        // Denominators are positive, so cross multiplication preserves order.
        let left = self
            .numerator
            .mul_reserved(&other.denominator, &mut reservation);
        let left = reservation.finish(left)?;
        let right = other
            .numerator
            .mul_reserved(&self.denominator, &mut reservation);
        let right = reservation.finish(right)?;
        left.compare_funded(&right, reservation.funding)
    }
}

/// The work grants of the `RationalGcd` envelope for operands of at most
/// `bits` bits: its capacity blocks then its compute blocks.
pub(crate) fn rational_gcd_schedule_grants(bits: u64) -> Result<u64, RationalV2Error> {
    let work_blocks = Rational::v2_gcd_work_units(bits).ok_or(RationalV2Error::SizeOverflow)?;
    let capacity_blocks = Rational::v2_gcd_capacity_bytes(bits)
        .ok_or(RationalV2Error::SizeOverflow)?
        .div_ceil(512);
    capacity_blocks
        .checked_add(work_blocks)
        .ok_or(RationalV2Error::SizeOverflow)
}

/// Grant the capacity and compute blocks of the `RationalGcd` envelope for
/// operands of at most `bits` bits, carrying `sizes` on the first grant.
/// The last grant names `terminal` as the next pending event, or the result
/// retention when there is none. Returns the canonical scratch capacity the
/// kernel may request.
#[allow(clippy::result_large_err)]
pub(crate) fn grant_rational_gcd_schedule(
    bits: u64,
    sizes: alloc::vec::Vec<SizeIncrement>,
    cursor: &mut Cursor<'_>,
    terminal: Option<&EventDescriptor>,
) -> Result<usize, RationalV2Error> {
    let work_blocks = Rational::v2_gcd_work_units(bits).ok_or(RationalV2Error::SizeOverflow)?;
    let capacity_bytes =
        Rational::v2_gcd_capacity_bytes(bits).ok_or(RationalV2Error::SizeOverflow)?;
    let capacity_blocks = capacity_bytes.div_ceil(512);
    let capacity_bytes =
        usize::try_from(capacity_bytes).map_err(|_| RationalV2Error::SizeOverflow)?;

    for block in 0..capacity_blocks {
        let (next_kind, next_block) = if block + 1 < capacity_blocks {
            (
                EventKind::BulkCapacity(BulkPhase::RationalGcd),
                Some(block + 1),
            )
        } else {
            (EventKind::BulkCompute(BulkPhase::RationalGcd), Some(0))
        };
        grant_rational_bulk_block(
            cursor,
            EventKind::BulkCapacity(BulkPhase::RationalGcd),
            block,
            next_kind,
            next_block,
            if block == 0 {
                sizes.clone()
            } else {
                alloc::vec::Vec::new()
            },
        )?;
    }

    for block in 0..work_blocks {
        if let (true, Some(next)) = (block + 1 == work_blocks, terminal) {
            grant_rational_bulk_block_to(
                cursor,
                EventKind::BulkCompute(BulkPhase::RationalGcd),
                block,
                next.clone(),
                alloc::vec::Vec::new(),
            )?;
            continue;
        }
        let (next_kind, next_block) = if block + 1 < work_blocks {
            (
                EventKind::BulkCompute(BulkPhase::RationalGcd),
                Some(block + 1),
            )
        } else {
            (EventKind::ResultRetention, None)
        };
        grant_rational_bulk_block(
            cursor,
            EventKind::BulkCompute(BulkPhase::RationalGcd),
            block,
            next_kind,
            next_block,
            alloc::vec::Vec::new(),
        )?;
    }
    Ok(capacity_bytes)
}

#[derive(Clone, Copy)]
struct RationalComputePhase {
    kind: BulkPhase,
    blocks: u64,
}

/// Add one ordered compute phase to the fixed-size rational schedule.
#[implements("FR-418-AC-2")]
fn push_rational_compute_phase(
    phases: &mut [RationalComputePhase; 11],
    phase_count: &mut usize,
    kind: BulkPhase,
    blocks: u64,
) {
    phases[*phase_count] = RationalComputePhase { kind, blocks };
    *phase_count += 1;
}

/// The size-derived grants of one rational arithmetic operation, before any
/// grant is made.
pub(crate) struct RationalArithmeticPlan {
    capacity_bytes: usize,
    capacity_blocks: u64,
    phases: [RationalComputePhase; 11],
    phase_count: usize,
    sizes: alloc::vec::Vec<SizeIncrement>,
}

impl RationalArithmeticPlan {
    /// The number of work grants: capacity blocks, then every compute block.
    pub(crate) fn work_grants(&self) -> Option<u64> {
        self.phases[..self.phase_count]
            .iter()
            .try_fold(self.capacity_blocks, |total, phase| {
                total.checked_add(phase.blocks)
            })
    }
}

/// Admit all result/workspace capacity and compute phases for one rational
/// arithmetic operation before entering its value-dependent kernels.
#[implements("FR-418-AC-2")]
#[allow(clippy::result_large_err)]
fn grant_rational_arithmetic_schedule(
    operation: crate::RationalArithmetic<'_>,
    cursor: &mut Cursor<'_>,
) -> Result<usize, RationalV2Error> {
    let plan = plan_rational_arithmetic_schedule(operation)?;
    grant_rational_arithmetic_plan(&plan, cursor, None)
}

/// Derive the grants of `operation` from its operand sizes.
#[implements("FR-418-AC-2")]
#[allow(clippy::result_large_err)]
pub(crate) fn plan_rational_arithmetic_schedule(
    operation: crate::RationalArithmetic<'_>,
) -> Result<RationalArithmeticPlan, RationalV2Error> {
    use crate::RationalArithmetic;

    let (operand_bits, count) = match operation {
        RationalArithmetic::Add(left, right)
        | RationalArithmetic::Subtract(left, right)
        | RationalArithmetic::Multiply(left, right)
        | RationalArithmetic::Divide(left, right) => {
            (left.max_part_bits().max(right.max_part_bits()), 2)
        }
        RationalArithmetic::Negate(operand) => (operand.max_part_bits(), 1),
    };
    let n = operand_bits.div_ceil(32).max(1);
    let a = n
        .checked_mul(2)
        .and_then(|value| value.checked_add(1))
        .ok_or(RationalV2Error::SizeOverflow)?;
    let cross = n.checked_mul(n).ok_or(RationalV2Error::SizeOverflow)?;
    let (gcd_bits, product_count, additive_limbs, copy_work, copy_capacity) = match operation {
        RationalArithmetic::Add(..) | RationalArithmetic::Subtract(..) => (
            operand_bits
                .checked_mul(2)
                .and_then(|value| value.checked_add(1))
                .ok_or(RationalV2Error::SizeOverflow)?,
            3_u64,
            operand_bits
                .checked_mul(2)
                .ok_or(RationalV2Error::SizeOverflow)?
                .div_ceil(32)
                .max(1),
            0_u64,
            0_u64,
        ),
        RationalArithmetic::Multiply(..) | RationalArithmetic::Divide(..) => (
            operand_bits
                .checked_mul(2)
                .ok_or(RationalV2Error::SizeOverflow)?,
            2,
            0,
            0,
            0,
        ),
        RationalArithmetic::Negate(_) => (
            operand_bits,
            0,
            n,
            n,
            if operand_bits <= 127 {
                0
            } else {
                n.checked_mul(4).ok_or(RationalV2Error::SizeOverflow)?
            },
        ),
    };
    let additive_work = if additive_limbs == 0 {
        0
    } else {
        additive_limbs
            .checked_mul(5)
            .and_then(|value| value.checked_add(6))
            .ok_or(RationalV2Error::SizeOverflow)?
    };
    let scratch = mul_scratch_bound_bytes(n).ok_or(RationalV2Error::SizeOverflow)?;
    let multiply_capacity = a
        .checked_mul(4)
        .and_then(|value| value.checked_add(scratch))
        .ok_or(RationalV2Error::SizeOverflow)?;
    let add_capacity = if additive_limbs == 0 {
        0
    } else {
        additive_limbs
            .checked_add(1)
            .and_then(|value| value.checked_mul(4))
            .ok_or(RationalV2Error::SizeOverflow)?
    };
    let gcd_capacity =
        Rational::v2_gcd_capacity_bytes(gcd_bits).ok_or(RationalV2Error::SizeOverflow)?;
    let total_capacity = multiply_capacity
        .checked_mul(product_count)
        .and_then(|value| value.checked_add(add_capacity))
        .and_then(|value| value.checked_add(copy_capacity))
        .and_then(|value| value.checked_add(gcd_capacity))
        .ok_or(RationalV2Error::SizeOverflow)?;
    let capacity_blocks = total_capacity.div_ceil(512);
    let capacity_bytes =
        usize::try_from(total_capacity).map_err(|_| RationalV2Error::SizeOverflow)?;

    let init_blocks = a.div_ceil(256);
    let cross_blocks = cross.div_ceil(256);
    let finish_blocks = a.div_ceil(256);
    let gcd_blocks = Rational::v2_gcd_work_units(gcd_bits).ok_or(RationalV2Error::SizeOverflow)?;
    let mut phases = [RationalComputePhase {
        kind: BulkPhase::RationalGcd,
        blocks: 0,
    }; 11];
    let mut phase_count = 0;
    for _ in 0..product_count {
        push_rational_compute_phase(
            &mut phases,
            &mut phase_count,
            BulkPhase::MultiplyInitialization,
            init_blocks,
        );
        push_rational_compute_phase(
            &mut phases,
            &mut phase_count,
            BulkPhase::MultiplyCrossProduct,
            cross_blocks,
        );
        push_rational_compute_phase(
            &mut phases,
            &mut phase_count,
            BulkPhase::MultiplyFinish,
            finish_blocks,
        );
    }
    if additive_work > 0 {
        push_rational_compute_phase(
            &mut phases,
            &mut phase_count,
            BulkPhase::RationalAddSubtract,
            additive_work.div_ceil(256),
        );
    }
    if copy_work > 0 {
        push_rational_compute_phase(
            &mut phases,
            &mut phase_count,
            BulkPhase::RationalCopy,
            copy_work.div_ceil(256),
        );
    }
    push_rational_compute_phase(
        &mut phases,
        &mut phase_count,
        BulkPhase::RationalGcd,
        gcd_blocks,
    );
    let arithmetic_bits = crate::numeric::rational_arithmetic_bits(operation)
        .to_u64()
        .ok_or(RationalV2Error::SizeOverflow)?;
    let size_amount = operand_bits.max(arithmetic_bits);
    let sizes = alloc::vec![
        SizeIncrement {
            kind: crate::accounting::LimitKind::IntegerBits,
            amount: size_amount,
        },
        SizeIncrement {
            kind: crate::accounting::LimitKind::ValueOccurrences,
            amount: count,
        },
    ];
    Ok(RationalArithmeticPlan {
        capacity_bytes,
        capacity_blocks,
        phases,
        phase_count,
        sizes,
    })
}

/// Make the grants of `plan`. The last grant names `terminal` as the next
/// pending event, or the result retention when there is none. Returns the
/// canonical scratch capacity the kernel may request.
#[implements("FR-418-AC-2")]
#[allow(clippy::result_large_err)]
pub(crate) fn grant_rational_arithmetic_plan(
    plan: &RationalArithmeticPlan,
    cursor: &mut Cursor<'_>,
    terminal: Option<&EventDescriptor>,
) -> Result<usize, RationalV2Error> {
    let RationalArithmeticPlan {
        capacity_bytes,
        capacity_blocks,
        phases,
        phase_count,
        sizes,
    } = plan;
    let (capacity_bytes, capacity_blocks, phase_count) =
        (*capacity_bytes, *capacity_blocks, *phase_count);

    for block in 0..capacity_blocks {
        let (next_kind, next_block) = if block + 1 < capacity_blocks {
            (
                EventKind::BulkCapacity(BulkPhase::RationalCapacity),
                Some(block + 1),
            )
        } else {
            (EventKind::BulkCompute(phases[0].kind), Some(0))
        };
        grant_rational_bulk_block(
            cursor,
            EventKind::BulkCapacity(BulkPhase::RationalCapacity),
            block,
            next_kind,
            next_block,
            if block == 0 {
                sizes.clone()
            } else {
                alloc::vec::Vec::new()
            },
        )?;
    }

    for (index, phase) in phases[..phase_count].iter().enumerate() {
        for block in 0..phase.blocks {
            let kind = EventKind::BulkCompute(phase.kind);
            if let (true, Some(next)) = (
                block + 1 == phase.blocks && index + 1 == phase_count,
                terminal,
            ) {
                grant_rational_bulk_block_to(
                    cursor,
                    kind,
                    block,
                    next.clone(),
                    alloc::vec::Vec::new(),
                )?;
                continue;
            }
            let (next_kind, next_block) = if block + 1 < phase.blocks {
                (kind, Some(block + 1))
            } else if let Some(next) = phases[index + 1..phase_count].first() {
                (EventKind::BulkCompute(next.kind), Some(0))
            } else {
                (EventKind::ResultRetention, None)
            };
            grant_rational_bulk_block(
                cursor,
                kind,
                block,
                next_kind,
                next_block,
                alloc::vec::Vec::new(),
            )?;
        }
    }
    Ok(capacity_bytes)
}

/// A cursor-based rational arithmetic operation stopped before producing a value.
#[doc(hidden)]
#[derive(Clone, Debug, Eq, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum RationalArithmeticV2Error {
    /// The bulk normalization schedule, its grants or its kernel stopped.
    Normalization(RationalV2Error),
    /// The caller's reservation denied storage for an unreduced intermediate.
    Arithmetic(IntegerReserveError),
}

impl From<RationalV2Error> for RationalArithmeticV2Error {
    fn from(error: RationalV2Error) -> Self {
        Self::Normalization(error)
    }
}

/// Evaluate rational arithmetic through the caller's one accounting cursor.
///
/// A zero divisor is `Undefined::DivisionByZero` before any grant. Scalar
/// arithmetic adds no per-operation work debit; the operator's integer-bit
/// and value-occurrence sizes ride on the first normalization grant, and the
/// reduction is admitted as bulk `RationalGcd` grants sized from the
/// unreduced parts. A result outside `domain` is refused before result
/// retention, which commits last.
#[doc(hidden)]
#[implements("FR-416-AC-2", "FR-418-AC-2", "FR-418-AC-4")]
#[allow(clippy::result_large_err)]
pub fn evaluate_rational_arithmetic_v2(
    operation: crate::RationalArithmetic<'_>,
    domain: Option<&RationalDomain>,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<crate::Outcome<Rational>, RationalArithmeticV2Error> {
    use crate::RationalArithmetic;

    if cursor.observe_cancellation().is_some() {
        return Err(RationalV2Error::CancellationObserved.into());
    }
    if let RationalArithmetic::Divide(_, divisor) = operation {
        if divisor.is_zero() {
            return Ok(crate::Outcome::Undefined(crate::Undefined::DivisionByZero));
        }
    }
    let capacity_bytes = grant_rational_arithmetic_schedule(operation, cursor)?;
    evaluate_rational_arithmetic_v2_admitted(
        operation,
        domain,
        cursor,
        next_pending,
        reservation,
        capacity_bytes,
    )
}

/// Quantity addition and subtraction need admission for all unreduced
/// cross-products and their numerator sum before the rational kernel starts.
#[implements("FR-418-AC-2")]
#[allow(clippy::result_large_err)]
pub(crate) fn evaluate_quantity_rational_arithmetic_v2(
    operation: crate::RationalArithmetic<'_>,
    cursor: &mut Cursor<'_>,
    pending_for: impl FnOnce(u64) -> EventDescriptor,
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<crate::Outcome<Rational>, RationalArithmeticV2Error> {
    use crate::RationalArithmetic;

    if !matches!(
        operation,
        RationalArithmetic::Add(..) | RationalArithmetic::Subtract(..)
    ) {
        return Err(RationalV2Error::SizeOverflow.into());
    }
    let capacity_bytes = grant_rational_arithmetic_schedule(operation, cursor)?;
    let next_pending = pending_for(
        cursor
            .pending()
            .stream_ordinal
            .checked_add(1)
            .ok_or(RationalV2Error::SizeOverflow)?,
    );
    evaluate_rational_arithmetic_v2_admitted(
        operation,
        None,
        cursor,
        next_pending,
        reservation,
        capacity_bytes,
    )
}

#[implements("FR-418-AC-2")]
#[allow(clippy::result_large_err)]
fn evaluate_rational_arithmetic_v2_admitted(
    operation: crate::RationalArithmetic<'_>,
    domain: Option<&RationalDomain>,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
    reservation: &mut (impl Reservation + ?Sized),
    guard_bytes: usize,
) -> Result<crate::Outcome<Rational>, RationalArithmeticV2Error> {
    let outcome = run_rational_arithmetic_v2_admitted(
        operation,
        domain,
        cursor,
        reservation,
        guard_bytes,
    )?;
    if matches!(outcome, crate::Outcome::Completed(_)) {
        commit_rational_result_retention(cursor, next_pending)?;
    }
    Ok(outcome)
}

/// Run an admitted rational arithmetic operation to its value or domain
/// refusal, without retaining a result.
#[implements("FR-418-AC-2")]
#[allow(clippy::result_large_err)]
pub(crate) fn run_rational_arithmetic_v2_admitted(
    operation: crate::RationalArithmetic<'_>,
    domain: Option<&RationalDomain>,
    cursor: &mut Cursor<'_>,
    reservation: &mut (impl Reservation + ?Sized),
    guard_bytes: usize,
) -> Result<crate::Outcome<Rational>, RationalArithmeticV2Error> {
    if cursor.observe_cancellation().is_some() {
        return Err(RationalV2Error::CancellationObserved.into());
    }
    // The unreduced parts and the kernel share one guarded reservation, so
    // both poll cancellation and draw on the one aggregate capacity grant.
    let mut guarded = RationalV2Reservation {
        cursor,
        inner: reservation,
        capacity_bytes: guard_bytes,
        requested_bytes: 0,
        since_poll: 0,
        cancelled: false,
        capacity_exceeded: false,
    };
    let parts = rational_arithmetic_parts_reserved(operation, &mut guarded);
    let mut parts_error = None;
    let value = match parts {
        Ok((numerator, denominator)) => {
            Rational::new_v2_reserved(&numerator, &denominator, &mut guarded)
                .map_err(RationalV2Error::Kernel)
        }
        Err(error) => {
            parts_error = Some(error);
            Err(RationalV2Error::Kernel(error.into()))
        }
    };
    let (cancelled, capacity_exceeded) = (guarded.cancelled, guarded.capacity_exceeded);
    let value = match value {
        Ok(value) => value,
        Err(_) if cancelled => return Err(RationalV2Error::CancellationObserved.into()),
        Err(_) if capacity_exceeded => return Err(RationalV2Error::CapacityBoundExceeded.into()),
        Err(_) if parts_error.is_some() => {
            return Err(RationalArithmeticV2Error::Arithmetic(
                parts_error.expect("checked above"),
            ))
        }
        Err(error) => return Err(error.into()),
    };
    if let Some(domain) = domain {
        let outside =
            outside_domain_target(domain, &value, cursor, reservation).map_err(|stop| {
                stop.into_error(RationalV2Error::CancellationObserved, |error| {
                    RationalV2Error::Kernel(error.into())
                })
            })?;
        if let Some(target) = outside {
            return Ok(crate::Outcome::Refused(
                crate::Refusal::RationalOutOfDomain { target },
            ));
        }
    }
    Ok(crate::Outcome::Completed(value))
}

#[implements("FR-418-AC-2")]
fn rational_arithmetic_parts_reserved(
    operation: crate::RationalArithmetic<'_>,
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<(Integer, Integer), IntegerReserveError> {
    use crate::RationalArithmetic;

    Ok(match operation {
        RationalArithmetic::Add(left, right) | RationalArithmetic::Subtract(left, right) => {
            let first = left
                .numerator()
                .mul_reserved(right.denominator(), reservation)?;
            let second = right
                .numerator()
                .mul_reserved(left.denominator(), reservation)?;
            let numerator = if matches!(operation, RationalArithmetic::Add(..)) {
                first.add_reserved(&second, reservation)?
            } else {
                first.sub_reserved(&second, reservation)?
            };
            (
                numerator,
                left.denominator()
                    .mul_reserved(right.denominator(), reservation)?,
            )
        }
        RationalArithmetic::Multiply(left, right) => (
            left.numerator()
                .mul_reserved(right.numerator(), reservation)?,
            left.denominator()
                .mul_reserved(right.denominator(), reservation)?,
        ),
        RationalArithmetic::Divide(left, right) => (
            left.numerator()
                .mul_reserved(right.denominator(), reservation)?,
            left.denominator()
                .mul_reserved(right.numerator(), reservation)?,
        ),
        RationalArithmetic::Negate(operand) => (
            Integer::zero().sub_reserved(operand.numerator(), reservation)?,
            operand
                .denominator()
                .try_clone_with_budget(&mut ReservationDecimalBudget(reservation))?,
        ),
    })
}

struct ReservationDecimalBudget<'a, R: Reservation + ?Sized>(&'a mut R);

impl<R: Reservation + ?Sized> Reservation for ReservationDecimalBudget<'_, R> {
    #[implements("FR-418-AC-2")]
    fn reserve(&mut self, bytes: usize) -> Result<(), ReservationDenied> {
        self.0.reserve(bytes)
    }

    #[implements("FR-418-AC-2")]
    fn mechanical_work(&mut self, units: u64) -> Result<(), ReservationDenied> {
        self.0.mechanical_work(units)
    }

    #[implements("FR-418-AC-2")]
    fn initialize_integer(
        &mut self,
        previous_limbs32: usize,
        initialized_limbs32: usize,
    ) -> Result<(), ReservationDenied> {
        self.0
            .initialize_integer(previous_limbs32, initialized_limbs32)
    }

    #[implements("FR-418-AC-2")]
    fn initialize_payload(
        &mut self,
        retention: crate::ValueRetention,
        initialized_bytes: usize,
    ) -> Result<(), ReservationDenied> {
        self.0.initialize_payload(retention, initialized_bytes)
    }
}

impl<R: Reservation + ?Sized> IntegerDecimalBudget for ReservationDecimalBudget<'_, R> {
    #[implements("FR-418-AC-2")]
    fn work(&mut self, units: u64) -> Result<(), ReservationDenied> {
        self.0.mechanical_work(units)
    }
}

#[allow(clippy::result_large_err)]
fn rational_successor(
    cursor: &Cursor<'_>,
    kind: EventKind,
    phase_block: Option<u64>,
) -> Result<EventDescriptor, RationalV2Error> {
    let ordinal = cursor
        .pending()
        .stream_ordinal
        .checked_add(1)
        .ok_or(RationalV2Error::SizeOverflow)?;
    Ok(EventDescriptor {
        kind,
        stream_ordinal: ordinal,
        phase_block,
        locus: cursor.pending().locus.clone(),
    })
}

/// Why [`outside_domain_target`] stopped before a verdict.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DomainCheckStop {
    /// Cancellation was observed before a native request.
    Cancelled,
    /// The caller's reservation denied a request.
    Denied,
    /// The allocator refused, or a size does not fit, at `requested` bytes.
    Allocation { requested: usize },
}

impl DomainCheckStop {
    /// The route's error for this stop: `cancelled` for cancellation, else the
    /// physical stop through `kernel`.
    pub(crate) fn into_error<E>(
        self,
        cancelled: E,
        kernel: impl FnOnce(IntegerReserveError) -> E,
    ) -> E {
        match self {
            Self::Cancelled => cancelled,
            Self::Denied => kernel(IntegerReserveError::Denied),
            Self::Allocation { requested } => kernel(IntegerReserveError::Allocation { requested }),
        }
    }
}

/// Test `value` against `domain` and, when it is outside, copy the domain
/// into the refusal target, with every native request shown once to
/// `reservation` after a cancellation poll on `cursor`.
///
/// The membership comparisons and the target copy (its limb work, limb
/// initialization and reservations, then the box) are the funded
/// `contains_funded` and `copy_funded`, so a caller that funds natively sees
/// them in execution order and none is asked unseen. `None` is a member.
#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-7")]
pub(crate) fn outside_domain_target(
    domain: &RationalDomain,
    value: &Rational,
    cursor: &mut Cursor<'_>,
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<Option<alloc::boxed::Box<RationalDomain>>, DomainCheckStop> {
    let mut cancelled = false;
    let mut policy = |request: crate::ValueFundingRequest| {
        if cursor.observe_cancellation().is_some() {
            cancelled = true;
            return Err(());
        }
        crate::reservation::forward_funding_request(reservation, request).map_err(|_| ())
    };
    let mut funding = crate::value_funding::Funding::new(&mut policy);
    let inside = domain.contains_funded(value, &mut funding);
    let target = match inside {
        Ok(true) => Ok(None),
        Ok(false) => domain
            .copy_funded(&mut funding)
            .and_then(|copy| funding.boxed(copy))
            .map(Some),
        Err(error) => Err(error),
    };
    target.map_err(|error| match error {
        crate::IdentityCopyError::Policy(()) if cancelled => DomainCheckStop::Cancelled,
        crate::IdentityCopyError::Policy(()) => DomainCheckStop::Denied,
        crate::IdentityCopyError::Allocation { requested }
        | crate::IdentityCopyError::Capacity { requested } => {
            DomainCheckStop::Allocation { requested }
        }
    })
}

/// The event the cursor reaches in its pending slot: the schedule's kind and
/// phase block at the pending stream ordinal and locus. The pending
/// descriptor's own kind and phase block are the fixed cancellation
/// descriptor of the owner's schedule and are not compared; only the stream
/// ordinal must agree, which preflight checks.
pub(crate) fn event_at_pending(
    cursor: &Cursor<'_>,
    kind: EventKind,
    phase_block: Option<u64>,
) -> EventDescriptor {
    let pending = cursor.pending();
    EventDescriptor {
        kind,
        stream_ordinal: pending.stream_ordinal,
        phase_block,
        locus: pending.locus.clone(),
    }
}

#[allow(clippy::result_large_err)]
fn grant_rational_bulk_block(
    cursor: &mut Cursor<'_>,
    expected: EventKind,
    block: u64,
    next_kind: EventKind,
    next_block: Option<u64>,
    sizes: alloc::vec::Vec<SizeIncrement>,
) -> Result<(), RationalV2Error> {
    let next_pending = rational_successor(cursor, next_kind, next_block)?;
    grant_rational_bulk_block_to(cursor, expected, block, next_pending, sizes)
}

#[allow(clippy::result_large_err)]
pub(crate) fn grant_rational_bulk_block_to(
    cursor: &mut Cursor<'_>,
    expected: EventKind,
    block: u64,
    next_pending: EventDescriptor,
    sizes: alloc::vec::Vec<SizeIncrement>,
) -> Result<(), RationalV2Error> {
    let token = match cursor.preflight(GrantRequest {
        event: event_at_pending(cursor, expected, Some(block)),
        next_pending,
        work: 1,
        results: 0,
        projection: 0,
        sizes,
    }) {
        PreflightOutcome::Ready(token) => token,
        PreflightOutcome::Stopped(stopped) => return Err(RationalV2Error::Preflight(stopped)),
    };
    match cursor.commit(token) {
        AdmissionResult::Granted(_) => Ok(()),
        stopped => Err(RationalV2Error::Admission(stopped)),
    }
}

#[allow(clippy::result_large_err)]
pub(crate) fn commit_rational_result_retention(
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
) -> Result<(), RationalV2Error> {
    commit_result_retention_units(cursor, next_pending, 1)
}

#[allow(clippy::result_large_err)]
fn commit_result_retention_units(
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
    results: u64,
) -> Result<(), RationalV2Error> {
    let token = match cursor.preflight(GrantRequest {
        event: event_at_pending(cursor, EventKind::ResultRetention, None),
        next_pending,
        work: 0,
        results,
        projection: 0,
        sizes: alloc::vec::Vec::new(),
    }) {
        PreflightOutcome::Ready(token) => token,
        PreflightOutcome::Stopped(stopped) => return Err(RationalV2Error::Preflight(stopped)),
    };
    match cursor.commit(token) {
        AdmissionResult::Granted(_) => Ok(()),
        stopped => Err(RationalV2Error::Admission(stopped)),
    }
}

#[allow(clippy::result_large_err)]
pub(crate) fn run_rational_v2_kernel(
    numerator: &Integer,
    denominator: &Integer,
    cursor: &mut Cursor<'_>,
    reservation: &mut (impl Reservation + ?Sized),
    capacity_bytes: usize,
) -> Result<Rational, RationalV2Error> {
    if cursor.observe_cancellation().is_some() {
        return Err(RationalV2Error::CancellationObserved);
    }
    let mut guarded = RationalV2Reservation {
        cursor,
        inner: reservation,
        capacity_bytes,
        requested_bytes: 0,
        since_poll: 0,
        cancelled: false,
        capacity_exceeded: false,
    };
    let value = Rational::new_v2_reserved(numerator, denominator, &mut guarded);
    let cancelled = guarded.cancelled;
    let capacity_exceeded = guarded.capacity_exceeded;
    match value {
        Ok(value) => Ok(value),
        Err(_) if cancelled => Err(RationalV2Error::CancellationObserved),
        Err(_) if capacity_exceeded => Err(RationalV2Error::CapacityBoundExceeded),
        Err(error) => Err(RationalV2Error::Kernel(error)),
    }
}

/// The cursor schedule of one or more exact rational orderings.
///
/// An ordering `a/b` against `c/d` compares the cross products `a*d` and
/// `c*b`. Its reference envelope is the integer multiply schedule of both
/// products followed by one integer comparison pass. It is ordinary when the
/// whole envelope is at most 256 updates and its canonical capacity at most
/// 512 bytes, and then adds no work grant. Otherwise one work grant is made
/// per started block, in order: capacity (512 bytes per block), product
/// initialization, row-major cross products, product finish, then comparison
/// (256 updates per block). Result retention follows in both cases.
#[doc(hidden)]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RationalOrderV2Schedule {
    stages: alloc::vec::Vec<OrderStage>,
    sizes: alloc::vec::Vec<SizeIncrement>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct OrderStage {
    bulk: bool,
    /// Physical scratch the guarded reservation admits: the reference
    /// capacity plus the multiply kernel's own scratch. It is not a grant.
    guard_bytes: usize,
    phases: [(EventKind, u64); 5],
}

/// How an admitted ordering retains its result.
#[allow(clippy::large_enum_variant)]
enum OrderRetention {
    /// The ordinary schedule's already preflighted retention.
    Token(crate::accounting_v2::PreflightToken),
    /// The bulk schedule's retention, still to be preflighted and committed.
    Pending(EventDescriptor, u64),
}

/// Orderings computed under an admitted schedule, before result retention.
pub(crate) struct OrderRun {
    pub(crate) orderings: alloc::vec::Vec<Ordering>,
    retention: OrderRetention,
}

impl OrderRun {
    /// Commit the result retention. Callers decide any refusal first.
    #[allow(clippy::result_large_err)]
    pub(crate) fn retain(self, cursor: &mut Cursor<'_>) -> Result<(), RationalV2Error> {
        match self.retention {
            OrderRetention::Token(token) => match cursor.commit(token) {
                AdmissionResult::Granted(_) => Ok(()),
                stopped => Err(RationalV2Error::Admission(stopped)),
            },
            OrderRetention::Pending(next_pending, results) => {
                commit_result_retention_units(cursor, next_pending, results)
            }
        }
    }
}

impl Rational {
    /// The cursor schedule of ordering `self` against `other`.
    #[doc(hidden)]
    #[allow(clippy::result_large_err)]
    pub fn order_v2_schedule(
        &self,
        other: &Self,
    ) -> Result<RationalOrderV2Schedule, RationalV2Error> {
        RationalOrderV2Schedule::for_pairs(&[(self, other)])
    }

    /// Order `self` against `other` through the caller's one accounting
    /// cursor. The grants are those of [`RationalOrderV2Schedule::first_event`]
    /// onward and the retention of the one result follows the work grants.
    /// `pending_for(n)` names the slot `n` after that retention. Both cross
    /// products are admitted before any is computed; a denial leaves earlier
    /// grants paid and no ordering.
    #[doc(hidden)]
    #[implements("FR-418-AC-2", "FR-418-AC-4")]
    #[allow(clippy::result_large_err)]
    pub fn compare_v2(
        &self,
        other: &Self,
        cursor: &mut Cursor<'_>,
        pending_for: impl FnOnce(u64) -> EventDescriptor,
        reservation: &mut (impl Reservation + ?Sized),
    ) -> Result<Ordering, RationalV2Error> {
        let run = order_pairs_v2(&[(self, other)], cursor, pending_for, reservation, 1)?;
        let ordering = run.orderings[0];
        run.retain(cursor)?;
        Ok(ordering)
    }
}

impl RationalOrderV2Schedule {
    /// Derive the schedule of ordering each `(left, right)` pair in turn,
    /// with no result retention between pairs.
    #[doc(hidden)]
    #[allow(clippy::result_large_err)]
    pub fn for_pairs(pairs: &[(&Rational, &Rational)]) -> Result<Self, RationalV2Error> {
        let mut stages = alloc::vec::Vec::with_capacity(pairs.len());
        let mut bits = 0_u64;
        for (left, right) in pairs {
            let (stage, stage_bits) = OrderStage::plan(left, right)?;
            bits = bits.max(stage_bits);
            stages.push(stage);
        }
        let sizes = alloc::vec![
            SizeIncrement {
                kind: crate::accounting::LimitKind::IntegerBits,
                amount: bits,
            },
            SizeIncrement {
                kind: crate::accounting::LimitKind::ValueOccurrences,
                amount: 2,
            },
        ];
        Ok(Self { stages, sizes })
    }

    /// The kind and phase block of the first grant: informational. The grant
    /// is built at the cursor's pending stream ordinal whatever kind the
    /// pending descriptor has.
    #[doc(hidden)]
    pub fn first_event(&self) -> (EventKind, Option<u64>) {
        self.bulk_phases()
            .next()
            .map_or((EventKind::ResultRetention, None), |(kind, _)| {
                (kind, Some(0))
            })
    }

    /// The number of grants, including the final result retention.
    #[doc(hidden)]
    pub fn grants(&self) -> Option<u64> {
        self.bulk_phases()
            .try_fold(1_u64, |total, (_, blocks)| total.checked_add(blocks))
    }

    /// The kind and phase block of the first grant of an ordering that
    /// retains no result: [`EventKind::ScalarSize`] when ordinary, the first
    /// bulk block otherwise. Informational, as for [`Self::first_event`].
    #[doc(hidden)]
    pub fn first_event_unretained(&self) -> (EventKind, Option<u64>) {
        self.bulk_phases()
            .next()
            .map_or((EventKind::ScalarSize, None), |(kind, _)| {
                (kind, Some(0))
            })
    }

    /// The number of grants of an ordering that retains no result: one
    /// size-only grant when ordinary, one per bulk block otherwise.
    #[doc(hidden)]
    pub fn grants_unretained(&self) -> Option<u64> {
        if self.is_bulk() {
            self.bulk_phases()
                .try_fold(0_u64, |total, (_, blocks)| total.checked_add(blocks))
        } else {
            Some(1)
        }
    }

    fn bulk_phases(&self) -> impl Iterator<Item = (EventKind, u64)> + '_ {
        self.stages
            .iter()
            .filter(|stage| stage.bulk)
            .flat_map(|stage| stage.phases.iter().copied())
            .filter(|(_, blocks)| *blocks > 0)
    }

    fn is_bulk(&self) -> bool {
        self.stages.iter().any(|stage| stage.bulk)
    }

    #[allow(clippy::result_large_err)]
    fn grant_bulk(
        &self,
        cursor: &mut Cursor<'_>,
        terminal: Option<&EventDescriptor>,
    ) -> Result<(), RationalV2Error> {
        let phases: alloc::vec::Vec<(EventKind, u64)> = self.bulk_phases().collect();
        let mut first = true;
        for (index, &(kind, blocks)) in phases.iter().enumerate() {
            for block in 0..blocks {
                if let (true, Some(next)) =
                    (block + 1 == blocks && index + 1 == phases.len(), terminal)
                {
                    grant_rational_bulk_block_to(
                        cursor,
                        kind,
                        block,
                        next.clone(),
                        if core::mem::take(&mut first) {
                            self.sizes.clone()
                        } else {
                            alloc::vec::Vec::new()
                        },
                    )?;
                    continue;
                }
                let (next_kind, next_block) = if block + 1 < blocks {
                    (kind, Some(block + 1))
                } else if let Some(&(next, _)) = phases.get(index + 1) {
                    (next, Some(0))
                } else {
                    (EventKind::ResultRetention, None)
                };
                grant_rational_bulk_block(
                    cursor,
                    kind,
                    block,
                    next_kind,
                    next_block,
                    if core::mem::take(&mut first) {
                        self.sizes.clone()
                    } else {
                        alloc::vec::Vec::new()
                    },
                )?;
            }
        }
        Ok(())
    }
}

impl OrderStage {
    #[allow(clippy::result_large_err)]
    fn plan(left: &Rational, right: &Rational) -> Result<(Self, u64), RationalV2Error> {
        let limbs = |bits: u64| bits.div_ceil(32).max(1);
        let overflow = || RationalV2Error::SizeOverflow;
        let first = (
            limbs(left.numerator.magnitude_bits()),
            limbs(right.denominator.magnitude_bits()),
        );
        let second = (
            limbs(right.numerator.magnitude_bits()),
            limbs(left.denominator.magnitude_bits()),
        );
        let mut results = 0_u64;
        let mut cross = 0_u64;
        let mut product_limbs = 0_u64;
        for (n, m) in [first, second] {
            let digits = n.checked_add(m).ok_or_else(overflow)?;
            results = results
                .checked_add(digits.checked_add(1).ok_or_else(overflow)?)
                .ok_or_else(overflow)?;
            cross = cross
                .checked_add(n.checked_mul(m).ok_or_else(overflow)?)
                .ok_or_else(overflow)?;
            product_limbs = product_limbs.max(digits);
        }
        let updates = product_limbs.checked_add(1).ok_or_else(overflow)?;
        let capacity_bytes = results.checked_mul(4).ok_or_else(overflow)?;
        let envelope = results
            .checked_mul(2)
            .and_then(|ends| ends.checked_add(cross))
            .and_then(|sum| sum.checked_add(updates))
            .ok_or_else(overflow)?;
        let bulk = envelope > 256 || capacity_bytes > 512;
        let factor_limbs = first.0.max(first.1).max(second.0).max(second.1);
        let guard_bytes = mul_scratch_bound_bytes(factor_limbs)
            .and_then(|scratch| scratch.checked_mul(2))
            .and_then(|scratch| scratch.checked_add(capacity_bytes))
            .ok_or_else(overflow)?;
        let cross_bits =
            |a: &Integer, b: &Integer| a.magnitude_bits().checked_add(b.magnitude_bits());
        let bits = cross_bits(&left.numerator, &right.denominator)
            .zip(cross_bits(&right.numerator, &left.denominator))
            .map(|(a, b)| a.max(b))
            .ok_or_else(overflow)?
            .max(left.max_part_bits().max(right.max_part_bits()));
        let fill = results.div_ceil(256);
        Ok((
            Self {
                bulk,
                guard_bytes: usize::try_from(guard_bytes).map_err(|_| overflow())?,
                phases: [
                    (
                        EventKind::BulkCapacity(BulkPhase::MultiplyCapacity),
                        capacity_bytes.div_ceil(512),
                    ),
                    (
                        EventKind::BulkCompute(BulkPhase::MultiplyInitialization),
                        fill,
                    ),
                    (
                        EventKind::BulkCompute(BulkPhase::MultiplyCrossProduct),
                        cross.div_ceil(256),
                    ),
                    (EventKind::BulkCompute(BulkPhase::MultiplyFinish), fill),
                    (
                        EventKind::BulkCompute(BulkPhase::IntegerComparison),
                        updates.div_ceil(256),
                    ),
                ],
            },
            bits,
        ))
    }
}

/// Upper bound on the scratch bytes one `mul_reserved` of factors of at most
/// `limbs` 32-bit limbs requests. Below the Karatsuba threshold it needs none.
/// Above it each level needs about four limbs per halved limb and unbalanced
/// splits need two per factor limb plus the deepest recursion, so eight limbs
/// per factor limb plus a fixed allowance for the recursion depth bound it.
fn mul_scratch_bound_bytes(limbs: u64) -> Option<u64> {
    if limbs < 64 {
        return Some(0);
    }
    limbs.checked_mul(8)?.checked_add(512)?.checked_mul(4)
}

#[cfg(test)]
fn arithmetic_guard_bytes(
    operand_bits: u64,
    capacity_bytes: usize,
) -> Result<usize, RationalV2Error> {
    mul_scratch_bound_bytes(operand_bits.div_ceil(32))
        .and_then(|scratch| scratch.checked_mul(3))
        .and_then(|scratch| usize::try_from(scratch).ok())
        .and_then(|scratch| scratch.checked_add(capacity_bytes))
        .ok_or(RationalV2Error::SizeOverflow)
}

/// Admit the schedule of `pairs`, then order each pair under it. The result
/// retention of `results` units is left for [`OrderRun::retain`], so a caller can refuse first.
#[allow(clippy::result_large_err)]
pub(crate) fn order_pairs_v2(
    pairs: &[(&Rational, &Rational)],
    cursor: &mut Cursor<'_>,
    pending_for: impl FnOnce(u64) -> EventDescriptor,
    reservation: &mut (impl Reservation + ?Sized),
    results: u64,
) -> Result<OrderRun, RationalV2Error> {
    let schedule = RationalOrderV2Schedule::for_pairs(pairs)?;
    let bulk = schedule.is_bulk();
    if bulk {
        schedule.grant_bulk(cursor, None)?;
    }
    let next_pending = pending_for(
        cursor
            .pending()
            .stream_ordinal
            .checked_add(1)
            .ok_or(RationalV2Error::SizeOverflow)?,
    );
    let retention = if bulk {
        OrderRetention::Pending(next_pending, results)
    } else {
        match cursor.preflight(GrantRequest {
            event: event_at_pending(cursor, EventKind::ResultRetention, None),
            next_pending,
            work: 0,
            results,
            projection: 0,
            sizes: schedule.sizes.clone(),
        }) {
            PreflightOutcome::Ready(token) => OrderRetention::Token(token),
            PreflightOutcome::Stopped(stopped) => return Err(RationalV2Error::Preflight(stopped)),
        }
    };
    let orderings = run_order_stages(pairs, &schedule, cursor, reservation)?;
    Ok(OrderRun {
        orderings,
        retention,
    })
}

#[allow(clippy::result_large_err)]
fn run_order_stages(
    pairs: &[(&Rational, &Rational)],
    schedule: &RationalOrderV2Schedule,
    cursor: &mut Cursor<'_>,
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<alloc::vec::Vec<Ordering>, RationalV2Error> {
    let mut orderings = alloc::vec::Vec::with_capacity(pairs.len());
    for ((left, right), stage) in pairs.iter().zip(&schedule.stages) {
        orderings.push(run_rational_order_kernel(
            left,
            right,
            cursor,
            reservation,
            stage,
        )?);
    }
    Ok(orderings)
}

/// Admit the schedule of `pairs` and order each pair under it, retaining no
/// result. The last grant names `next_pending`: the last bulk block, or, when
/// ordinary, one size-only grant (no work, no result) that commits after the
/// kernels, as the ordinary retention does.
#[allow(clippy::result_large_err)]
pub(crate) fn order_pairs_unretained_v2(
    pairs: &[(&Rational, &Rational)],
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<alloc::vec::Vec<Ordering>, RationalV2Error> {
    let schedule = RationalOrderV2Schedule::for_pairs(pairs)?;
    if schedule.is_bulk() {
        schedule.grant_bulk(cursor, Some(&next_pending))?;
        return run_order_stages(pairs, &schedule, cursor, reservation);
    }
    let token = match cursor.preflight(GrantRequest {
        event: event_at_pending(cursor, EventKind::ScalarSize, None),
        next_pending,
        work: 0,
        results: 0,
        projection: 0,
        sizes: schedule.sizes.clone(),
    }) {
        PreflightOutcome::Ready(token) => token,
        PreflightOutcome::Stopped(stopped) => return Err(RationalV2Error::Preflight(stopped)),
    };
    let orderings = run_order_stages(pairs, &schedule, cursor, reservation)?;
    match cursor.commit(token) {
        AdmissionResult::Granted(_) => Ok(orderings),
        stopped => Err(RationalV2Error::Admission(stopped)),
    }
}

/// Run one admitted ordering: both cross products through the reservation,
/// then their comparison, polling cancellation every 256 physical updates.
#[allow(clippy::result_large_err)]
fn run_rational_order_kernel(
    left: &Rational,
    right: &Rational,
    cursor: &mut Cursor<'_>,
    reservation: &mut (impl Reservation + ?Sized),
    stage: &OrderStage,
) -> Result<Ordering, RationalV2Error> {
    if stage.bulk && cursor.observe_cancellation().is_some() {
        return Err(RationalV2Error::CancellationObserved);
    }
    let mut guarded = RationalV2Reservation {
        cursor,
        inner: reservation,
        capacity_bytes: stage.guard_bytes,
        requested_bytes: 0,
        since_poll: 0,
        cancelled: false,
        capacity_exceeded: false,
    };
    // Denominators are positive, so cross multiplication preserves order.
    let products = left
        .numerator
        .mul_reserved(&right.denominator, &mut guarded)
        .and_then(|first| {
            right
                .numerator
                .mul_reserved(&left.denominator, &mut guarded)
                .map(|second| (first, second))
        });
    let cancelled = guarded.cancelled;
    let capacity_exceeded = guarded.capacity_exceeded;
    let (first, second) = match products {
        Ok(products) => products,
        Err(_) if cancelled => return Err(RationalV2Error::CancellationObserved),
        Err(_) if capacity_exceeded => return Err(RationalV2Error::CapacityBoundExceeded),
        Err(error) => return Err(RationalV2Error::Kernel(error.into())),
    };
    if !stage.bulk {
        return Ok(first.cmp(&second));
    }
    let mut observed = 0_u64;
    let mut cancelled = false;
    let mut before = |request| match request {
        crate::ValueFundingRequest::Work { units } => {
            let mut remaining = units;
            while remaining > 0 {
                let take = remaining.min(256 - observed);
                observed += take;
                remaining -= take;
                if observed == 256 {
                    if cursor.observe_cancellation().is_some() {
                        cancelled = true;
                        return Err(());
                    }
                    observed = 0;
                }
            }
            Ok(())
        }
        _ => Ok(()),
    };
    let ordering = first.compare_with_funding(&second, &mut before);
    drop(before);
    if cancelled {
        return Err(RationalV2Error::CancellationObserved);
    }
    ordering.map_err(|_| RationalV2Error::CancellationObserved)
}

struct RationalV2Reservation<'a, 'b, R: Reservation + ?Sized> {
    cursor: &'a mut Cursor<'b>,
    inner: &'a mut R,
    capacity_bytes: usize,
    requested_bytes: usize,
    since_poll: u64,
    cancelled: bool,
    capacity_exceeded: bool,
}

impl<R: Reservation + ?Sized> RationalV2Reservation<'_, '_, R> {
    fn poll(&mut self) -> Result<(), ReservationDenied> {
        if self.cursor.observe_cancellation().is_some() {
            self.cancelled = true;
            Err(ReservationDenied)
        } else {
            Ok(())
        }
    }
}

impl<R: Reservation + ?Sized> Reservation for RationalV2Reservation<'_, '_, R> {
    #[implements("FR-418-AC-2")]
    fn reserve(&mut self, bytes: usize) -> Result<(), ReservationDenied> {
        let Some(requested) = self.requested_bytes.checked_add(bytes) else {
            self.capacity_exceeded = true;
            return Err(ReservationDenied);
        };
        if requested > self.capacity_bytes {
            self.capacity_exceeded = true;
            return Err(ReservationDenied);
        }
        self.inner.reserve(bytes)?;
        self.poll()?;
        self.requested_bytes = requested;
        Ok(())
    }

    fn mechanical_work(&mut self, units: u64) -> Result<(), ReservationDenied> {
        let mut remaining = units;
        while remaining > 0 {
            let take = remaining.min(256 - self.since_poll);
            self.inner.mechanical_work(take)?;
            self.since_poll += take;
            remaining -= take;
            if self.since_poll == 256 {
                self.poll()?;
                self.since_poll = 0;
            }
        }
        Ok(())
    }

    fn initialize_integer(
        &mut self,
        previous_limbs32: usize,
        initialized_limbs32: usize,
    ) -> Result<(), ReservationDenied> {
        self.inner
            .initialize_integer(previous_limbs32, initialized_limbs32)
    }

    fn initialize_payload(
        &mut self,
        retention: crate::ValueRetention,
        initialized_bytes: usize,
    ) -> Result<(), ReservationDenied> {
        self.inner.initialize_payload(retention, initialized_bytes)
    }
}

impl Ord for Rational {
    #[implements("FR-418-AC-1")]
    fn cmp(&self, other: &Self) -> Ordering {
        crate::value_funding::permitting(|funding| self.compare_funded(other, funding))
    }
}

impl PartialOrd for Rational {
    #[implements("FR-418-AC-1")]
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for Rational {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}/{}", self.numerator, self.denominator)
    }
}

/// A grammar-named `Rational[lo, hi; dmin, dmax]` domain: the reduced
/// numerator lies in `[lo, hi]` and the positive denominator in
/// `[dmin, dmax]`.
#[derive(Debug, Eq)]
pub struct RationalDomain {
    numerator: IntegerInterval,
    denominator: IntegerInterval,
}

/// A rational domain's denominator interval admits a denominator below one.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("rational denominator bound below one")]
pub struct NonPositiveDenominatorBound;

impl Clone for RationalDomain {
    #[implements("FR-418-AC-9")]
    fn clone(&self) -> Self {
        crate::value_funding::permitting(|funding| self.copy_funded(funding))
    }
}

impl RationalDomain {
    /// Copy this validated domain into its native owned refusal target.
    /// The caller moves the box into its original semantic refusal variant;
    /// no endpoint validation or semantic Meter charge is repeated.
    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9", "FR-418-AC-11")]
    pub fn refusal_target_with_funding<E>(
        &self,
        before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<alloc::boxed::Box<Self>, crate::ValueFundingError<E>> {
        let mut funding = crate::value_funding::Funding::new(before);
        let target = self.copy_funded(&mut funding)?;
        funding.boxed(target)
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn copy_funded<E>(
        &self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Self, crate::ValueFundingError<E>> {
        funding.work(1)?;
        Ok(Self {
            numerator: self.numerator.copy_funded(funding)?,
            denominator: self.denominator.copy_funded(funding)?,
        })
    }

    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn equal_funded<E>(
        &self,
        other: &Self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<bool, crate::ValueFundingError<E>> {
        Ok(self.numerator.equal_funded(&other.numerator, funding)?
            && self.denominator.equal_funded(&other.denominator, funding)?)
    }
}

impl RationalDomain {
    /// Construct the domain, refusing a denominator interval that reaches
    /// below one, since a reduced denominator is always positive.
    pub fn new(
        numerator: IntegerInterval,
        denominator: IntegerInterval,
    ) -> Result<Self, NonPositiveDenominatorBound> {
        if denominator.lower() < &Integer::one() {
            return Err(NonPositiveDenominatorBound);
        }
        Ok(Self {
            numerator,
            denominator,
        })
    }

    /// The reduced-numerator interval.
    pub fn numerator(&self) -> &IntegerInterval {
        &self.numerator
    }

    /// The positive-denominator interval.
    pub fn denominator(&self) -> &IntegerInterval {
        &self.denominator
    }

    /// Whether the reduced `value` is a member.
    #[implements("FR-418-AC-2", "FR-418-AC-7")]
    pub fn contains(&self, value: &Rational) -> bool {
        crate::value_funding::permitting(|funding| self.contains_funded(value, funding))
    }

    /// Test the original reduced parts through the caller's policy.
    #[implements("FR-418-AC-2", "FR-418-AC-7")]
    pub fn contains_with_funding<E>(
        &self,
        value: &Rational,
        before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<bool, crate::ValueFundingError<E>> {
        self.contains_funded(value, &mut crate::value_funding::Funding::new(before))
    }

    #[implements("FR-418-AC-2", "FR-418-AC-7")]
    pub(crate) fn contains_funded<E>(
        &self,
        value: &Rational,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<bool, crate::ValueFundingError<E>> {
        Ok(self.numerator.contains_funded(value.numerator(), funding)?
            && self
                .denominator
                .contains_funded(value.denominator(), funding)?)
    }

    /// Whether every member of `other` is a member of `self`.
    pub fn contains_domain(&self, other: &Self) -> bool {
        let within = |outer: &IntegerInterval, inner: &IntegerInterval| {
            outer.lower() <= inner.lower() && inner.upper() <= outer.upper()
        };
        within(&self.numerator, &other.numerator) && within(&self.denominator, &other.denominator)
    }

    /// Whether no member is zero.
    pub fn excludes_zero(&self) -> bool {
        let zero = Integer::zero();
        self.numerator.lower() > &zero || self.numerator.upper() < &zero
    }

    /// The domain of every reduced `-x` for a member `x`: negation keeps the
    /// denominator and negates the numerator.
    pub fn negated(&self) -> Self {
        Self {
            numerator: ordered(self.numerator.upper().neg(), self.numerator.lower().neg()),
            denominator: self.denominator.clone(),
        }
    }

    /// A domain containing every reduced `x op y` for members `x` of `self`
    /// and nonzero-divisor members `y` of `other`, derived from interval
    /// arithmetic on the unreduced parts. Reduction keeps a nonzero
    /// numerator's sign and never grows either part, so a strictly positive
    /// numerator starts at one, a strictly negative numerator ends at minus
    /// one, and a zero-straddling numerator retains zero. The denominator is
    /// in `[1, max]`.
    pub fn result_of(&self, operator: ArithmeticOperator, other: &Self) -> Self {
        let (numerator, denominator) = match operator {
            ArithmeticOperator::Multiply => (
                product(&self.numerator, &other.numerator),
                self.denominator.upper().mul(other.denominator.upper()),
            ),
            ArithmeticOperator::Add | ArithmeticOperator::Subtract => {
                let left = product(&self.numerator, &other.denominator);
                let right = product(&other.numerator, &self.denominator);
                let right = if operator == ArithmeticOperator::Add {
                    right
                } else {
                    ordered(right.upper().neg(), right.lower().neg())
                };
                (
                    ordered(
                        left.lower().add(right.lower()),
                        left.upper().add(right.upper()),
                    ),
                    self.denominator.upper().mul(other.denominator.upper()),
                )
            }
            ArithmeticOperator::Divide => {
                let scaled = product(&self.numerator, &other.denominator);
                let zero = Integer::zero();
                let numerator = if other.numerator.lower() > &zero {
                    scaled
                } else if other.numerator.upper() < &zero {
                    ordered(scaled.upper().neg(), scaled.lower().neg())
                } else {
                    let magnitude = scaled.lower().abs().max(scaled.upper().abs());
                    ordered(magnitude.neg(), magnitude)
                };
                let divisor = other
                    .numerator
                    .lower()
                    .abs()
                    .max(other.numerator.upper().abs());
                (numerator, self.denominator.upper().mul(&divisor))
            }
        };
        let zero = Integer::zero();
        let one = Integer::one();
        let reduced_numerator = if numerator.lower() > &zero {
            ordered(one, numerator.upper().clone())
        } else if numerator.upper() < &zero {
            ordered(numerator.lower().clone(), one.neg())
        } else {
            ordered(
                numerator.lower().clone().min(zero.clone()),
                numerator.upper().clone().max(zero),
            )
        };
        Self {
            numerator: reduced_numerator,
            denominator: ordered(Integer::one(), denominator.max(Integer::one())),
        }
    }
}

/// The interval spanning two ends.
fn ordered(lower: Integer, upper: Integer) -> IntegerInterval {
    IntegerInterval::spanning(lower, upper)
}

/// The hull of every product of a member of `left` and a member of `right`.
fn product(left: &IntegerInterval, right: &IntegerInterval) -> IntegerInterval {
    let [a, b, c, d] = [
        left.lower().mul(right.lower()),
        left.lower().mul(right.upper()),
        left.upper().mul(right.lower()),
        left.upper().mul(right.upper()),
    ];
    let (lower, upper) = (
        a.clone().min(b.clone()).min(c.clone()).min(d.clone()),
        a.max(b).max(c).max(d),
    );
    ordered(lower, upper)
}

impl PartialEq for RationalDomain {
    #[implements("FR-418-AC-1")]
    fn eq(&self, other: &Self) -> bool {
        crate::value_funding::permitting(|funding| self.equal_funded(other, funding))
    }
}

impl PartialEq for Rational {
    #[implements("FR-418-AC-1")]
    fn eq(&self, other: &Self) -> bool {
        crate::value_funding::permitting(|funding| self.equal_funded(other, funding))
    }
}

impl core::hash::Hash for Rational {
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        core::hash::Hash::hash(&self.numerator, state);
        core::hash::Hash::hash(&self.denominator, state);
    }
}

impl core::hash::Hash for RationalDomain {
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        core::hash::Hash::hash(&self.numerator, state);
        core::hash::Hash::hash(&self.denominator, state);
    }
}

impl Clone for Rational {
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn clone(&self) -> Self {
        crate::value_funding::permitting(|funding| funding.copy_rational(self))
    }
}

#[cfg(test)]
mod tests {

    use super::*;
    use ix_trace_rs::trace;

    struct CancelOnReserve(crate::Cancel);

    impl Reservation for CancelOnReserve {
        fn reserve(&mut self, _bytes: usize) -> Result<(), ReservationDenied> {
            self.0.cancel(crate::CancelCause::Deadline);
            Ok(())
        }
    }

    struct Permit;

    impl Reservation for Permit {
        fn reserve(&mut self, _bytes: usize) -> Result<(), ReservationDenied> {
            Ok(())
        }
    }

    fn v2_limits() -> crate::ScalarLimits {
        crate::ScalarLimits {
            integer_bits: u64::MAX,
            decimal_digits: u64::MAX,
            scale_expansion: u64::MAX,
            text_input_bytes: u64::MAX,
            text_scalars: u64::MAX,
            normalized_scalars: u64::MAX,
            unit_edges: u64::MAX,
            value_occurrences: u64::MAX,
            work_units: u64::MAX,
            result_units: u64::MAX,
            projection_bytes: u64::MAX,
        }
    }

    fn rational_result_event(ordinal: u64) -> EventDescriptor {
        EventDescriptor {
            kind: EventKind::ResultRetention,
            stream_ordinal: ordinal,
            phase_block: None,
            locus: crate::accounting_v2::EventLocus::RoutePosition { route: 1, ordinal },
        }
    }

    /// `Rational::new` reduces to lowest terms and normalizes the
    /// sign onto the numerator, so `2/4` and `-1/-2` both construct the same
    /// canonical `1/2`.
    #[test]
    fn new_reduces_and_normalizes_sign() {
        let two_fourths = Rational::new(Integer::from(2_u64), Integer::from(4_u64)).unwrap();
        let neg_over_neg = Rational::new(
            Integer::zero().sub(&Integer::one()),
            Integer::zero().sub(&Integer::from(2_u64)),
        )
        .unwrap();
        let half = Rational::new(Integer::one(), Integer::from(2_u64)).unwrap();
        assert_eq!(two_fourths, half);
        assert_eq!(neg_over_neg, half);
    }

    /// a zero denominator is refused, never silently treated as an
    /// undefined or infinite value.
    #[test]
    fn zero_denominator_is_refused() {
        assert_eq!(
            Rational::new(Integer::one(), Integer::zero()),
            Err(ZeroDenominator)
        );
    }

    #[test]
    #[trace("FR-416-AC-4")]
    fn v2_rational_normalization_observes_cancellation_in_the_kernel() {
        let cancel = crate::Cancel::new();
        let mut account =
            crate::accounting_v2::SelectedAccount::new(v2_limits(), rational_result_event(0))
                .expect("valid result event")
                .with_cancel(cancel.clone());
        let mut cursor = account.cursor();
        let numerator = Integer::from_big((num_bigint::BigInt::from(1_u8) << 512_usize) + 31_u8);
        let denominator = Integer::from_big((num_bigint::BigInt::from(1_u8) << 509_usize) + 19_u8);
        let capacity = Rational::v2_gcd_capacity_bytes(
            numerator.magnitude_bits().max(denominator.magnitude_bits()),
        )
        .and_then(|bytes| usize::try_from(bytes).ok())
        .expect("bounded test envelope");
        let mut reservation = CancelOnReserve(cancel);

        assert!(matches!(
            run_rational_v2_kernel(
                &numerator,
                &denominator,
                &mut cursor,
                &mut reservation,
                capacity,
            ),
            Err(RationalV2Error::CancellationObserved)
        ));
        assert_eq!(cursor.pending(), &rational_result_event(0));
        assert_eq!(
            cursor.snapshot().consumed(crate::LimitKind::ResultUnits),
            Some(0)
        );
    }

    /// The unreduced cross products of 64- and 128-limb parts, which use the
    /// multiply kernel's own scratch, fit the arithmetic guard.
    #[test]
    #[trace("FR-418-AC-2")]
    fn v2_arithmetic_guard_admits_karatsuba_cross_products() {
        for bits in [2047_usize, 2048, 4095, 4096] {
            let part =
                |offset: u32| Integer::from_big((num_bigint::BigInt::from(1_u8) << bits) + offset);
            let left = Rational::new(part(1), part(3)).unwrap();
            let right = Rational::new(part(5), part(9)).unwrap();
            let operand_bits = left.max_part_bits().max(right.max_part_bits());
            let arithmetic_bits = crate::numeric::rational_arithmetic_bits(
                crate::RationalArithmetic::Add(&left, &right),
            )
            .to_u64()
            .unwrap();
            let capacity = Rational::v2_gcd_capacity_bytes(arithmetic_bits)
                .and_then(|bytes| usize::try_from(bytes).ok())
                .unwrap();
            let guard = arithmetic_guard_bytes(operand_bits, capacity).unwrap();
            let mut permit = Permit;
            let mut account =
                crate::accounting_v2::SelectedAccount::new(v2_limits(), rational_result_event(0))
                    .unwrap();
            let mut cursor = account.cursor();
            let mut guarded = RationalV2Reservation {
                cursor: &mut cursor,
                inner: &mut permit,
                capacity_bytes: guard,
                requested_bytes: 0,
                since_poll: 0,
                cancelled: false,
                capacity_exceeded: false,
            };
            let parts = rational_arithmetic_parts_reserved(
                crate::RationalArithmetic::Add(&left, &right),
                &mut guarded,
            );
            assert!(parts.is_ok(), "{bits}: {parts:?}");
            assert!(!guarded.capacity_exceeded);
        }
    }

    /// `RationalDomain::contains` is exactly the closed
    /// numerator/denominator interval product membership test.
    #[test]
    fn domain_contains_checks_both_intervals() {
        let domain = RationalDomain::new(
            IntegerInterval::new(Integer::zero(), Integer::from(10_u64)).unwrap(),
            IntegerInterval::new(Integer::one(), Integer::one()).unwrap(),
        )
        .unwrap();
        assert!(domain.contains(&Rational::from_integer(Integer::from(5_u64))));
        assert!(!domain.contains(&Rational::from_integer(Integer::from(11_u64))));
    }

    #[test]
    fn result_of_keeps_strict_numerator_sign_bounds() {
        let domain = |lower, upper| {
            RationalDomain::new(
                IntegerInterval::new(Integer::from(lower), Integer::from(upper)).unwrap(),
                IntegerInterval::new(Integer::one(), Integer::one()).unwrap(),
            )
            .unwrap()
        };

        let positive = domain(1_i64, 9_i64);
        let positive_square = positive.result_of(ArithmeticOperator::Multiply, &positive);
        assert_eq!(
            positive_square.numerator(),
            &IntegerInterval::new(Integer::one(), Integer::from(81_u64)).unwrap()
        );

        let negative = domain(-9_i64, -1_i64);
        let negative_product = negative.result_of(ArithmeticOperator::Multiply, &positive);
        assert_eq!(
            negative_product.numerator(),
            &IntegerInterval::new(Integer::from(-81_i64), Integer::from(-1_i64)).unwrap()
        );

        let mixed = domain(-2_i64, 3_i64);
        let mixed_product = mixed.result_of(ArithmeticOperator::Multiply, &mixed);
        assert_eq!(
            mixed_product.numerator(),
            &IntegerInterval::new(Integer::from(-6_i64), Integer::from(9_i64)).unwrap()
        );

        let zero_straddling = domain(0_i64, 3_i64);
        let zero_product =
            zero_straddling.result_of(ArithmeticOperator::Multiply, &zero_straddling);
        assert_eq!(
            zero_product.numerator(),
            &IntegerInterval::new(Integer::zero(), Integer::from(9_u64)).unwrap()
        );
    }
}
