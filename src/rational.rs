// SPDX-License-Identifier: AGPL-3.0-or-later
//! Reduced exact rationals with a positive denominator.
//!
//! Public arithmetic and scale/power construction use immutable value bounds,
//! a live workspace owner and the original cancellation handle. Crate-private
//! arithmetic primitives support those operations and independent fixtures.

#[cfg(kani)]
mod agreement;

use core::cmp::Ordering;
use core::fmt;
use ix_trace_rs::implements;

use crate::integer::{
    Integer, IntegerDecimalBudget, IntegerInterval, IntegerReserveError, NonZeroInteger,
};
use crate::numeric::ArithmeticOperator;
use crate::reservation::Reservation;

/// A reduced rational: positive denominator, `gcd(numerator, denominator) = 1`,
/// and zero is exactly `0/1`. Construction is the only way to obtain one.
#[derive(Debug, Eq)]
pub struct Rational {
    numerator: Integer,
    denominator: Integer,
}

/// Return owned reduced parts only when a cross pair has a common factor.
fn cancel_cross(
    numerator: &Integer,
    denominator: &Integer,
    reservation: &mut impl Reservation,
) -> Result<Option<(Integer, Integer)>, IntegerReserveError> {
    fn short(value: &Integer) -> Option<core::num::NonZeroU64> {
        u64::try_from(value.native()?.unsigned_abs())
            .ok()
            .and_then(core::num::NonZeroU64::new)
    }

    let divisor = match (short(numerator), short(denominator)) {
        (Some(n), _) if n.get() == 1 => return Ok(None),
        (_, Some(d)) if d.get() == 1 => return Ok(None),
        (Some(n), _) => denominator.gcd_short_reserved(n, reservation)?,
        (_, Some(d)) => numerator.gcd_short_reserved(d, reservation)?,
        (None, None) => numerator.gcd_reserved(denominator, reservation)?,
    };
    if divisor == Integer::one() {
        return Ok(None);
    }
    let divisor = NonZeroInteger::from_proven_nonzero(&divisor);
    Ok(Some((
        numerator.exact_div_reserved(divisor, reservation)?,
        denominator.exact_div_reserved(divisor, reservation)?,
    )))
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

impl Rational {
    /// Copy the admitted payload under the caller's live owner and cancellation.
    pub fn checked_copy(
        &self,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        crate::value_funding::bounded(bounds, storage, |context| {
            crate::scalar_funding::split((|| {
                bounds.poll()?;
                bounds.check(crate::LimitKind::IntegerBits, self.max_part_bits())?;
                bounds.check(crate::LimitKind::ValueOccurrences, 1)?;
                Ok(context.copy_rational(self)?)
            })())
        })
    }
}

impl Rational {
    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn equal_funded<E>(
        &self,
        other: &Self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<bool, crate::OperationError<E>> {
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
    pub(crate) fn new(numerator: Integer, denominator: Integer) -> Result<Self, ZeroDenominator> {
        if denominator.is_zero() {
            return Err(ZeroDenominator);
        }
        Ok(Self::reduce(numerator, denominator))
    }

    /// Normalize admitted numerator and denominator using bounded arithmetic.
    pub fn from_parts(
        numerator: &Integer,
        denominator: &Integer,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        bounds.poll()?;
        bounds.check(
            crate::LimitKind::IntegerBits,
            numerator.magnitude_bits().max(denominator.magnitude_bits()),
        )?;
        bounds.check(crate::LimitKind::ValueOccurrences, 1)?;
        let mut reservation = crate::reservation::BoundedReservation::new(bounds, storage);
        let result = Self::new_reserved(numerator, denominator, &mut reservation);
        let result = reservation.finish_rational(result)?;
        bounds.check(crate::LimitKind::IntegerBits, result.max_part_bits())?;
        Ok(result)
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
        "FR-418-AC-2",
        "FR-418-AC-9"
    )]
    pub(crate) fn new_reserved(
        numerator: &Integer,
        denominator: &Integer,
        reservation: &mut (impl Reservation + ?Sized),
    ) -> Result<Self, RationalReserveError> {
        if denominator.is_zero() {
            return Err(ZeroDenominator.into());
        }
        if numerator.is_zero() {
            reservation
                .poll()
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
    ) -> Result<Result<Self, ZeroDenominator>, crate::OperationError<E>> {
        funding.poll()?;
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
    pub(crate) fn try_clone_with_budget(
        &self,
        budget: &mut (impl IntegerDecimalBudget + ?Sized),
    ) -> Result<Self, IntegerReserveError> {
        budget.poll().map_err(|_| IntegerReserveError::Denied)?;
        Ok(Self {
            numerator: self.numerator.try_clone_with_budget(budget)?,
            denominator: self.denominator.try_clone_with_budget(budget)?,
        })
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
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub(crate) fn from_integer(value: Integer) -> Self {
        crate::value_funding::permitting(|funding| Self::from_integer_funded(value, funding))
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub(crate) fn from_integer_funded<E>(
        value: Integer,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Self, crate::OperationError<E>> {
        let mut adapter = crate::value_funding::NumericReservation {
            funding,
            failure: None,
        };
        let result = Self::from_integer_reserved(value, &mut adapter);
        adapter.finish(result)
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn from_integer_reserved(
        value: Integer,
        reservation: &mut (impl Reservation + ?Sized),
    ) -> Result<Self, IntegerReserveError> {
        reservation
            .poll()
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

    /// The exact value `self / 10^exponent`. The scale is admitted before
    /// power construction and the reduced result is checked before return.
    #[implements("FR-418-AC-19")]
    pub fn divided_by_power_of_ten(
        &self,
        exponent: u64,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        bounds.poll()?;
        bounds.check(crate::LimitKind::ScaleExpansion, exponent)?;
        bounds.check(crate::LimitKind::IntegerBits, self.max_part_bits())?;
        let mut reservation = crate::reservation::BoundedReservation::new(bounds, storage);
        let power = Integer::from(10_i64).pow_reserved(&Integer::from(exponent), &mut reservation);
        let power = reservation.finish(power)?;
        let denominator = self.denominator.mul_reserved(&power, &mut reservation);
        let denominator = reservation.finish(denominator)?;
        let result = Self::new_reserved(&self.numerator, &denominator, &mut reservation);
        let result = reservation.finish_rational(result)?;
        bounds.check(crate::LimitKind::IntegerBits, result.max_part_bits())?;
        Ok(result)
    }

    /// Whether the value is zero.
    pub fn is_zero(&self) -> bool {
        self.numerator.is_zero()
    }

    /// The exact value `self / 2^exponent` (IEEE exact conversions). Total:
    /// the power-of-two denominator is never zero. Callers bound or charge
    /// `exponent` before calling.
    pub(crate) fn divided_by_power_of_two(&self, exponent: u64) -> Self {
        let power = Integer::from_big(num_bigint::BigInt::from(1_u8) << exponent);
        Self::reduce(self.numerator.clone(), self.denominator.mul(&power))
    }

    /// `maxparts(r)` from `bounded execution`.
    pub fn max_part_bits(&self) -> u64 {
        self.numerator
            .magnitude_bits()
            .max(self.denominator.magnitude_bits())
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn arithmetic_parts_funded<E>(
        operation: crate::RationalArithmetic<'_>,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<(Integer, Integer), crate::OperationError<E>> {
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

    /// Multiply canonical operands by cancelling the two cross factors
    /// before forming their products.
    #[implements("FR-418-AC-35", "FR-418-AC-36")]
    pub(crate) fn certificate_product_funded<E>(
        &self,
        other: &Self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Self, crate::OperationError<E>> {
        if self.is_zero() || other.is_zero() {
            return Self::from_integer_funded(Integer::zero(), funding);
        }
        let mut reservation = crate::value_funding::NumericReservation {
            funding,
            failure: None,
        };
        let first = cancel_cross(&self.numerator, &other.denominator, &mut reservation);
        let first = reservation.finish(first)?;
        let second = cancel_cross(&other.numerator, &self.denominator, &mut reservation);
        let second = reservation.finish(second)?;
        let (left_num, right_den) = first
            .as_ref()
            .map_or((&self.numerator, &other.denominator), |(n, d)| (n, d));
        let (right_num, left_den) = second
            .as_ref()
            .map_or((&other.numerator, &self.denominator), |(n, d)| (n, d));

        // The input fractions already have coprime parts. With the two
        // cross pairs also reduced, no prime divides both products.
        Ok(Self {
            numerator: funding.multiply(left_num, right_num)?,
            denominator: funding.multiply(left_den, right_den)?,
        })
    }

    /// Double a canonical rational using only parity. If the denominator
    /// is even, the numerator is already odd and dividing by two suffices.
    #[implements("FR-418-AC-35", "FR-418-AC-36")]
    pub(crate) fn certificate_double_funded<E>(
        &self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Self, crate::OperationError<E>> {
        if self.denominator.is_even() {
            let two = Integer::from(2_i64);
            let mut reservation = crate::value_funding::NumericReservation {
                funding,
                failure: None,
            };
            let denominator = self
                .denominator
                .exact_div_reserved(NonZeroInteger::from_proven_nonzero(&two), &mut reservation);
            let denominator = reservation.finish(denominator)?;
            Ok(Self {
                numerator: funding.copy_integer(&self.numerator)?,
                denominator,
            })
        } else {
            Ok(Self {
                numerator: funding.add(&self.numerator, &self.numerator)?,
                denominator: funding.copy_integer(&self.denominator)?,
            })
        }
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    fn arithmetic_unlimited(operation: crate::RationalArithmetic<'_>) -> Self {
        crate::value_funding::permitting(|funding| Self::arithmetic_funded(operation, funding))
    }

    /// Exact `self + other`. Unmetered; a caller charges before calling.
    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn add(&self, other: &Self) -> Self {
        Self::arithmetic_unlimited(crate::RationalArithmetic::Add(self, other))
    }

    /// Exact `self - other`. Unmetered; a caller charges before calling.
    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn sub(&self, other: &Self) -> Self {
        Self::arithmetic_unlimited(crate::RationalArithmetic::Subtract(self, other))
    }

    /// Exact `-self`.
    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn neg(&self) -> Self {
        crate::value_funding::permitting(|funding| self.neg_funded(funding))
    }

    /// Exact `self × other`. Unmetered; a caller charges before calling.
    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn mul(&self, other: &Self) -> Self {
        Self::arithmetic_unlimited(crate::RationalArithmetic::Multiply(self, other))
    }

    /// Exact `self / other`, or None for a zero divisor. Unmetered; a
    /// caller charges before calling.
    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn div(&self, other: &Self) -> Option<Self> {
        crate::value_funding::permitting(|funding| self.div_funded(other, funding))
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub(crate) fn div_funded<E>(
        &self,
        other: &Self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Option<Self>, crate::OperationError<E>> {
        funding.poll()?;
        if other.is_zero() {
            return Ok(None);
        }
        Self::arithmetic_funded(crate::RationalArithmetic::Divide(self, other), funding).map(Some)
    }
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn neg_funded<E>(
        &self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Self, crate::OperationError<E>> {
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
    ) -> Result<Self, crate::OperationError<E>> {
        let (numerator, denominator) = Self::arithmetic_parts_funded(operation, funding)?;
        Ok(Self::normalize_funded(&numerator, &denominator, funding)?
            .expect("rational operation has a proven nonzero denominator"))
    }
    /// Exact self^exponent, or None for zero raised to a negative power.
    /// Callers bound the result size before calling.
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub fn pow(
        &self,
        exponent: &Integer,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        use crate::LimitKind;
        bounds.poll()?;
        bounds.check(LimitKind::IntegerBits, self.max_part_bits())?;
        bounds.check(LimitKind::IntegerBits, exponent.magnitude_bits())?;
        bounds.check(LimitKind::ValueOccurrences, 1)?;
        if self.is_zero() && exponent.is_negative() {
            return Err(crate::Stop::Semantic(crate::SemanticStop::Undefined(
                crate::Undefined::DivisionByZero,
            )));
        }
        let numerator = self.numerator.pow(exponent, bounds, storage)?;
        let denominator = self.denominator.pow(exponent, bounds, storage)?;
        let (numerator, denominator) = if exponent.is_negative() {
            (denominator, numerator)
        } else {
            (numerator, denominator)
        };
        let mut reservation = crate::reservation::BoundedReservation::new(bounds, storage);
        let value = Self::new_reserved(&numerator, &denominator, &mut reservation);
        let value = reservation.finish_rational(value)?;
        bounds.check(LimitKind::IntegerBits, value.max_part_bits())?;
        Ok(value)
    }
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn pow_funded<E>(
        &self,
        exponent: &Integer,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Option<Self>, crate::OperationError<E>> {
        let numerator = funding.power_integer(&self.numerator, exponent)?;
        let denominator = funding.power_integer(&self.denominator, exponent)?;
        funding.poll()?;
        if exponent.is_negative() {
            funding.poll()?;
            if numerator.is_zero() {
                return Ok(None);
            }
            Self::normalize_funded(&denominator, &numerator, funding).map(Result::ok)
        } else {
            Self::normalize_funded(&numerator, &denominator, funding).map(Result::ok)
        }
    }
}

impl Rational {
    #[implements("FR-418-AC-1", "FR-418-AC-2", "FR-418-AC-4")]
    pub(crate) fn compare_funded<E>(
        &self,
        other: &Self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Ordering, crate::OperationError<E>> {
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

#[cfg(any(test, kani))]
impl Ord for Rational {
    #[implements("FR-418-AC-1")]
    fn cmp(&self, other: &Self) -> Ordering {
        crate::value_funding::permitting(|funding| self.compare_funded(other, funding))
    }
}

#[cfg(any(test, kani))]
impl PartialOrd for Rational {
    #[implements("FR-418-AC-1")]
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[cfg(any(test, kani))]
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

impl RationalDomain {
    /// Copy the admitted payload under the caller's live owner and cancellation.
    pub fn checked_copy(
        &self,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        crate::value_funding::bounded(bounds, storage, |context| {
            crate::scalar_funding::split((|| {
                bounds.poll()?;
                for endpoint in [
                    self.numerator().lower(),
                    self.numerator().upper(),
                    self.denominator().lower(),
                    self.denominator().upper(),
                ] {
                    bounds.check(crate::LimitKind::IntegerBits, endpoint.magnitude_bits())?;
                }
                Ok(self.copy_funded(context)?)
            })())
        })
    }
}

impl RationalDomain {
    #[implements("FR-418-AC-9")]
    pub(crate) fn clone(&self) -> Self {
        crate::value_funding::permitting(|funding| self.copy_funded(funding))
    }
}

#[cfg(any(test, kani))]
impl Clone for RationalDomain {
    fn clone(&self) -> Self {
        RationalDomain::clone(self)
    }
}

impl RationalDomain {
    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn copy_funded<E>(
        &self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Self, crate::OperationError<E>> {
        funding.poll()?;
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
    ) -> Result<bool, crate::OperationError<E>> {
        Ok(self.numerator.equal_funded(&other.numerator, funding)?
            && self.denominator.equal_funded(&other.denominator, funding)?)
    }
}

impl RationalDomain {
    /// Construct the domain, refusing a denominator interval that reaches
    /// below one, since a reduced denominator is always positive.
    pub(crate) fn new(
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

    /// Construct a reduced rational domain with checked endpoint dimensions.
    pub fn construct(
        numerator: IntegerInterval,
        denominator: IntegerInterval,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        crate::value_funding::bounded(bounds, storage, |context| {
            crate::scalar_funding::split((|| {
                bounds.poll()?;
                for endpoint in [
                    numerator.lower(),
                    numerator.upper(),
                    denominator.lower(),
                    denominator.upper(),
                ] {
                    bounds.check(crate::LimitKind::IntegerBits, endpoint.magnitude_bits())?;
                }
                if denominator
                    .lower()
                    .compare_funded(&Integer::one(), context)?
                    .is_lt()
                {
                    return Err(crate::Stop::Semantic(
                        crate::SemanticStop::NonPositiveDenominatorBound,
                    )
                    .into());
                }
                Ok(Self {
                    numerator,
                    denominator,
                })
            })())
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
    pub(crate) fn contains(&self, value: &Rational) -> bool {
        crate::value_funding::permitting(|funding| self.contains_funded(value, funding))
    }

    #[implements("FR-418-AC-2", "FR-418-AC-7")]
    pub(crate) fn contains_funded<E>(
        &self,
        value: &Rational,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<bool, crate::OperationError<E>> {
        Ok(self.numerator.contains_funded(value.numerator(), funding)?
            && self
                .denominator
                .contains_funded(value.denominator(), funding)?)
    }

    /// Whether every member of `other` is a member of `self`, admitting each
    /// endpoint against the integer-bits limit before comparing.
    #[implements("FR-418-AC-27")]
    pub fn contains_domain(
        &self,
        other: &Self,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<bool, crate::Stop> {
        crate::value_funding::bounded(bounds, storage, |funding| {
            crate::scalar_funding::split(self.contains_domain_funded(other, bounds, funding))
        })
    }

    fn contains_domain_funded<E>(
        &self,
        other: &Self,
        bounds: &crate::Bounds,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<bool, crate::scalar_funding::Failure<E>> {
        bounds.poll()?;
        self.admit_endpoints(bounds)?;
        other.admit_endpoints(bounds)?;
        let mut within = |outer: &IntegerInterval, inner: &IntegerInterval| {
            Ok::<_, crate::scalar_funding::Failure<E>>(
                outer
                    .lower()
                    .compare_funded(inner.lower(), funding)?
                    .is_le()
                    && inner
                        .upper()
                        .compare_funded(outer.upper(), funding)?
                        .is_le(),
            )
        };
        Ok(within(&self.numerator, &other.numerator)?
            && within(&self.denominator, &other.denominator)?)
    }

    fn admit_endpoints(&self, bounds: &crate::Bounds) -> Result<(), crate::Stop> {
        for endpoint in [
            self.numerator.lower(),
            self.numerator.upper(),
            self.denominator.lower(),
            self.denominator.upper(),
        ] {
            bounds.check(crate::LimitKind::IntegerBits, endpoint.magnitude_bits())?;
        }
        Ok(())
    }

    /// Whether no member is zero.
    pub fn excludes_zero(&self) -> bool {
        let zero = Integer::zero();
        self.numerator.lower() > &zero || self.numerator.upper() < &zero
    }

    /// The domain of every reduced `-x` for a member `x`: negation keeps the
    /// denominator and negates the numerator. Each materialized integer is
    /// admitted against `bounds` and `storage`.
    #[implements("FR-418-AC-27")]
    pub fn negated(
        &self,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        crate::value_funding::bounded(bounds, storage, |funding| {
            crate::scalar_funding::split(self.negated_funded(bounds, funding))
        })
    }

    fn negated_funded<E>(
        &self,
        bounds: &crate::Bounds,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Self, crate::scalar_funding::Failure<E>> {
        bounds.poll()?;
        self.admit_endpoints(bounds)?;
        let numerator = negated_interval(&self.numerator, bounds, funding)?;
        Ok(Self {
            numerator,
            denominator: self.denominator.copy_funded(funding)?,
        })
    }

    /// A domain containing every reduced `x op y` for members `x` of `self`
    /// and nonzero-divisor members `y` of `other`, derived from interval
    /// arithmetic on the unreduced parts. Reduction keeps a nonzero
    /// numerator's sign and never grows either part, so a strictly positive
    /// numerator starts at one, a strictly negative numerator ends at minus
    /// one, and a zero-straddling numerator retains zero. The denominator is
    /// in `[1, max]`. Each materialized integer is admitted against `bounds`
    /// and `storage`.
    #[implements("FR-418-AC-27")]
    pub fn result_of(
        &self,
        operator: ArithmeticOperator,
        other: &Self,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        crate::value_funding::bounded(bounds, storage, |funding| {
            crate::scalar_funding::split(self.result_of_funded(operator, other, bounds, funding))
        })
    }

    fn result_of_funded<E>(
        &self,
        operator: ArithmeticOperator,
        other: &Self,
        bounds: &crate::Bounds,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Self, crate::scalar_funding::Failure<E>> {
        bounds.poll()?;
        self.admit_endpoints(bounds)?;
        other.admit_endpoints(bounds)?;
        let (numerator, denominator) = match operator {
            ArithmeticOperator::Multiply => (
                product(&self.numerator, &other.numerator, bounds, funding)?,
                multiply(
                    self.denominator.upper(),
                    other.denominator.upper(),
                    bounds,
                    funding,
                )?,
            ),
            ArithmeticOperator::Add | ArithmeticOperator::Subtract => {
                let left = product(&self.numerator, &other.denominator, bounds, funding)?;
                let right = product(&other.numerator, &self.denominator, bounds, funding)?;
                let right = if operator == ArithmeticOperator::Add {
                    right
                } else {
                    negated_interval(&right, bounds, funding)?
                };
                (
                    IntegerInterval::spanning(
                        add(left.lower(), right.lower(), bounds, funding)?,
                        add(left.upper(), right.upper(), bounds, funding)?,
                    ),
                    multiply(
                        self.denominator.upper(),
                        other.denominator.upper(),
                        bounds,
                        funding,
                    )?,
                )
            }
            ArithmeticOperator::Divide => {
                let scaled = product(&self.numerator, &other.denominator, bounds, funding)?;
                let zero = Integer::zero();
                let numerator = if other.numerator.lower() > &zero {
                    scaled
                } else if other.numerator.upper() < &zero {
                    negated_interval(&scaled, bounds, funding)?
                } else {
                    let magnitude = larger(
                        absolute(scaled.lower(), bounds, funding)?,
                        absolute(scaled.upper(), bounds, funding)?,
                    );
                    let low = negate(&magnitude, bounds, funding)?;
                    IntegerInterval::spanning(low, magnitude)
                };
                let divisor = larger(
                    absolute(other.numerator.lower(), bounds, funding)?,
                    absolute(other.numerator.upper(), bounds, funding)?,
                );
                (
                    numerator,
                    multiply(self.denominator.upper(), &divisor, bounds, funding)?,
                )
            }
        };
        let zero = Integer::zero();
        let reduced_numerator = if numerator.lower() > &zero {
            IntegerInterval::spanning(Integer::one(), copy(numerator.upper(), bounds, funding)?)
        } else if numerator.upper() < &zero {
            IntegerInterval::spanning(
                copy(numerator.lower(), bounds, funding)?,
                negate(&Integer::one(), bounds, funding)?,
            )
        } else {
            let lower = if numerator.lower() < &zero {
                copy(numerator.lower(), bounds, funding)?
            } else {
                Integer::zero()
            };
            let upper = if numerator.upper() > &zero {
                copy(numerator.upper(), bounds, funding)?
            } else {
                zero
            };
            IntegerInterval::spanning(lower, upper)
        };
        let denominator = if denominator < Integer::one() {
            Integer::one()
        } else {
            denominator
        };
        Ok(Self {
            numerator: reduced_numerator,
            denominator: IntegerInterval::spanning(Integer::one(), denominator),
        })
    }
}

type Funding<'a, E> = crate::value_funding::Funding<'a, E>;
type Failed<E> = crate::scalar_funding::Failure<E>;

fn arithmetic<E>(
    operation: crate::IntegerArithmetic<'_>,
    bounds: &crate::Bounds,
    funding: &mut Funding<'_, E>,
) -> Result<Integer, Failed<E>> {
    crate::numeric::integer_arithmetic(operation, None, bounds, funding)
}

fn add<E>(
    a: &Integer,
    b: &Integer,
    bounds: &crate::Bounds,
    funding: &mut Funding<'_, E>,
) -> Result<Integer, Failed<E>> {
    arithmetic(crate::IntegerArithmetic::Add(a, b), bounds, funding)
}

fn multiply<E>(
    a: &Integer,
    b: &Integer,
    bounds: &crate::Bounds,
    funding: &mut Funding<'_, E>,
) -> Result<Integer, Failed<E>> {
    arithmetic(crate::IntegerArithmetic::Multiply(a, b), bounds, funding)
}

fn negate<E>(
    a: &Integer,
    bounds: &crate::Bounds,
    funding: &mut Funding<'_, E>,
) -> Result<Integer, Failed<E>> {
    arithmetic(crate::IntegerArithmetic::Negate(a), bounds, funding)
}

fn copy<E>(
    a: &Integer,
    bounds: &crate::Bounds,
    funding: &mut Funding<'_, E>,
) -> Result<Integer, Failed<E>> {
    bounds.check(crate::LimitKind::IntegerBits, a.magnitude_bits())?;
    Ok(funding.copy_integer(a)?)
}

fn absolute<E>(
    a: &Integer,
    bounds: &crate::Bounds,
    funding: &mut Funding<'_, E>,
) -> Result<Integer, Failed<E>> {
    if a.is_negative() {
        negate(a, bounds, funding)
    } else {
        copy(a, bounds, funding)
    }
}

fn larger(a: Integer, b: Integer) -> Integer {
    if a >= b {
        a
    } else {
        b
    }
}

/// The interval of every `-x` for a member `x` of `interval`.
fn negated_interval<E>(
    interval: &IntegerInterval,
    bounds: &crate::Bounds,
    funding: &mut Funding<'_, E>,
) -> Result<IntegerInterval, Failed<E>> {
    let lower = negate(interval.upper(), bounds, funding)?;
    let upper = negate(interval.lower(), bounds, funding)?;
    Ok(IntegerInterval::spanning(lower, upper))
}

/// The hull of every product of a member of `left` and a member of `right`.
fn product<E>(
    left: &IntegerInterval,
    right: &IntegerInterval,
    bounds: &crate::Bounds,
    funding: &mut Funding<'_, E>,
) -> Result<IntegerInterval, Failed<E>> {
    let mut corners = [
        multiply(left.lower(), right.lower(), bounds, funding)?,
        multiply(left.lower(), right.upper(), bounds, funding)?,
        multiply(left.upper(), right.lower(), bounds, funding)?,
        multiply(left.upper(), right.upper(), bounds, funding)?,
    ];
    corners.sort_unstable();
    let [lower, _, _, upper] = corners;
    Ok(IntegerInterval::spanning(lower, upper))
}

impl PartialEq for RationalDomain {
    #[implements("FR-418-AC-1")]
    fn eq(&self, other: &Self) -> bool {
        self.numerator == other.numerator && self.denominator == other.denominator
    }
}

impl PartialEq for Rational {
    #[implements("FR-418-AC-1")]
    fn eq(&self, other: &Self) -> bool {
        self.numerator == other.numerator && self.denominator == other.denominator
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

impl Rational {
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub(crate) fn clone(&self) -> Self {
        crate::value_funding::permitting(|funding| funding.copy_rational(self))
    }
}

#[cfg(any(test, kani))]
impl Clone for Rational {
    fn clone(&self) -> Self {
        Rational::clone(self)
    }
}

#[cfg(test)]
mod tests {

    use super::*;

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
        use crate::{Bounds, Cancel, StorageBudget, StorageClass, ValueLimits};
        let bounds = Bounds::new(
            ValueLimits {
                integer_bits: 64,
                decimal_digits: 32,
                scale_expansion: 32,
                text_input_bytes: 64,
                text_scalars: 64,
                normalized_scalars: 64,
                unit_edges: 8,
                value_occurrences: 8,
            },
            Cancel::new(),
        );
        let storage = StorageBudget::new(StorageClass::Builder, 1 << 20);
        let domain = |lower, upper| {
            RationalDomain::new(
                IntegerInterval::new(Integer::from(lower), Integer::from(upper)).unwrap(),
                IntegerInterval::new(Integer::one(), Integer::one()).unwrap(),
            )
            .unwrap()
        };
        let times = |left: &RationalDomain, right: &RationalDomain| {
            left.result_of(ArithmeticOperator::Multiply, right, &bounds, &storage)
                .unwrap()
        };

        let positive = domain(1_i64, 9_i64);
        assert_eq!(
            times(&positive, &positive).numerator(),
            &IntegerInterval::new(Integer::one(), Integer::from(81_u64)).unwrap()
        );
        let negative = domain(-9_i64, -1_i64);
        assert_eq!(
            times(&negative, &positive).numerator(),
            &IntegerInterval::new(Integer::from(-81_i64), Integer::from(-1_i64)).unwrap()
        );
        let mixed = domain(-2_i64, 3_i64);
        assert_eq!(
            times(&mixed, &mixed).numerator(),
            &IntegerInterval::new(Integer::from(-6_i64), Integer::from(9_i64)).unwrap()
        );
        let zero_straddling = domain(0_i64, 3_i64);
        assert_eq!(
            times(&zero_straddling, &zero_straddling).numerator(),
            &IntegerInterval::new(Integer::zero(), Integer::from(9_u64)).unwrap()
        );
    }
}
