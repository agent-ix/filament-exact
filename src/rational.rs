// SPDX-License-Identifier: AGPL-3.0-or-later
//! Reduced exact rationals with a positive denominator.
//!
//! Public arithmetic and scale/power construction use immutable value bounds,
//! the original cancellation handle. Crate-private
//! arithmetic primitives support those operations and independent fixtures.

#[cfg(kani)]
mod agreement;

use core::cmp::Ordering;
use core::fmt;
use ix_trace_rs::implements;

use crate::integer::limbs::finish_arithmetic;
use crate::integer::{
    Integer, IntegerDecimalBudget, IntegerError, IntegerInterval, NonZeroInteger,
};
use crate::numeric::ArithmeticOperator;
use crate::value_traversal::integer_operation;
use crate::Cancel;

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
    cancel: Option<&Cancel>,
) -> Result<Option<(Integer, Integer)>, IntegerError> {
    fn short(value: &Integer) -> Option<core::num::NonZeroU64> {
        u64::try_from(value.native()?.unsigned_abs())
            .ok()
            .and_then(core::num::NonZeroU64::new)
    }

    let divisor = match (short(numerator), short(denominator)) {
        (Some(n), _) if n.get() == 1 => return Ok(None),
        (_, Some(d)) if d.get() == 1 => return Ok(None),
        (Some(n), _) => denominator.gcd_short_limbs(n, cancel)?,
        (_, Some(d)) => numerator.gcd_short_limbs(d, cancel)?,
        (None, None) => numerator.gcd_limbs(denominator, cancel)?,
    };
    if divisor == Integer::one() {
        return Ok(None);
    }
    let divisor = NonZeroInteger::from_proven_nonzero(&divisor);
    Ok(Some((
        numerator.exact_div_limbs(divisor, cancel)?,
        denominator.exact_div_limbs(divisor, cancel)?,
    )))
}

/// A rational with a zero denominator was requested.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("zero rational denominator")]
pub struct ZeroDenominator;

/// Rational construction refused its denominator or stopped during arithmetic.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[implements("FR-416-AC-4")]
pub enum RationalError {
    /// The denominator was zero, before any storage request.
    #[error(transparent)]
    ZeroDenominator(#[from] ZeroDenominator),
    /// Integer computation failed before the rational was reduced.
    #[error(transparent)]
    Reserve(#[from] IntegerError),
}

#[implements("FR-416-AC-4")]
pub(crate) fn finish_reduction(
    result: Result<Rational, RationalError>,
) -> Result<Rational, crate::Stop> {
    match result {
        Ok(value) => Ok(value),
        Err(RationalError::Reserve(error)) => finish_arithmetic(Err(error)),
        Err(RationalError::ZeroDenominator(_)) => Err(crate::Stop::Semantic(
            crate::SemanticStop::Undefined(crate::Undefined::DivisionByZero),
        )),
    }
}

impl Rational {
    /// Copy the admitted payload under the caller's live owner and cancellation.
    pub fn checked_copy(
        &self,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        crate::value_traversal::bounded(bounds, storage, |context| {
            crate::operation_result::split((|| {
                bounds.check(crate::LimitKind::IntegerBits, self.max_part_bits())?;
                bounds.check(crate::LimitKind::ValueOccurrences, 1)?;
                Ok(context.copy_rational_for_owner(self)?)
            })())
        })
    }
}

impl Rational {
    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn equal_with_traversal<E>(
        &self,
        other: &Self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<bool, crate::OperationError<E>> {
        Ok(self
            .numerator
            .compare_with_traversal(&other.numerator, traversal)?
            .is_eq()
            && self
                .denominator
                .compare_with_traversal(&other.denominator, traversal)?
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
    ) -> Result<Self, crate::Stop> {
        bounds.check(
            crate::LimitKind::IntegerBits,
            numerator.magnitude_bits().max(denominator.magnitude_bits()),
        )?;
        bounds.check(crate::LimitKind::ValueOccurrences, 1)?;
        let cancel = Some(bounds.cancel());
        let result = Self::reduce_parts(numerator, denominator, cancel);
        let result = finish_reduction(result)?;
        bounds.check(crate::LimitKind::IntegerBits, result.max_part_bits())?;
        Ok(result)
    }

    /// Reduce a borrowed fraction and make its denominator positive.
    #[implements(
        "FR-416-AC-1",
        "FR-416-AC-2",
        "FR-416-AC-4",
        "FR-418-AC-2",
        "FR-418-AC-9"
    )]
    pub(crate) fn reduce_parts(
        numerator: &Integer,
        denominator: &Integer,
        cancel: Option<&Cancel>,
    ) -> Result<Self, RationalError> {
        if denominator.is_zero() {
            return Err(ZeroDenominator.into());
        }
        if numerator.is_zero() {
            return Ok(Self::from_integer(Integer::zero()));
        }
        let divisor = numerator.gcd_limbs(denominator, cancel)?;
        // Divide both parts by a gcd with the denominator's sign. In particular,
        // this avoids unreserved negation of a large part or inline minimum.
        let divisor = if denominator.is_negative() {
            divisor.mul_limbs(&Integer::from(-1_i64), cancel)?
        } else {
            divisor
        };
        // The nonzero denominator makes the gcd nonzero; its sign is immaterial.
        let divisor = NonZeroInteger::from_proven_nonzero(&divisor);
        Ok(Self {
            numerator: numerator.exact_div_limbs(divisor, cancel)?,
            denominator: denominator.exact_div_limbs(divisor, cancel)?,
        })
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn normalize_with_traversal<E>(
        numerator: &Integer,
        denominator: &Integer,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Result<Self, ZeroDenominator>, crate::OperationError<E>> {
        match Self::reduce_parts(numerator, denominator, traversal.cancel()) {
            Ok(value) => Ok(Ok(value)),
            Err(RationalError::ZeroDenominator(error)) => Ok(Err(error)),
            Err(RationalError::Reserve(error)) => integer_operation(Err(error)),
        }
    }

    pub(crate) fn copy_parts(&self, cancel: Option<&Cancel>) -> Result<Self, IntegerError> {
        Ok(Self {
            numerator: self.numerator.copy_value_limbs(cancel)?,
            denominator: self.denominator.copy_value_limbs(cancel)?,
        })
    }

    /// Copy the original numerator and denominator through a caller budget.
    /// The stored fraction is preserved as-is; this does not reduce or
    /// otherwise reconstruct it.
    #[implements("FR-390-AC-10")]
    pub(crate) fn try_clone_with_budget(
        &self,
        budget: &mut (impl IntegerDecimalBudget + ?Sized),
    ) -> Result<Self, IntegerError> {
        Ok(Self {
            numerator: self.numerator.try_clone_with_budget(budget)?,
            denominator: self.denominator.try_clone_with_budget(budget)?,
        })
    }

    /// Reduce a fraction whose denominator is known to be nonzero.
    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    fn reduce(numerator: Integer, denominator: Integer) -> Self {
        crate::value_traversal::permitting(|traversal| {
            Self::normalize_with_traversal(&numerator, &denominator, traversal)
        })
        .expect("reduce receives a proven nonzero denominator")
    }

    /// The exact integer `value/1`.
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub(crate) fn from_integer(value: Integer) -> Self {
        Self {
            numerator: value,
            denominator: Integer::one(),
        }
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
    ) -> Result<Self, crate::Stop> {
        bounds.check(crate::LimitKind::ScaleExpansion, exponent)?;
        bounds.check(crate::LimitKind::IntegerBits, self.max_part_bits())?;
        let cancel = Some(bounds.cancel());
        let power = Integer::from(10_i64).pow_limbs(&Integer::from(exponent), cancel);
        let power = finish_arithmetic(power)?;
        let denominator = self.denominator.mul_limbs(&power, cancel);
        let denominator = finish_arithmetic(denominator)?;
        let result = Self::reduce_parts(&self.numerator, &denominator, cancel);
        let result = finish_reduction(result)?;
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
    pub(crate) fn arithmetic_parts_with_traversal<E>(
        operation: crate::RationalArithmetic<'_>,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<(Integer, Integer), crate::OperationError<E>> {
        use crate::RationalArithmetic;
        Ok(match operation {
            RationalArithmetic::Add(left, right) => {
                let first = traversal.multiply(left.numerator(), right.denominator())?;
                let second = traversal.multiply(right.numerator(), left.denominator())?;
                (
                    traversal.add(&first, &second)?,
                    traversal.multiply(left.denominator(), right.denominator())?,
                )
            }
            RationalArithmetic::Subtract(left, right) => {
                let first = traversal.multiply(left.numerator(), right.denominator())?;
                let second = traversal.multiply(right.numerator(), left.denominator())?;
                (
                    traversal.subtract(&first, &second)?,
                    traversal.multiply(left.denominator(), right.denominator())?,
                )
            }
            RationalArithmetic::Multiply(left, right) => (
                traversal.multiply(left.numerator(), right.numerator())?,
                traversal.multiply(left.denominator(), right.denominator())?,
            ),
            RationalArithmetic::Divide(left, right) => (
                traversal.multiply(left.numerator(), right.denominator())?,
                traversal.multiply(left.denominator(), right.numerator())?,
            ),
            RationalArithmetic::Negate(operand) => (
                traversal.subtract(&Integer::zero(), operand.numerator())?,
                traversal.copy_integer(operand.denominator())?,
            ),
        })
    }

    /// Multiply canonical operands by cancelling the two cross factors
    /// before forming their products.
    #[implements("FR-418-AC-35", "FR-418-AC-36")]
    pub(crate) fn certificate_product_with_traversal<E>(
        &self,
        other: &Self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Self, crate::OperationError<E>> {
        if self.is_zero() || other.is_zero() {
            return Ok(Self::from_integer(Integer::zero()));
        }
        let first = integer_operation(cancel_cross(
            &self.numerator,
            &other.denominator,
            traversal.cancel(),
        ))?;
        let second = integer_operation(cancel_cross(
            &other.numerator,
            &self.denominator,
            traversal.cancel(),
        ))?;
        let (left_num, right_den) = first
            .as_ref()
            .map_or((&self.numerator, &other.denominator), |(n, d)| (n, d));
        let (right_num, left_den) = second
            .as_ref()
            .map_or((&other.numerator, &self.denominator), |(n, d)| (n, d));

        // The input fractions already have coprime parts. With the two
        // cross pairs also reduced, no prime divides both products.
        Ok(Self {
            numerator: traversal.multiply(left_num, right_num)?,
            denominator: traversal.multiply(left_den, right_den)?,
        })
    }

    /// Double a canonical rational using only parity. If the denominator
    /// is even, the numerator is already odd and dividing by two suffices.
    #[implements("FR-418-AC-35", "FR-418-AC-36")]
    pub(crate) fn certificate_double_with_traversal<E>(
        &self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Self, crate::OperationError<E>> {
        if self.denominator.is_even() {
            let two = Integer::from(2_i64);
            let denominator = integer_operation(self.denominator.exact_div_limbs(
                NonZeroInteger::from_proven_nonzero(&two),
                traversal.cancel(),
            ))?;
            Ok(Self {
                numerator: traversal.copy_integer(&self.numerator)?,
                denominator,
            })
        } else {
            Ok(Self {
                numerator: traversal.add(&self.numerator, &self.numerator)?,
                denominator: traversal.copy_integer(&self.denominator)?,
            })
        }
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    fn arithmetic_unlimited(operation: crate::RationalArithmetic<'_>) -> Self {
        crate::value_traversal::permitting(|traversal| {
            Self::arithmetic_with_traversal(operation, traversal)
        })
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
        crate::value_traversal::permitting(|traversal| self.neg_with_traversal(traversal))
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
        crate::value_traversal::permitting(|traversal| self.div_with_traversal(other, traversal))
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub(crate) fn div_with_traversal<E>(
        &self,
        other: &Self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Option<Self>, crate::OperationError<E>> {
        if other.is_zero() {
            return Ok(None);
        }
        Self::arithmetic_with_traversal(crate::RationalArithmetic::Divide(self, other), traversal)
            .map(Some)
    }
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn neg_with_traversal<E>(
        &self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Self, crate::OperationError<E>> {
        let (numerator, denominator) = Self::arithmetic_parts_with_traversal(
            crate::RationalArithmetic::Negate(self),
            traversal,
        )?;
        Ok(Self {
            numerator,
            denominator,
        })
    }
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn arithmetic_with_traversal<E>(
        operation: crate::RationalArithmetic<'_>,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Self, crate::OperationError<E>> {
        let (numerator, denominator) = Self::arithmetic_parts_with_traversal(operation, traversal)?;
        Ok(
            Self::normalize_with_traversal(&numerator, &denominator, traversal)?
                .expect("rational operation has a proven nonzero denominator"),
        )
    }
    /// Exact self^exponent, or None for zero raised to a negative power.
    /// Callers bound the result size before calling.
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub fn pow(&self, exponent: &Integer, bounds: &crate::Bounds) -> Result<Self, crate::Stop> {
        use crate::LimitKind;
        bounds.check(LimitKind::IntegerBits, self.max_part_bits())?;
        bounds.check(LimitKind::IntegerBits, exponent.magnitude_bits())?;
        bounds.check(LimitKind::ValueOccurrences, 1)?;
        if self.is_zero() && exponent.is_negative() {
            return Err(crate::Stop::Semantic(crate::SemanticStop::Undefined(
                crate::Undefined::DivisionByZero,
            )));
        }
        let numerator = self.numerator.pow(exponent, bounds)?;
        let denominator = self.denominator.pow(exponent, bounds)?;
        let (numerator, denominator) = if exponent.is_negative() {
            (denominator, numerator)
        } else {
            (numerator, denominator)
        };
        let cancel = Some(bounds.cancel());
        let value = Self::reduce_parts(&numerator, &denominator, cancel);
        let value = finish_reduction(value)?;
        bounds.check(LimitKind::IntegerBits, value.max_part_bits())?;
        Ok(value)
    }
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn pow_with_traversal<E>(
        &self,
        exponent: &Integer,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Option<Self>, crate::OperationError<E>> {
        let numerator = traversal.power_integer(&self.numerator, exponent)?;
        let denominator = traversal.power_integer(&self.denominator, exponent)?;
        if exponent.is_negative() {
            if numerator.is_zero() {
                return Ok(None);
            }
            Self::normalize_with_traversal(&denominator, &numerator, traversal).map(Result::ok)
        } else {
            Self::normalize_with_traversal(&numerator, &denominator, traversal).map(Result::ok)
        }
    }
}

impl Rational {
    #[implements("FR-418-AC-1", "FR-418-AC-2", "FR-418-AC-4")]
    pub(crate) fn compare_with_traversal<E>(
        &self,
        other: &Self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Ordering, crate::OperationError<E>> {
        // Denominators are positive, so cross multiplication preserves order.
        let left = traversal.multiply(&self.numerator, &other.denominator)?;
        let right = traversal.multiply(&other.numerator, &self.denominator)?;
        left.compare_with_traversal(&right, traversal)
    }
}

#[cfg(any(test, kani))]
impl Ord for Rational {
    #[implements("FR-418-AC-1")]
    fn cmp(&self, other: &Self) -> Ordering {
        crate::value_traversal::permitting(|traversal| {
            self.compare_with_traversal(other, traversal)
        })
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
        crate::value_traversal::bounded(bounds, storage, |context| {
            crate::operation_result::split((|| {
                for endpoint in [
                    self.numerator().lower(),
                    self.numerator().upper(),
                    self.denominator().lower(),
                    self.denominator().upper(),
                ] {
                    bounds.check(crate::LimitKind::IntegerBits, endpoint.magnitude_bits())?;
                }
                Ok(self.copy_for_owner(context)?)
            })())
        })
    }
}

impl RationalDomain {
    #[implements("FR-418-AC-9")]
    pub(crate) fn clone(&self) -> Self {
        crate::value_traversal::permitting(|traversal| self.copy_with_traversal(traversal))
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
    pub(crate) fn copy_with_traversal<E>(
        &self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Self, crate::OperationError<E>> {
        Ok(Self {
            numerator: self.numerator.copy_with_traversal(traversal)?,
            denominator: self.denominator.copy_with_traversal(traversal)?,
        })
    }

    pub(crate) fn copy_for_owner<E>(
        &self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Self, crate::OperationError<E>> {
        Ok(Self {
            numerator: self.numerator.copy_for_owner(traversal)?,
            denominator: self.denominator.copy_for_owner(traversal)?,
        })
    }

    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn equal_with_traversal<E>(
        &self,
        other: &Self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<bool, crate::OperationError<E>> {
        Ok(self
            .numerator
            .equal_with_traversal(&other.numerator, traversal)?
            && self
                .denominator
                .equal_with_traversal(&other.denominator, traversal)?)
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
    ) -> Result<Self, crate::Stop> {
        crate::value_traversal::scalar(bounds, |context| {
            crate::operation_result::split((|| {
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
                    .compare_with_traversal(&Integer::one(), context)?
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
        crate::value_traversal::permitting(|traversal| {
            self.contains_with_traversal(value, traversal)
        })
    }

    #[implements("FR-418-AC-2", "FR-418-AC-7")]
    pub(crate) fn contains_with_traversal<E>(
        &self,
        value: &Rational,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<bool, crate::OperationError<E>> {
        Ok(self
            .numerator
            .contains_with_traversal(value.numerator(), traversal)?
            && self
                .denominator
                .contains_with_traversal(value.denominator(), traversal)?)
    }

    /// Whether every member of `other` is a member of `self`, admitting each
    /// endpoint against the integer-bits limit before comparing.
    #[implements("FR-418-AC-27")]
    pub fn contains_domain(
        &self,
        other: &Self,
        bounds: &crate::Bounds,
    ) -> Result<bool, crate::Stop> {
        crate::value_traversal::scalar(bounds, |traversal| {
            crate::operation_result::split(
                self.contains_domain_with_traversal(other, bounds, traversal),
            )
        })
    }

    fn contains_domain_with_traversal<E>(
        &self,
        other: &Self,
        bounds: &crate::Bounds,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<bool, crate::operation_result::Failure<E>> {
        self.admit_endpoints(bounds)?;
        other.admit_endpoints(bounds)?;
        let mut within = |outer: &IntegerInterval, inner: &IntegerInterval| {
            Ok::<_, crate::operation_result::Failure<E>>(
                outer
                    .lower()
                    .compare_with_traversal(inner.lower(), traversal)?
                    .is_le()
                    && inner
                        .upper()
                        .compare_with_traversal(outer.upper(), traversal)?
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
    pub fn negated(&self, bounds: &crate::Bounds) -> Result<Self, crate::Stop> {
        crate::value_traversal::scalar(bounds, |traversal| {
            crate::operation_result::split(self.negated_with_traversal(bounds, traversal))
        })
    }

    fn negated_with_traversal<E>(
        &self,
        bounds: &crate::Bounds,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Self, crate::operation_result::Failure<E>> {
        self.admit_endpoints(bounds)?;
        let numerator = negated_interval(&self.numerator, bounds, traversal)?;
        Ok(Self {
            numerator,
            denominator: self.denominator.copy_with_traversal(traversal)?,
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
    ) -> Result<Self, crate::Stop> {
        crate::value_traversal::scalar(bounds, |traversal| {
            crate::operation_result::split(
                self.result_of_with_traversal(operator, other, bounds, traversal),
            )
        })
    }

    fn result_of_with_traversal<E>(
        &self,
        operator: ArithmeticOperator,
        other: &Self,
        bounds: &crate::Bounds,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Self, crate::operation_result::Failure<E>> {
        self.admit_endpoints(bounds)?;
        other.admit_endpoints(bounds)?;
        let (numerator, denominator) = match operator {
            ArithmeticOperator::Multiply => (
                product(&self.numerator, &other.numerator, bounds, traversal)?,
                multiply(
                    self.denominator.upper(),
                    other.denominator.upper(),
                    bounds,
                    traversal,
                )?,
            ),
            ArithmeticOperator::Add | ArithmeticOperator::Subtract => {
                let left = product(&self.numerator, &other.denominator, bounds, traversal)?;
                let right = product(&other.numerator, &self.denominator, bounds, traversal)?;
                let right = if operator == ArithmeticOperator::Add {
                    right
                } else {
                    negated_interval(&right, bounds, traversal)?
                };
                (
                    IntegerInterval::spanning(
                        add(left.lower(), right.lower(), bounds, traversal)?,
                        add(left.upper(), right.upper(), bounds, traversal)?,
                    ),
                    multiply(
                        self.denominator.upper(),
                        other.denominator.upper(),
                        bounds,
                        traversal,
                    )?,
                )
            }
            ArithmeticOperator::Divide => {
                let scaled = product(&self.numerator, &other.denominator, bounds, traversal)?;
                let zero = Integer::zero();
                let numerator = if other.numerator.lower() > &zero {
                    scaled
                } else if other.numerator.upper() < &zero {
                    negated_interval(&scaled, bounds, traversal)?
                } else {
                    let magnitude = larger(
                        absolute(scaled.lower(), bounds, traversal)?,
                        absolute(scaled.upper(), bounds, traversal)?,
                    );
                    let low = negate(&magnitude, bounds, traversal)?;
                    IntegerInterval::spanning(low, magnitude)
                };
                let divisor = larger(
                    absolute(other.numerator.lower(), bounds, traversal)?,
                    absolute(other.numerator.upper(), bounds, traversal)?,
                );
                (
                    numerator,
                    multiply(self.denominator.upper(), &divisor, bounds, traversal)?,
                )
            }
        };
        let zero = Integer::zero();
        let reduced_numerator = if numerator.lower() > &zero {
            IntegerInterval::spanning(Integer::one(), copy(numerator.upper(), bounds, traversal)?)
        } else if numerator.upper() < &zero {
            IntegerInterval::spanning(
                copy(numerator.lower(), bounds, traversal)?,
                negate(&Integer::one(), bounds, traversal)?,
            )
        } else {
            let lower = if numerator.lower() < &zero {
                copy(numerator.lower(), bounds, traversal)?
            } else {
                Integer::zero()
            };
            let upper = if numerator.upper() > &zero {
                copy(numerator.upper(), bounds, traversal)?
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

type Traversal<'a, E> = crate::value_traversal::Traversal<'a, E>;
type Failed<E> = crate::operation_result::Failure<E>;

fn arithmetic<E>(
    operation: crate::IntegerArithmetic<'_>,
    bounds: &crate::Bounds,
    traversal: &mut Traversal<'_, E>,
) -> Result<Integer, Failed<E>> {
    crate::numeric::integer_arithmetic(operation, None, bounds, traversal)
}

fn add<E>(
    a: &Integer,
    b: &Integer,
    bounds: &crate::Bounds,
    traversal: &mut Traversal<'_, E>,
) -> Result<Integer, Failed<E>> {
    arithmetic(crate::IntegerArithmetic::Add(a, b), bounds, traversal)
}

fn multiply<E>(
    a: &Integer,
    b: &Integer,
    bounds: &crate::Bounds,
    traversal: &mut Traversal<'_, E>,
) -> Result<Integer, Failed<E>> {
    arithmetic(crate::IntegerArithmetic::Multiply(a, b), bounds, traversal)
}

fn negate<E>(
    a: &Integer,
    bounds: &crate::Bounds,
    traversal: &mut Traversal<'_, E>,
) -> Result<Integer, Failed<E>> {
    arithmetic(crate::IntegerArithmetic::Negate(a), bounds, traversal)
}

fn copy<E>(
    a: &Integer,
    bounds: &crate::Bounds,
    traversal: &mut Traversal<'_, E>,
) -> Result<Integer, Failed<E>> {
    bounds.check(crate::LimitKind::IntegerBits, a.magnitude_bits())?;
    Ok(traversal.copy_integer(a)?)
}

fn absolute<E>(
    a: &Integer,
    bounds: &crate::Bounds,
    traversal: &mut Traversal<'_, E>,
) -> Result<Integer, Failed<E>> {
    if a.is_negative() {
        negate(a, bounds, traversal)
    } else {
        copy(a, bounds, traversal)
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
    traversal: &mut Traversal<'_, E>,
) -> Result<IntegerInterval, Failed<E>> {
    let lower = negate(interval.upper(), bounds, traversal)?;
    let upper = negate(interval.lower(), bounds, traversal)?;
    Ok(IntegerInterval::spanning(lower, upper))
}

/// The hull of every product of a member of `left` and a member of `right`.
fn product<E>(
    left: &IntegerInterval,
    right: &IntegerInterval,
    bounds: &crate::Bounds,
    traversal: &mut Traversal<'_, E>,
) -> Result<IntegerInterval, Failed<E>> {
    let mut corners = [
        multiply(left.lower(), right.lower(), bounds, traversal)?,
        multiply(left.lower(), right.upper(), bounds, traversal)?,
        multiply(left.upper(), right.lower(), bounds, traversal)?,
        multiply(left.upper(), right.upper(), bounds, traversal)?,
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
        crate::value_traversal::permitting(|traversal| traversal.copy_rational(self))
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

    #[test]
    fn small_inline_rational_checked_copy_does_not_poll_or_reserve() {
        use crate::{Bounds, Cancel, CancelCause, StorageBudget, StorageClass, ValueLimits};
        let cancel = Cancel::new();
        cancel.cancel(CancelCause::Requested);
        let bounds = Bounds::new(
            ValueLimits {
                integer_bits: 128,
                decimal_digits: 128,
                scale_expansion: 128,
                text_input_bytes: 128,
                text_scalars: 128,
                normalized_scalars: 128,
                unit_edges: 128,
                value_occurrences: 128,
            },
            cancel,
        );
        let storage = StorageBudget::new(StorageClass::Workspace, 0);
        let half = Rational::new(Integer::one(), Integer::from(2_u64)).unwrap();
        assert_eq!(half.checked_copy(&bounds, &storage).unwrap(), half);
        assert_eq!(storage.live(), 0);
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
            left.result_of(ArithmeticOperator::Multiply, right, &bounds)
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
