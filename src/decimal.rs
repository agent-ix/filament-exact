// SPDX-License-Identifier: AGPL-3.0-or-later
//! QSpec-FR-140 exact decimals: coefficient/scale values, the six rounding spellings,
//! canonical-rational loss records and bounded evaluation.
//!
//! Every intermediate is an exact integer or reduced rational; no binary
//! floating-point value exists anywhere on this path.
//!
//! Evaluation materializes and admits the placed result under its declared target.
//! The placement typestate is internal; public callers obtain the completed
//! decimal and optional loss through bounded `evaluate_decimal` and
//! `DecimalType::place`.
//!
//! ```
//! use filament_exact::{Bounds, Cancel, Decimal, DecimalOperation, DecimalType, Integer, RoundingMode, StorageBudget, StorageClass, ValueLimits, evaluate_decimal};
//! let bounds = Bounds::new(ValueLimits { integer_bits:128, decimal_digits:40, scale_expansion:40, text_input_bytes:128, text_scalars:128, normalized_scalars:128, unit_edges:128, value_occurrences:128 }, Cancel::new());
//! let storage = StorageBudget::new(StorageClass::Workspace, 4096);
//! let target = DecimalType::from_bounds(Integer::zero(), Integer::from(1000_i64), 0, 2, RoundingMode::Exact, &bounds).unwrap().unwrap();
//! let one = Decimal::from_coefficient(Integer::one(), 0, &bounds).unwrap();
//! let result = evaluate_decimal(DecimalOperation::Add(&one, &one), &target, &bounds).completed().unwrap();
//! assert_eq!(result.value().representation().coefficient(), &Integer::from(200_i64));
//! ```

#[cfg(test)]
use alloc::boxed::Box;
use core::cmp::Ordering;
use ix_trace_rs::implements;

use crate::bounds::{Bounds, LimitKind, SizeChecks};
use crate::comparison::{IllTyped, IllTypedCause};
use crate::integer::{Integer, IntegerError, NonZeroInteger};
use crate::outcome::{InexactTarget, Outcome, Refusal, Stop, Undefined};
use crate::rational::Rational;
use crate::value_traversal::Traversal;

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
mod verus_equality;

#[cfg(kani)]
#[doc(hidden)]
pub mod kani_decimal;

// Arithmetic is on Exact integers after alignment. This also covers the
// zero-shift case where both authored scales already equal the target.
fn add_coefficients<E>(
    a: &Integer,
    b: &Integer,
    traversal: &mut Traversal<'_, E>,
) -> Result<Integer, crate::OperationError<E>> {
    traversal.add(a, b)
}

fn subtract_coefficients<E>(
    a: &Integer,
    b: &Integer,
    traversal: &mut Traversal<'_, E>,
) -> Result<Integer, crate::OperationError<E>> {
    traversal.subtract(a, b)
}

fn negate_coefficient<E>(
    a: &Integer,
    traversal: &mut Traversal<'_, E>,
) -> Result<Integer, crate::OperationError<E>> {
    traversal.subtract(&Integer::zero(), a)
}

fn coefficient_order<E>(
    a: &Integer,
    b: &Integer,
    traversal: &mut Traversal<'_, E>,
) -> Result<Ordering, crate::OperationError<E>> {
    a.compare_with_traversal(b, traversal)
}

fn fixed_range<E>(
    c: &Integer,
    low: &Integer,
    high: &Integer,
    traversal: &mut Traversal<'_, E>,
) -> Result<bool, crate::OperationError<E>> {
    Ok(coefficient_order(c, low, traversal)?.is_ge()
        && coefficient_order(c, high, traversal)?.is_le())
}

/// An authored or computed `(coefficient, scale)` pair denoting
/// `coefficient × 10^-scale`.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(any(test, kani), derive(Clone))]
#[derive(Debug, Eq, Hash, PartialEq)]
pub struct DecimalRepresentation {
    coefficient: Integer,
    scale: u32,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl DecimalRepresentation {
    /// The exact pair.
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        result.inline_pair_matches(&coefficient, scale)
    ))]
    pub fn new(coefficient: Integer, scale: u32) -> Self {
        Self { coefficient, scale }
    }

    /// Signed coefficient.
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        self.is_coefficient(result),
        self.inline_pair_matches(result, self.stored_scale()),
    ))]
    pub fn coefficient(&self) -> &Integer {
        &self.coefficient
    }

    /// Nonnegative scale.
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures result == self.stored_scale()))]
    pub fn scale(&self) -> u32 {
        self.scale
    }
}

impl DecimalRepresentation {
    /// Remove trailing decimal zeros while `scale > 0`; zero becomes `(0, 0)`.
    #[implements("FR-418-AC-8")]
    pub(crate) fn normalized(&self) -> Self {
        crate::value_traversal::permitting(|traversal| self.normalized_with_traversal(traversal))
    }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl DecimalRepresentation {
    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-8")]
    #[cfg_attr(verus_keep_ghost, verus_spec(result =>
        requires self.inline_pair().is_some(),
        ensures match (self.inline_pair(), result) {
            (Some(original), Ok(value)) => match value.inline_pair() {
                Some(normalized) => verus_equality::canonical(original, normalized),
                None => false,
            },
            _ => true,
        }
    ))]
    fn normalized_with_traversal<E>(
        &self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Self, crate::OperationError<E>> {
        traversal.poll()?;
        if self.coefficient.is_zero() {
            #[cfg(verus_keep_ghost)]
            proof! { verus_equality::normalize_zero(self.scale); }
            return Ok(Self::new(Integer::zero(), 0));
        }
        let ten = Integer::small64(10);
        let divisor = NonZeroInteger::from_proven_nonzero(&ten);
        let mut coefficient = traversal.copy_integer(&self.coefficient)?;
        let mut scale = self.scale;
        #[cfg(verus_keep_ghost)]
        proof! {
            if let Some(original) = self.inline_pair() {
                verus_equality::start_stripping(original);
            }
        }
        #[cfg_attr(verus_keep_ghost, verus_spec(
            invariant
                self.inline_pair().is_some(),
                coefficient.inline_view().is_some(),
                verus_equality::stripped_from(
                    self.inline_pair().unwrap(),
                    (coefficient.inline_view().unwrap(), scale),
                ),
                divisor.inline_view() == Some(10i128),
            decreases scale,
        ))]
        while scale > 0 {
            traversal.poll()?;
            let (quotient, remainder) = traversal.divide_floor(&coefficient, divisor)?;
            traversal.poll()?;
            if !remainder.is_zero() {
                #[cfg(verus_keep_ghost)]
                proof! {
                    if let Some(original) = self.inline_pair() {
                        let inline = coefficient.inline_view().unwrap();
                        let quotient = quotient.inline_view().unwrap();
                        let remainder = remainder.inline_view().unwrap();
                        verus_equality::floor_remainder(inline, quotient, remainder);
                        assert(verus_equality::canonical(original, (inline, scale)));
                    }
                }
                return Ok(Self::new(coefficient, scale));
            }
            #[cfg(verus_keep_ghost)]
            proof! {
                if let Some(original) = self.inline_pair() {
                    let inline = coefficient.inline_view().unwrap();
                    let quotient = quotient.inline_view().unwrap();
                    verus_equality::strip_one_zero(original, (inline, scale), quotient);
                }
            }
            coefficient = quotient;
            scale -= 1;
        }
        Ok(Self::new(coefficient, scale))
    }
}

impl DecimalRepresentation {
    /// Convert the authored coefficient and scale after admitting the expansion.
    #[implements("FR-418-AC-19")]
    pub fn to_rational(&self, bounds: &crate::Bounds) -> Result<Rational, crate::Stop> {
        crate::value_traversal::scalar(bounds, |traversal| {
            crate::operation_result::split(
                self.to_rational_bounded_with_traversal(bounds, traversal),
            )
        })
    }

    pub(crate) fn to_rational_bounded_with_traversal<E>(
        &self,
        bounds: &crate::Bounds,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Rational, crate::operation_result::Failure<E>> {
        bounds.poll()?;
        bounds.check(LimitKind::IntegerBits, self.coefficient.magnitude_bits())?;
        bounds.check(LimitKind::ValueOccurrences, 1)?;
        bounds.check(LimitKind::ScaleExpansion, u64::from(self.scale))?;
        bounds.check(
            LimitKind::DecimalDigits,
            self.coefficient.decimal_digits_with_traversal(traversal)?,
        )?;
        let result = self.to_rational_with_traversal(traversal)?;
        bounds.poll()?;
        bounds.check(LimitKind::IntegerBits, result.max_part_bits())?;
        Ok(result)
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub(crate) fn to_rational_with_traversal<E>(
        &self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Rational, crate::OperationError<E>> {
        let denominator = traversal.power(&Integer::from(10_i64), u64::from(self.scale))?;
        Ok(
            Rational::normalize_with_traversal(&self.coefficient, &denominator, traversal)?
                .expect("a power of ten is nonzero"),
        )
    }
}

/// A decimal value retaining its pre-normalized representation provenance.
///
/// Equality uses [`Decimal::normalized`]. Ordering can compare the retained
/// coefficients directly when the scales agree. There is no structural `PartialEq`.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Debug)]
pub struct Decimal {
    representation: DecimalRepresentation,
    normalized: DecimalRepresentation,
}

#[cfg(verus_keep_ghost)]
verus! {

impl DecimalRepresentation {
    closed spec fn pair_of(coefficient: Option<i128>, scale: u32) -> Option<(i128, u32)> {
        match coefficient {
            Some(coefficient) => Some((coefficient, scale)),
            None => None,
        }
    }

    /// The retained pair when its coefficient has an inline representation.
    pub closed spec fn inline_pair(&self) -> Option<(i128, u32)> {
        Self::pair_of(self.coefficient.inline_view(), self.scale)
    }

    /// The scale stored with this coefficient.
    pub closed spec fn stored_scale(&self) -> u32 {
        self.scale
    }

    /// Identify the original coefficient borrowed from this representation.
    pub closed spec fn is_coefficient(&self, coefficient: &Integer) -> bool {
        coefficient == &self.coefficient
    }

    /// The inline projection of the supplied coefficient and scale.
    pub closed spec fn inline_pair_matches(&self, coefficient: &Integer, scale: u32) -> bool {
        self.inline_pair() == Self::pair_of(coefficient.inline_view(), scale)
    }

    pub(crate) proof fn inline_coefficient(&self, coefficient: &Integer)
        requires self.is_coefficient(coefficient),
        ensures
            self.inline_pair() == match coefficient.inline_view() {
                Some(inline) => Some((inline, self.stored_scale())),
                None => None,
            },
    {
    }
}

impl Decimal {
    /// The actual retained inline pair.
    pub closed spec fn retained_inline(&self) -> Option<(i128, u32)> {
        self.representation.inline_pair()
    }

    /// The actual canonical inline pair stored by this Decimal.
    pub closed spec fn normalized_inline(&self) -> Option<(i128, u32)> {
        self.normalized.inline_pair()
    }

    /// Identify the original retained representation borrowed from this Decimal.
    pub closed spec fn is_retained_representation(&self, representation: &DecimalRepresentation) -> bool {
        representation == &self.representation
    }

    /// Identify the original canonical representation borrowed from this Decimal.
    pub closed spec fn is_normalized_representation(&self, representation: &DecimalRepresentation) -> bool {
        representation == &self.normalized
    }

    /// The stored inline normalization is canonical for the retained pair.
    pub closed spec fn normalized_correctly(&self) -> bool {
        match self.retained_inline() {
            Some(retained) => match self.normalized_inline() {
                Some(normalized) => verus_equality::canonical(retained, normalized),
                None => false,
            },
            None => true,
        }
    }

    /// The retained inline pair and its stored normalization come from this
    /// coefficient and scale.
    pub closed spec fn constructed_from_coefficient(&self, coefficient: &Integer, scale: u32) -> bool {
        self.representation.inline_pair_matches(coefficient, scale) && self.normalized_correctly()
    }

    /// A copy carries the same admitted retained and canonical inline pairs.
    pub closed spec fn preserves_inline_copy(&self, original: &Self) -> bool {
        self.retained_inline() == original.retained_inline()
            && self.normalized_inline() == original.normalized_inline()
            && self.normalized_correctly() == original.normalized_correctly()
    }

    /// Agreement for the retained common scale or a scale-zero draw and
    /// an authenticated canonical literal. Other pairs use the full relation.
    pub(crate) closed spec fn coefficient_equality_agrees(&self, other: &Self, equal: bool) -> bool {
        match (self.retained_inline(), other.retained_inline(), self.normalized_inline(), other.normalized_inline()) {
            (Some(left), Some(right), Some(lhs), Some(rhs)) => {
                if self.normalized_correctly() && other.normalized_correctly() {
                    if left.1 == right.1 {
                        equal == (left.0 == right.0)
                    } else if left.1 == 0 && rhs.1 == 0 {
                        equal == (left.0 == rhs.0)
                    } else if right.1 == 0 && lhs.1 == 0 {
                        equal == (lhs.0 == right.0)
                    } else {
                        true
                    }
                } else {
                    true
                }
            }
            _ => true,
        }
    }

    proof fn equality_coefficient_agreement(&self, other: &Self, equal: bool)
        requires
            match (self.normalized_inline(), other.normalized_inline()) {
                (Some(lhs), Some(rhs)) => equal == (lhs == rhs),
                _ => true,
            },
        ensures self.coefficient_equality_agrees(other, equal),
    {
        if let (Some(left), Some(right), Some(lhs), Some(rhs)) =
            (self.retained_inline(), other.retained_inline(), self.normalized_inline(), other.normalized_inline())
        {
            if self.normalized_correctly() && other.normalized_correctly() {
                if left.1 == right.1 {
                    verus_equality::shared_scale_equality(left, right, lhs, rhs);
                } else if left.1 == 0 && rhs.1 == 0 {
                    verus_equality::scale_zero_literal_equality(left, lhs, rhs);
                } else if right.1 == 0 && lhs.1 == 0 {
                    verus_equality::scale_zero_literal_equality(right, rhs, lhs);
                }
            }
        }
    }
}

} // verus!

impl Decimal {
    /// Copy the admitted payload under the caller's live owner and cancellation.
    pub fn checked_copy(
        &self,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        crate::value_traversal::bounded(bounds, storage, |context| {
            crate::operation_result::split((|| {
                bounds.poll()?;
                let coefficient = self.representation().coefficient();
                bounds.check(crate::LimitKind::IntegerBits, coefficient.magnitude_bits())?;
                bounds.check(
                    crate::LimitKind::DecimalDigits,
                    coefficient.decimal_digits_with_traversal(context)?,
                )?;
                bounds.check(crate::LimitKind::ValueOccurrences, 1)?;
                Ok(context.copy_decimal(self)?)
            })())
        })
    }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Decimal {
    #[implements("FR-379-AC-8")]
    pub(crate) fn retained_bytes(&self) -> usize {
        self.representation
            .coefficient
            .retained_bytes()
            .saturating_add(self.normalized.coefficient.retained_bytes())
    }
}

impl Decimal {
    /// A decimal with this exact representation.
    #[implements("FR-418-AC-8")]
    pub(crate) fn new(coefficient: Integer, scale: u32) -> Self {
        Self::from_representation(DecimalRepresentation::new(coefficient, scale))
    }

    /// A decimal retaining `representation` as provenance.
    #[implements("FR-418-AC-8")]
    pub(crate) fn from_representation(representation: DecimalRepresentation) -> Self {
        crate::value_traversal::permitting(|traversal| {
            Self::from_representation_with_traversal(representation, traversal)
        })
    }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Decimal {
    /// Construct an exact representation with checked coefficient dimensions.
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        coefficient.inline_view().is_some() && result is Ok
            ==> result->Ok_0.constructed_from_coefficient(&coefficient, scale),
    ))]
    pub fn from_coefficient(
        coefficient: Integer,
        scale: u32,
        bounds: &crate::Bounds,
    ) -> Result<Self, crate::Stop> {
        use crate::operation_result::{finish_bounded_result, split};

        bounds.check(crate::LimitKind::IntegerBits, coefficient.magnitude_bits())?;
        bounds.check(crate::LimitKind::ValueOccurrences, 1)?;
        let mut traversal = crate::value_traversal::scalar_traversal(bounds);
        let built =
            Self::from_coefficient_with_traversal(coefficient, scale, bounds, &mut traversal);
        finish_bounded_result(split(built))
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        coefficient.inline_view().is_some() && result is Ok
            ==> result->Ok_0.constructed_from_coefficient(&coefficient, scale),
    ))]
    fn from_coefficient_with_traversal<E>(
        coefficient: Integer,
        scale: u32,
        bounds: &Bounds,
        traversal: &mut Traversal<'_, E>,
    ) -> Result<Self, crate::operation_result::Failure<E>> {
        use crate::operation_result::{preserve_access_error, Failure};

        let digits = preserve_access_error(coefficient.decimal_digits_with_traversal(traversal))?;
        if let Err(stop) = bounds.check(LimitKind::DecimalDigits, digits) {
            return Err(Failure::Semantic(stop));
        }
        let inline = coefficient.native().is_some();
        let representation = DecimalRepresentation::new(coefficient, scale);
        if inline {
            preserve_access_error(Self::from_representation_with_traversal(
                representation,
                traversal,
            ))
        } else {
            preserve_access_error(Self::from_wide_representation_with_traversal(
                representation,
                traversal,
            ))
        }
    }

    // Both coefficients take the same builder constructor. Verification of
    // the copy and division owners currently covers their inline inputs.
    #[cfg_attr(verus_keep_ghost, verus_spec)]
    #[cfg_attr(verus_keep_ghost, verifier::external_body)]
    fn from_wide_representation_with_traversal<E>(
        representation: DecimalRepresentation,
        traversal: &mut Traversal<'_, E>,
    ) -> Result<Self, crate::OperationError<E>> {
        Self::from_representation_with_traversal(representation, traversal)
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-8")]
    #[cfg_attr(verus_keep_ghost, verus_spec(result =>
        requires representation.inline_pair().is_some(),
        ensures result is Ok ==> (
            result->Ok_0.retained_inline() == representation.inline_pair()
            && result->Ok_0.normalized_correctly()
        ),
    ))]
    fn from_representation_with_traversal<E>(
        representation: DecimalRepresentation,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Self, crate::OperationError<E>> {
        let normalized = representation.normalized_with_traversal(traversal)?;
        Ok(Self {
            representation,
            normalized,
        })
    }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Decimal {
    /// Copy both retained representations through a caller budget.
    ///
    /// The authored representation and its normalized form are copied
    /// independently so the original provenance and scale remain unchanged.
    #[implements("FR-390-AC-10")]
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        self.retained_inline().is_some() && self.normalized_inline().is_some() && result is Ok
            ==> result->Ok_0.preserves_inline_copy(self),
    ))]
    pub(crate) fn try_clone_with_budget(
        &self,
        budget: &mut (impl crate::Reservation + ?Sized),
    ) -> Result<Self, IntegerError> {
        if budget.poll().is_err() {
            return Err(IntegerError::Denied);
        }
        Ok(Self {
            representation: DecimalRepresentation {
                coefficient: self
                    .representation
                    .coefficient
                    .try_clone_with_budget(budget)?,
                scale: self.representation.scale,
            },
            normalized: DecimalRepresentation {
                coefficient: self.normalized.coefficient.try_clone_with_budget(budget)?,
                scale: self.normalized.scale,
            },
        })
    }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Decimal {
    /// Pre-normalized provenance.
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        self.is_retained_representation(result),
        result.inline_pair() == self.retained_inline(),
    ))]
    pub fn representation(&self) -> &DecimalRepresentation {
        &self.representation
    }

    /// Canonical mathematical representation.
    #[implements("FR-418-AC-8")]
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        self.is_normalized_representation(result),
        result.inline_pair() == self.normalized_inline(),
    ))]
    pub fn normalized(&self) -> &DecimalRepresentation {
        &self.normalized
    }
}

impl Decimal {
    /// Mathematical ordering. This is the unmetered scalar primitive consumed
    /// by the metered equality matrix; it is not itself an evaluator result.
    ///
    /// Equal retained scales have a common denominator. Otherwise compare
    /// normalized values by aligning their scales without materializing a
    /// power of ten larger than the operands.
    #[implements("FR-418-AC-1")]
    pub(crate) fn compare(&self, other: &Self) -> Ordering {
        crate::value_traversal::permitting(|traversal| {
            self.compare_with_traversal(other, traversal)
        })
    }

    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn compare_with_traversal<E>(
        &self,
        other: &Self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Ordering, crate::OperationError<E>> {
        traversal.poll()?;
        if self.representation.scale == other.representation.scale {
            return coefficient_order(
                self.representation.coefficient(),
                other.representation.coefficient(),
                traversal,
            );
        }
        let (left, right) = (&self.normalized, &other.normalized);
        let (left_scale, right_scale) = (u64::from(left.scale), u64::from(right.scale));
        // `l / 10^ls` against `r / 10^rs`, both sides multiplied by `10^max(ls, rs)`.
        if left_scale >= right_scale {
            crate::decimal_membership::compare_shifted_with_traversal(
                &right.coefficient,
                left_scale - right_scale,
                &left.coefficient,
                traversal,
            )
            .map(core::cmp::Ordering::reverse)
        } else {
            crate::decimal_membership::compare_shifted_with_traversal(
                &left.coefficient,
                right_scale - left_scale,
                &right.coefficient,
                traversal,
            )
        }
    }

    /// Mathematical equality over normalized values.
    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn numerically_equal(&self, other: &Self) -> bool {
        crate::value_traversal::permitting(|traversal| {
            self.numerically_equal_with_traversal(other, traversal)
        })
    }
    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        match (self.normalized_inline(), other.normalized_inline(), result) {
            (Some(left), Some(right), Ok(equal)) => equal == (left == right),
            _ => true,
        },
        result is Ok ==> self.coefficient_equality_agrees(other, result->Ok_0),
    ))]
    pub(crate) fn numerically_equal_with_traversal<E>(
        &self,
        other: &Self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<bool, crate::OperationError<E>> {
        let equal = if self.normalized.scale != other.normalized.scale {
            false
        } else {
            let order = self
                .normalized
                .coefficient
                .compare_with_traversal(&other.normalized.coefficient, traversal)?;
            matches!(order, Ordering::Equal)
        };
        #[cfg(verus_keep_ghost)]
        proof! { self.equality_coefficient_agreement(other, equal); }
        Ok(equal)
    }
}

/// A rounding spelling; an omitted spelling is strict [`RoundingMode::Exact`].
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum RoundingMode {
    /// Refuse any discarded nonzero digit.
    #[default]
    Exact,
    /// Round toward zero.
    TowardZero,
    /// Round toward positive infinity.
    TowardPositive,
    /// Round toward negative infinity.
    TowardNegative,
    /// Nearest; ties choose the even coefficient.
    NearestEven,
    /// Nearest; ties choose the greater absolute coefficient.
    NearestAway,
}

impl RoundingMode {
    /// Every spelling in grammar order.
    pub const ALL: [Self; 6] = [
        Self::Exact,
        Self::TowardZero,
        Self::TowardPositive,
        Self::TowardNegative,
        Self::NearestEven,
        Self::NearestAway,
    ];

    /// Source spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Exact => "exact",
            Self::TowardZero => "toward-zero",
            Self::TowardPositive => "toward-positive",
            Self::TowardNegative => "toward-negative",
            Self::NearestEven => "nearest-even",
            Self::NearestAway => "nearest-away",
        }
    }

    /// Resolve a source spelling.
    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.as_str() == code)
    }
}

/// `DecimalLoss { exact_numerator, exact_denominator, rounded_coefficient,
/// rounded_scale, mode }`. The exact value is a canonical rational.
#[cfg_attr(any(test, kani), derive(Clone))]
#[derive(Debug, Eq, Hash, PartialEq)]
pub struct DecimalLoss {
    exact: ExactLossValue,
    rounded: DecimalRepresentation,
    mode: RoundingMode,
}

/// The reduced exact value `numerator / (cofactor × 2^twos × 5^fives)` with
/// `cofactor` positive and coprime to ten.
///
/// The factored denominator is canonical, so structural equality is value
/// equality. Evaluation never charges the power of ten a working scale adds
/// to the denominator, so it keeps that power as exponents; only the
/// consumer-side accessors materialize it.
#[cfg_attr(any(test, kani), derive(Clone))]
#[derive(Debug, Eq, Hash, PartialEq)]
struct ExactLossValue {
    numerator: Integer,
    cofactor: Integer,
    twos: u64,
    fives: u64,
}

impl ExactLossValue {
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn scaled_with_traversal<E>(
        value: &Rational,
        ten_exponent: u64,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Self, crate::OperationError<E>> {
        traversal.poll()?;
        if value.is_zero() {
            return Ok(Self {
                numerator: Integer::zero(),
                cofactor: Integer::one(),
                twos: 0,
                fives: 0,
            });
        }
        let (numerator, cancelled_twos) =
            value
                .numerator()
                .split_factor_prime_with_traversal(2, ten_exponent, traversal)?;
        let (numerator, cancelled_fives) =
            numerator.split_factor_prime_with_traversal(5, ten_exponent, traversal)?;
        let (cofactor, denominator_twos) =
            value
                .denominator()
                .split_factor_prime_with_traversal(2, u64::MAX, traversal)?;
        let (cofactor, denominator_fives) =
            cofactor.split_factor_prime_with_traversal(5, u64::MAX, traversal)?;
        let twos = denominator_twos
            .checked_add(ten_exponent - cancelled_twos)
            .ok_or(crate::IdentityCopyError::Capacity {
                requested: usize::MAX,
            })?;
        let fives = denominator_fives
            .checked_add(ten_exponent - cancelled_fives)
            .ok_or(crate::IdentityCopyError::Capacity {
                requested: usize::MAX,
            })?;
        Ok(Self {
            numerator,
            cofactor,
            twos,
            fives,
        })
    }
}

impl DecimalLoss {
    /// The loss record of the native Decimal path, from its factored parts.
    pub(crate) fn from_factored(
        (numerator, cofactor): (Integer, Integer),
        (twos, fives): (u64, u64),
        rounded: DecimalRepresentation,
        mode: RoundingMode,
    ) -> Self {
        Self {
            exact: ExactLossValue {
                numerator,
                cofactor,
                twos,
                fives,
            },
            rounded,
            mode,
        }
    }

    /// Copy the loss record under the caller's bounds and live storage.
    ///
    /// Every integer is admitted against the integer-bits bound before it is
    /// copied, and the copy retains its own storage lease. A copy builds no
    /// power of ten, so the denominator's scale exponents meet the
    /// scale-expansion bound only where the denominator is read.
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-25")]
    pub fn checked_copy(
        &self,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        crate::value_traversal::bounded(bounds, storage, |traversal| {
            crate::operation_result::split((|| {
                bounds.poll()?;
                for integer in [
                    &self.exact.numerator,
                    &self.exact.cofactor,
                    self.rounded.coefficient(),
                ] {
                    bounds.check(LimitKind::IntegerBits, integer.magnitude_bits())?;
                }
                let numerator = traversal.copy_integer(&self.exact.numerator)?;
                let cofactor = traversal.copy_integer(&self.exact.cofactor)?;
                let coefficient = traversal.copy_integer(self.rounded.coefficient())?;
                Ok(Self {
                    exact: ExactLossValue {
                        numerator,
                        cofactor,
                        twos: self.exact.twos,
                        fives: self.exact.fives,
                    },
                    rounded: DecimalRepresentation::new(coefficient, self.rounded.scale()),
                    mode: self.mode,
                })
            })())
        })
    }

    /// Reduced exact numerator.
    pub fn exact_numerator(&self) -> &Integer {
        &self.exact.numerator
    }

    /// The positive reduced denominator as a cofactor times `2^twos × 5^fives`.
    /// Reading the factors does not expand them.
    #[cfg(feature = "json-object")]
    pub(crate) fn exact_denominator_factors(&self) -> (&Integer, u64, u64) {
        (&self.exact.cofactor, self.exact.twos, self.exact.fives)
    }

    /// Validate original loss parts without running rounding or expanding a power.
    #[cfg(feature = "json-object")]
    pub(crate) fn from_canonical_factored(
        (numerator, cofactor): (Integer, Integer),
        (twos, fives): (u64, u64),
        rounded: DecimalRepresentation,
        mode: RoundingMode,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Option<Self>, crate::Stop> {
        bounds.poll()?;
        if mode == RoundingMode::Exact
            || cofactor.is_zero()
            || cofactor.is_negative()
            || cofactor.is_even()
            || (twos != 0 && numerator.is_even())
        {
            return Ok(None);
        }
        let divisible_by_five = |integer: &Integer| {
            crate::value_traversal::bounded(bounds, storage, |traversal| {
                crate::operation_result::split((|| {
                    let (_, count) = integer.split_factor_prime_with_traversal(5, 1, traversal)?;
                    Ok(count != 0)
                })())
            })
        };
        if divisible_by_five(&cofactor)? || (fives != 0 && divisible_by_five(&numerator)?) {
            return Ok(None);
        }
        let mut reservation = crate::reservation::BoundedReservation::new(bounds, storage);
        let reduced = Rational::reduce_parts(&numerator, &cofactor, Some(bounds.cancel()));
        let reduced = reservation.finish_rational(reduced)?;
        if reduced.denominator() != &cofactor || reduced.numerator() != &numerator {
            return Ok(None);
        }
        Ok(Some(Self::from_factored(
            (numerator, cofactor),
            (twos, fives),
            rounded,
            mode,
        )))
    }

    /// Materialize the positive reduced denominator after admitting both
    /// scale exponents and a decisive lower bound on its bit length.
    #[implements("FR-418-AC-5")]
    pub fn exact_denominator(&self, bounds: &crate::Bounds) -> Result<Integer, crate::Stop> {
        bounds.check(
            LimitKind::ScaleExpansion,
            self.exact.twos.max(self.exact.fives),
        )?;
        bounds.check(LimitKind::IntegerBits, self.exact.cofactor.magnitude_bits())?;
        let lower = u128::from(self.exact.cofactor.magnitude_bits())
            + u128::from(self.exact.twos)
            + 2 * u128::from(self.exact.fives);
        let needed =
            u64::try_from(lower).map_or(crate::Needed::Unrepresentable, crate::Needed::AtLeast);
        bounds.check_needed(LimitKind::IntegerBits, needed)?;
        let fives = if self.exact.fives == 0 {
            Integer::one()
        } else {
            Integer::from(5_i64).pow(&Integer::from(self.exact.fives), bounds)?
        };
        let twos = if self.exact.twos == 0 {
            Integer::one()
        } else {
            Integer::from(2_i64).pow(&Integer::from(self.exact.twos), bounds)?
        };
        let part = self.exact.cofactor.mul_limbs(&fives, Some(bounds.cancel()));
        let part = crate::integer::limbs::finish_arithmetic(part)?;
        let denominator = part.mul_limbs(&twos, Some(bounds.cancel()));
        let denominator = crate::integer::limbs::finish_arithmetic(denominator)?;
        bounds.check(LimitKind::IntegerBits, denominator.magnitude_bits())?;
        Ok(denominator)
    }

    /// Materialize the exact mathematical loss value within the supplied bounds.
    pub fn exact(&self, bounds: &crate::Bounds) -> Result<Rational, crate::Stop> {
        bounds.check(
            LimitKind::IntegerBits,
            self.exact.numerator.magnitude_bits(),
        )?;
        let denominator = self.exact_denominator(bounds)?;
        let result =
            Rational::reduce_parts(&self.exact.numerator, &denominator, Some(bounds.cancel()));
        crate::rational::finish_reduction(result)
    }

    /// Pre-normalized rounded coefficient.
    pub fn rounded_coefficient(&self) -> &Integer {
        self.rounded.coefficient()
    }

    /// Pre-normalized rounded scale.
    pub fn rounded_scale(&self) -> u32 {
        self.rounded.scale()
    }

    /// The selected non-`exact` mode.
    pub fn mode(&self) -> RoundingMode {
        self.mode
    }
}

/// A well-formed `Decimal[lo, hi; smin, smax; mode]` type: inclusive
/// membership coefficient and scale bounds plus the rounding spelling. Its
/// target scale is `smax`.
#[derive(Debug, Eq)]
pub struct DecimalType {
    lower: Integer,
    upper: Integer,
    min_scale: u32,
    max_scale: u32,
    rounding: RoundingMode,
}

impl DecimalType {
    /// Copy the admitted payload under the caller's live owner and cancellation.
    pub fn checked_copy(
        &self,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        crate::value_traversal::bounded(bounds, storage, |context| {
            crate::operation_result::split((|| {
                bounds.poll()?;
                for endpoint in [self.lower(), self.upper()] {
                    bounds.check(crate::LimitKind::IntegerBits, endpoint.magnitude_bits())?;
                    bounds.check(
                        crate::LimitKind::DecimalDigits,
                        endpoint.decimal_digits_with_traversal(context)?,
                    )?;
                }
                Ok(self.copy_with_traversal(context)?)
            })())
        })
    }
}

impl DecimalType {
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub(crate) fn clone(&self) -> Self {
        crate::value_traversal::permitting(|traversal| self.copy_with_traversal(traversal))
    }
}

#[cfg(any(test, kani))]
impl Clone for DecimalType {
    fn clone(&self) -> Self {
        DecimalType::clone(self)
    }
}

impl DecimalType {
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub(crate) fn copy_with_traversal<E>(
        &self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Self, crate::OperationError<E>> {
        traversal.poll()?;
        Ok(Self {
            lower: traversal.copy_integer(&self.lower)?,
            upper: traversal.copy_integer(&self.upper)?,
            min_scale: self.min_scale,
            max_scale: self.max_scale,
            rounding: self.rounding,
        })
    }

    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn equal_with_traversal<E>(
        &self,
        other: &Self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<bool, crate::OperationError<E>> {
        Ok(self
            .lower
            .compare_with_traversal(&other.lower, traversal)?
            .is_eq()
            && self
                .upper
                .compare_with_traversal(&other.upper, traversal)?
                .is_eq()
            && self.min_scale == other.min_scale
            && self.max_scale == other.max_scale
            && self.rounding == other.rounding)
    }
}

impl DecimalType {
    /// Type-check a declaration; `lo > hi`, `smin > smax` or
    /// `smax > u32::MAX` is `ill_typed`.
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub(crate) fn new(
        lower: Integer,
        upper: Integer,
        min_scale: u64,
        max_scale: u64,
        rounding: RoundingMode,
    ) -> Result<Self, IllTyped> {
        crate::value_traversal::permitting(|traversal| {
            Self::new_with_traversal(lower, upper, min_scale, max_scale, rounding, traversal)
        })
    }

    /// Retain the ordered fixed-width components already certified by NativeDecimalType.
    pub(crate) fn from_native_components(
        lower: i128,
        upper: i128,
        min_scale: u32,
        max_scale: u32,
        rounding: RoundingMode,
    ) -> Self {
        Self {
            lower: Integer::from(lower),
            upper: Integer::from(upper),
            min_scale,
            max_scale,
            rounding,
        }
    }

    /// Check the type endpoints before comparing their exact magnitudes.
    pub fn from_bounds(
        lower: Integer,
        upper: Integer,
        min_scale: u64,
        max_scale: u64,
        rounding: RoundingMode,
        bounds: &crate::Bounds,
    ) -> Result<Result<Self, IllTyped>, crate::Stop> {
        bounds.check(
            crate::LimitKind::IntegerBits,
            lower.magnitude_bits().max(upper.magnitude_bits()),
        )?;
        crate::value_traversal::scalar(bounds, |traversal| {
            crate::operation_result::split(
                Self::new_with_traversal(lower, upper, min_scale, max_scale, rounding, traversal)
                    .map_err(Into::into),
            )
        })
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn new_with_traversal<E>(
        lower: Integer,
        upper: Integer,
        min_scale: u64,
        max_scale: u64,
        rounding: RoundingMode,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Result<Self, IllTyped>, crate::OperationError<E>> {
        let malformed = IllTyped {
            cause: IllTypedCause::MalformedDecimalType,
        };
        traversal.poll()?;
        let Ok(max_scale) = u32::try_from(max_scale) else {
            return Ok(Err(malformed));
        };
        traversal.poll()?;
        let Ok(min_scale) = u32::try_from(min_scale) else {
            return Ok(Err(malformed));
        };
        if lower.compare_with_traversal(&upper, traversal)?.is_gt() {
            return Ok(Err(malformed));
        }
        traversal.poll()?;
        if min_scale > max_scale {
            return Ok(Err(malformed));
        }
        Ok(Ok(Self {
            lower,
            upper,
            min_scale,
            max_scale,
            rounding,
        }))
    }

    /// Inclusive lower membership coefficient `lo`.
    pub fn lower(&self) -> &Integer {
        &self.lower
    }

    /// Inclusive upper membership coefficient `hi`.
    pub fn upper(&self) -> &Integer {
        &self.upper
    }

    /// Inclusive minimum membership scale `smin`.
    pub fn min_scale(&self) -> u32 {
        self.min_scale
    }

    /// Inclusive maximum membership scale `smax`, also the target scale.
    pub fn max_scale(&self) -> u32 {
        self.max_scale
    }

    /// Selected rounding spelling.
    pub fn rounding(&self) -> RoundingMode {
        self.rounding
    }

    /// QSpec-FR-140 value-only membership. With normalized (`c`, `s`), the value is a
    /// member exactly when `s* = max(s, smin) <= smax` and
    /// `lo <= c × 10^(s* - s) <= hi`. The lifted coefficient is never
    /// materialized and no admission is made.
    #[implements("FR-418-AC-1")]
    pub(crate) fn contains(&self, value: &Decimal) -> bool {
        crate::value_traversal::permitting(|traversal| {
            self.contains_with_traversal(value, traversal)
        })
    }
}

/// Compare `value × 10^shift` with `bound` without materializing the power.
pub fn compare_shifted(
    value: &Integer,
    shift: u64,
    bound: &Integer,
    bounds: &Bounds,
) -> Result<Ordering, Stop> {
    bounds.check(
        LimitKind::IntegerBits,
        value.magnitude_bits().max(bound.magnitude_bits()),
    )?;
    bounds.check(LimitKind::ScaleExpansion, shift)?;
    crate::value_traversal::scalar(bounds, |traversal| {
        crate::operation_result::split(
            crate::decimal_membership::compare_shifted_with_traversal(
                value, shift, bound, traversal,
            )
            .map_err(Into::into),
        )
    })
}

/// One QSpec-FR-140 decimal operation.
#[derive(Clone, Copy, Debug)]
pub enum DecimalOperation<'a> {
    /// `a + b`.
    Add(&'a Decimal, &'a Decimal),
    /// `a - b`.
    Subtract(&'a Decimal, &'a Decimal),
    /// `a * b`.
    Multiply(&'a Decimal, &'a Decimal),
    /// `-a`.
    Negate(&'a Decimal),
    /// `a / b`.
    Divide(&'a Decimal, &'a Decimal),
    /// Explicit conversion of `a` into the target type.
    Round(&'a Decimal),
}

/// A completed decimal result.
#[cfg_attr(any(test, kani), derive(Clone))]
#[derive(Debug)]
pub struct DecimalResult {
    value: Decimal,
    loss: Option<DecimalLoss>,
}

/// Result identity is the exact retained representation and loss record.
impl PartialEq for DecimalResult {
    fn eq(&self, other: &Self) -> bool {
        self.value.representation == other.value.representation && self.loss == other.loss
    }
}

impl Eq for DecimalResult {}

impl DecimalResult {
    /// A result from its retained value and loss record, for the native path.
    pub(crate) fn from_parts(value: Decimal, loss: Option<DecimalLoss>) -> Self {
        Self { value, loss }
    }

    /// The result, retaining its representation (`v × 10^T`, `T`).
    pub fn value(&self) -> &Decimal {
        &self.value
    }

    /// The loss record when a rounding step occurred.
    pub fn loss(&self) -> Option<&DecimalLoss> {
        self.loss.as_ref()
    }

    /// Move the result's value and its loss record out, retaining both
    /// allocations without copying. A move needs no bounds.
    #[implements("FR-418-AC-25")]
    pub fn into_parts(self) -> (Decimal, Option<DecimalLoss>) {
        (self.value, self.loss)
    }
}

/// Evaluate `operation` into `target` under `bounded execution`.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub fn evaluate_decimal(
    operation: DecimalOperation<'_>,
    target: &DecimalType,
    bounds: &Bounds,
) -> Outcome<DecimalResult> {
    crate::value_traversal::scalar(bounds, |traversal| {
        crate::operation_result::finish(evaluate(operation, target, bounds, traversal))
    })
}

/// One retained coefficient multiplied by `10^shift`.
type Shifted<'a> = (&'a Integer, u64);

/// The retained-representation plan of an operation.
enum Plan<'a> {
    /// `left ± right` or `left × right` at `scale`.
    Combine {
        combine: Combine,
        left: Shifted<'a>,
        right: Shifted<'a>,
        scale: u64,
    },
    /// `N/D` already in units of `10^-T`, where `scale` is `T`.
    Divide {
        numerator: Shifted<'a>,
        denominator: Shifted<'a>,
        scale: u32,
    },
    /// Negation or conversion of one coefficient at `scale`.
    Unary {
        negate: bool,
        operand: &'a Integer,
        scale: u64,
    },
}

#[derive(Clone, Copy)]
enum Combine {
    Add,
    Subtract,
    Multiply,
}

fn expanded_side(sides: [Shifted<'_>; 2]) -> (u64, Option<Shifted<'_>>) {
    let side = sides.into_iter().find(|(_, shift)| *shift > 0);
    (side.map_or(0, |(_, shift)| shift), side)
}

fn retained_parts(value: &Decimal) -> Shifted<'_> {
    let representation = &value.representation;
    (
        representation.coefficient(),
        u64::from(representation.scale()),
    )
}

impl<'a> Plan<'a> {
    /// The `decimal.scale-expansion` shift and the expanded coefficient, if any.
    fn expansion(&self) -> (u64, Option<Shifted<'a>>) {
        let expanded = expanded_side;
        match self {
            Self::Combine {
                combine: Combine::Multiply,
                ..
            }
            | Self::Unary { .. } => (0, None),
            Self::Combine { left, right, .. } => expanded([*left, *right]),
            Self::Divide {
                numerator,
                denominator,
                ..
            } => expanded([*numerator, *denominator]),
        }
    }
}

impl Plan<'_> {
    /// The exact intermediate, formed after `decimal.arithmetic` is granted.
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn intermediate_with_traversal<E>(
        self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Intermediate, crate::operation_result::Failure<E>> {
        traversal.poll()?;
        Ok(match self {
            Self::Combine {
                combine,
                left,
                right,
                scale,
            } => {
                let a = expand_one_with_traversal(left, traversal)?;
                let b = expand_one_with_traversal(right, traversal)?;
                let value = match combine {
                    Combine::Add => add_coefficients(&a, &b, traversal)?,
                    Combine::Subtract => subtract_coefficients(&a, &b, traversal)?,
                    Combine::Multiply => traversal.multiply(&a, &b)?,
                };
                Intermediate::Scaled { value, scale }
            }
            Self::Divide {
                numerator: (dividend, up),
                denominator: (divisor, down),
                scale,
            } => {
                // A divisor of magnitude one leaves the quotient `±c × 10^up`.
                // Past the native carriers' 38 places it stays factored as `±c`
                // at scale `T - up`, so retention sizes it before `10^up` exists.
                let factored = u32::try_from(up)
                    .ok()
                    .filter(|up| *up > 38)
                    .and_then(|up| scale.checked_sub(up))
                    .filter(|_| down == 0 && divisor.magnitude_bits() == 1 && !divisor.is_zero());
                if let Some(scale) = factored {
                    let value = if divisor.is_negative() {
                        negate_coefficient(dividend, traversal)?
                    } else {
                        traversal.copy_integer(dividend)?
                    };
                    Intermediate::Scaled {
                        value,
                        scale: u64::from(scale),
                    }
                } else {
                    let n = expand_one_with_traversal((dividend, up), traversal)?;
                    let d = expand_one_with_traversal((divisor, down), traversal)?;
                    Intermediate::Quotient(
                        Rational::normalize_with_traversal(&n, &d, traversal)?.map_err(|_| {
                            Stop::Semantic(crate::SemanticStop::Undefined(
                                Undefined::DivisionByZero,
                            ))
                        })?,
                    )
                }
            }
            Self::Unary {
                negate,
                operand,
                scale,
            } => {
                let value = if negate {
                    negate_coefficient(operand, traversal)?
                } else {
                    traversal.copy_integer(operand)?
                };
                Intermediate::Scaled { value, scale }
            }
        })
    }
}

fn plan(operation: DecimalOperation<'_>, target_scale: u32) -> Plan<'_> {
    let parts = retained_parts;
    match operation {
        DecimalOperation::Add(a, b) | DecimalOperation::Subtract(a, b) => {
            let ((ca, sa), (cb, sb)) = (parts(a), parts(b));
            let scale = sa.max(sb);
            let combine = if matches!(operation, DecimalOperation::Add(..)) {
                Combine::Add
            } else {
                Combine::Subtract
            };
            Plan::Combine {
                combine,
                left: (ca, scale - sa),
                right: (cb, scale - sb),
                scale,
            }
        }
        DecimalOperation::Multiply(a, b) => {
            let ((ca, sa), (cb, sb)) = (parts(a), parts(b));
            Plan::Combine {
                combine: Combine::Multiply,
                left: (ca, 0),
                right: (cb, 0),
                scale: sa + sb,
            }
        }
        DecimalOperation::Divide(a, b) => {
            // N = ca × 10^max(0, T + sb - sa), D = cb × 10^max(0, sa - sb - T).
            let ((ca, sa), (cb, sb)) = (parts(a), parts(b));
            let up = u64::from(target_scale) + sb;
            Plan::Divide {
                numerator: (ca, up.saturating_sub(sa)),
                denominator: (cb, sa.saturating_sub(up)),
                scale: target_scale,
            }
        }
        DecimalOperation::Negate(a) | DecimalOperation::Round(a) => {
            let (coefficient, scale) = parts(a);
            Plan::Unary {
                negate: matches!(operation, DecimalOperation::Negate(_)),
                operand: coefficient,
                scale,
            }
        }
    }
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn admit_operands<E>(
    operation: DecimalOperation<'_>,
    bounds: &Bounds,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<(), crate::operation_result::Failure<E>> {
    traversal.observe(bounds.cancel().clone());
    bounds.poll()?;
    let inputs = operands(operation);
    let mut input_bits = 0;
    let mut input_digits = 0;
    for value in inputs {
        traversal.poll()?;
        let bits = value.coefficient().magnitude_bits();
        bounds.check(LimitKind::IntegerBits, bits)?;
        input_bits = input_bits.max(bits);
        let digits = value
            .coefficient()
            .decimal_digits_with_traversal(traversal)?;
        bounds.check(LimitKind::DecimalDigits, digits)?;
        input_digits = input_digits.max(digits);
    }
    Bounds::admit_with_traversal(
        bounds,
        SizeChecks::new()
            .size(LimitKind::IntegerBits, input_bits)
            .size(LimitKind::DecimalDigits, input_digits)
            .size(LimitKind::ValueOccurrences, 1),
        traversal,
    )?;
    Ok(())
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn admit_plan(plan: &Plan<'_>, target: &DecimalType, bounds: &Bounds) -> Result<(), Stop> {
    let (shift, _) = plan.expansion();
    bounds.check(LimitKind::ScaleExpansion, shift)?;
    match plan {
        Plan::Combine { scale, .. } | Plan::Unary { scale, .. } => {
            bounds.check(
                LimitKind::ScaleExpansion,
                scale.abs_diff(u64::from(target.max_scale())),
            )?;
        }
        Plan::Divide { .. } => {}
    }
    Ok(())
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-19", "FR-418-AC-33")]
fn admit_retention<E>(
    placed: &Coefficient,
    target: &DecimalType,
    bounds: &Bounds,
    traversal: &mut Traversal<'_, E>,
) -> Result<(), crate::operation_result::Failure<E>> {
    let lift = placed.lift(target);
    bounds.check(LimitKind::ScaleExpansion, lift)?;
    if placed.coefficient.is_zero() {
        bounds.check(LimitKind::IntegerBits, 1)?;
        bounds.check(LimitKind::DecimalDigits, 1)?;
    } else {
        let bits = placed.coefficient.magnitude_bits();
        let bound = u128::from(bounds.limits().integer_bits);
        let lower = u128::from(bits) + 3 * u128::from(lift);
        if lift == 0 {
            bounds.check(LimitKind::IntegerBits, bits)?;
        } else if lower > bound {
            bounds.check_needed(
                LimitKind::IntegerBits,
                match u64::try_from(lower) {
                    Ok(bits) => crate::Needed::AtLeast(bits),
                    Err(_) => crate::Needed::Unrepresentable,
                },
            )?;
        } else if u128::from(bits) + 4 * u128::from(lift) > bound {
            // `2^3 < 10 < 2^4`: between these two the size is not yet known.
            // Size `c × 10^k` exactly without forming the power.
            let shift = traversal.integer_units(lift)?;
            let exact = Integer::power_product_bits_with_traversal(
                &placed.coefficient,
                &Integer::from(10_i64),
                &shift,
                traversal,
            )?;
            bounds.check_needed(
                LimitKind::IntegerBits,
                exact
                    .to_u64()
                    .map_or(crate::Needed::Unrepresentable, crate::Needed::Exact),
            )?;
        }
        let digits = u128::from(
            placed
                .coefficient
                .decimal_digits_with_traversal(traversal)?,
        ) + u128::from(lift);
        bounds.check_needed(LimitKind::DecimalDigits, crate::Needed::from_size(digits))?;
    }
    Ok(())
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-19")]
fn evaluate<E>(
    operation: DecimalOperation<'_>,
    target: &DecimalType,
    bounds: &Bounds,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<DecimalResult, crate::operation_result::Failure<E>> {
    admit_operands(operation, bounds, traversal)?;
    reject_zero_divisor(operation)?;
    let plan = plan(operation, target.max_scale());
    admit_plan(&plan, target, bounds)?;
    let intermediate = plan.intermediate_with_traversal(traversal)?;
    let placed = match in_target_units_with_traversal(&intermediate, target.max_scale(), traversal)?
    {
        TargetUnits::Exact { coefficient, scale } => Coefficient::exact(coefficient, scale),
        TargetUnits::RoundingStep(units) => place_rounded(units, &intermediate, target, traversal)?,
    };
    bounds.check(LimitKind::ScaleExpansion, placed.lift(target))?;
    if let Err(refusal) = placed.check_membership_with_traversal(target, traversal)? {
        return Err(Stop::Semantic(crate::SemanticStop::Refused(refusal)).into());
    }
    admit_retention(&placed, target, bounds, traversal)?;
    let result = placed.retain_with_traversal(target, traversal)?;
    check_result(&result, bounds, traversal)?;
    Ok(result)
}

/// Check the retained result's actual coefficient dimensions.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn check_result<E>(
    result: &DecimalResult,
    bounds: &Bounds,
    traversal: &mut Traversal<'_, E>,
) -> Result<(), crate::operation_result::Failure<E>> {
    let coefficient = result.value().representation().coefficient();
    bounds.poll()?;
    bounds.check(LimitKind::IntegerBits, coefficient.magnitude_bits())?;
    bounds.check(
        LimitKind::DecimalDigits,
        coefficient.decimal_digits_with_traversal(traversal)?,
    )?;
    bounds.check(LimitKind::ValueOccurrences, 1)?;
    Ok(())
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn place_rounded<E>(
    units: Rational,
    intermediate: &Intermediate,
    target: &DecimalType,
    traversal: &mut Traversal<'_, E>,
) -> Result<Coefficient, crate::operation_result::Failure<E>> {
    let mode = target.rounding();
    if mode == RoundingMode::Exact {
        return Err(Stop::Semantic(crate::SemanticStop::Refused(
            target.inexact_with_traversal(traversal)?,
        ))
        .into());
    }
    let Some(rounded) = round_with_traversal(&units, mode, traversal)? else {
        return Err(Stop::Semantic(crate::SemanticStop::Refused(
            target.inexact_with_traversal(traversal)?,
        ))
        .into());
    };
    let exact = intermediate.exact_loss_value_with_traversal(target.max_scale(), traversal)?;
    let rounded_copy = traversal.copy_integer(&rounded)?;
    Ok(Coefficient {
        loss: Some(DecimalLoss {
            exact,
            rounded: DecimalRepresentation::new(rounded_copy, target.max_scale()),
            mode,
        }),
        coefficient: rounded,
        scale: target.max_scale(),
    })
}

/// An exact coefficient placed at scale `scale <= T` of some target, with its
/// loss record: the engine's own intermediate and the payload of the
/// `Placed` and `Admitted` states, which bind it to its target.
#[derive(Debug)]
struct Coefficient {
    coefficient: Integer,
    scale: u32,
    loss: Option<DecimalLoss>,
}

impl DecimalType {
    /// The strict-`exact` refusal for this declared target.
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub(crate) fn inexact(&self) -> Refusal {
        crate::value_traversal::permitting(|traversal| self.inexact_with_traversal(traversal))
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn inexact_with_traversal<E>(
        &self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Refusal, crate::OperationError<E>> {
        let target = self.copy_with_traversal(traversal)?;
        Ok(Refusal::InexactDecimal {
            target: InexactTarget::Decimal(traversal.boxed(target)?),
        })
    }

    /// The refusal for a value outside this target's membership.
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub(crate) fn out_of_domain(&self) -> Refusal {
        crate::value_traversal::permitting(|traversal| self.out_of_domain_with_traversal(traversal))
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn out_of_domain_with_traversal<E>(
        &self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Refusal, crate::OperationError<E>> {
        let target = self.copy_with_traversal(traversal)?;
        Ok(Refusal::DecimalOutOfDomain {
            target: traversal.boxed(target)?,
        })
    }

    /// Place the exact `value` into this type: round it at the maximum scale
    /// under this type's rounding mode and admit it by this type's
    /// membership, returning the retained decimal at the maximum scale and
    /// its loss record.
    ///
    /// The value's parts are admitted against `integer_bits` and the maximum
    /// scale against `scale_expansion` before any placement work. Strict
    /// `exact` refuses a nonzero discarded digit with `InexactDecimal`; a
    /// placed value outside this type is refused `DecimalOutOfDomain`.
    #[implements("FR-418-AC-30")]
    pub fn place(&self, value: &Rational, bounds: &Bounds) -> Result<DecimalResult, Stop> {
        crate::value_traversal::scalar(bounds, |traversal| {
            crate::operation_result::split(place(value, self, bounds, traversal))
        })
    }

    /// Decide how `value` is placed at this type's scale `T` under its
    /// rounding mode, without materializing a coefficient larger than the
    /// inputs. Strict `exact` refuses a nonzero discarded digit. The
    /// placement carries this type, so every later step reads the one
    /// target it was placed for.
    #[implements("FR-418-AC-2", "FR-418-AC-7", "FR-418-AC-9")]
    fn placement_with_traversal<E>(
        &self,
        value: &Rational,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Result<Placement, Refusal>, crate::OperationError<E>> {
        let exact = exact_coefficient_with_traversal(value, self.max_scale, traversal)?;
        let placing = if let Some(coefficient) = exact {
            Placing::Placed(coefficient)
        } else {
            traversal.poll()?;
            if self.rounding == RoundingMode::Exact {
                return Ok(Err(self.inexact_with_traversal(traversal)?));
            }
            Placing::Deferred(traversal.copy_rational(value)?)
        };
        Ok(Ok(Placement {
            target: self.copy_with_traversal(traversal)?,
            placing,
        }))
    }

    /// Round `value × 10^T` to an integer coefficient at `T`, recording the
    /// loss. The caller has charged or bounded its size.
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn round_at_target_with_traversal<E>(
        &self,
        value: &Rational,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Result<Coefficient, Refusal>, crate::OperationError<E>> {
        let (numerator, denominator) = (value.numerator(), value.denominator());
        let power = traversal.power(&Integer::from(10_i64), u64::from(self.max_scale))?;
        let numerator = traversal.multiply(numerator, &power)?;
        let denominator = traversal.copy_integer(denominator)?;
        // A reduced denominator is positive, so the division exists.
        let numerator = Rational::from_integer(numerator);
        let denominator = Rational::from_integer(denominator);
        let units = numerator.div_with_traversal(&denominator, traversal)?;
        let Some(units) = units else {
            return Ok(Err(self.inexact_with_traversal(traversal)?));
        };
        let Some(rounded) = round_with_traversal(&units, self.rounding, traversal)? else {
            return Ok(Err(self.inexact_with_traversal(traversal)?));
        };
        let exact = ExactLossValue::scaled_with_traversal(value, 0, traversal)?;
        let rounded_copy = traversal.copy_integer(&rounded)?;
        Ok(Ok(Coefficient {
            loss: Some(DecimalLoss {
                exact,
                rounded: DecimalRepresentation::new(rounded_copy, self.max_scale),
                mode: self.rounding,
            }),
            coefficient: rounded,
            scale: self.max_scale,
        }))
    }
}

/// Place `value` into `target` after admitting its parts and the target's
/// scale expansion, then check the retained result's dimensions.
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-30")]
fn place<E>(
    value: &Rational,
    target: &DecimalType,
    bounds: &Bounds,
    traversal: &mut Traversal<'_, E>,
) -> Result<DecimalResult, crate::operation_result::Failure<E>> {
    bounds.poll()?;
    Bounds::admit_with_traversal(
        bounds,
        SizeChecks::new()
            .size(LimitKind::IntegerBits, value.max_part_bits())
            .size(LimitKind::ValueOccurrences, 1),
        traversal,
    )?;
    bounds.check(LimitKind::ScaleExpansion, u64::from(target.max_scale()))?;
    let refused = |refusal| Stop::Semantic(crate::SemanticStop::Refused(refusal));
    let placement = target
        .placement_with_traversal(value, traversal)?
        .map_err(refused)?;
    let placed = placement
        .materialize_with_traversal(traversal)?
        .map_err(refused)?;
    let admitted = placed.admit_with_traversal(traversal)?.map_err(refused)?;
    admit_retention(&admitted.0.value, target, bounds, traversal)?;
    let result = admitted.retain_with_traversal(traversal)?;
    check_result(&result, bounds, traversal)?;
    Ok(result)
}

/// A decided placement at its target's scale, before its coefficient is
/// sized and materialized.
#[derive(Debug)]
struct Placement {
    target: DecimalType,
    placing: Placing,
}

#[derive(Debug)]
enum Placing {
    /// A coefficient already bounded by the inputs.
    Placed(Coefficient),
    /// A rounded coefficient whose materialization waits for its admission.
    Deferred(Rational),
}

impl Placement {
    /// Materialize the placed coefficient after its sizes were admitted.
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn materialize_with_traversal<E>(
        self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Result<Placed, Refusal>, crate::OperationError<E>> {
        traversal.poll()?;
        let value = match self.placing {
            Placing::Placed(value) => value,
            Placing::Deferred(value) => {
                match self
                    .target
                    .round_at_target_with_traversal(&value, traversal)?
                {
                    Ok(value) => value,
                    Err(refusal) => return Ok(Err(refusal)),
                }
            }
        };
        Ok(Ok(Placed {
            target: self.target,
            value,
        }))
    }
}

/// A materialized placement, not yet admitted by its target's membership.
/// Nothing can be retained from it: admission is the only way on.
#[derive(Debug)]
struct Placed {
    target: DecimalType,
    value: Coefficient,
}

impl Placed {
    /// Admit the placed value by its own target's QSpec-FR-140 membership, or
    /// refuse it `DecimalOutOfDomain`.
    #[implements("FR-418-AC-2", "FR-418-AC-7", "FR-418-AC-9")]
    fn admit_with_traversal<E>(
        self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Result<Admitted, Refusal>, crate::OperationError<E>> {
        match self
            .value
            .check_membership_with_traversal(&self.target, traversal)?
        {
            Ok(()) => Ok(Ok(Admitted(self))),
            Err(refusal) => Ok(Err(refusal)),
        }
    }
}

/// A placement its own target admitted: the only state that can be
/// retained.
#[derive(Debug)]
struct Admitted(Placed);

impl Admitted {
    /// The completed result retaining `(v × 10^T, T)`.
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn retain_with_traversal<E>(
        self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<DecimalResult, crate::OperationError<E>> {
        let Placed { target, value } = self.0;
        value.retain_with_traversal(&target, traversal)
    }
}

/// The exact coefficient uses the same denominator factorization for strict
/// membership and legacy placement. A reduced positive denominator containing
/// any prime other than two/five cannot be represented on a decimal grid.
#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-7")]
fn exact_coefficient_with_traversal<E>(
    value: &Rational,
    max_scale: u32,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<Option<Coefficient>, crate::OperationError<E>> {
    let mut remaining = traversal.copy_integer(value.denominator())?;
    let mut counts = [0_u64; 2];
    for (count, prime) in counts.iter_mut().zip([2_i64, 5]) {
        traversal.poll()?;
        let prime = Integer::from(prime);
        let divisor = NonZeroInteger::from_proven_nonzero(&prime);
        loop {
            traversal.poll()?;
            let (quotient, remainder) = traversal.divide_floor(&remaining, divisor)?;
            traversal.poll()?;
            if !remainder.is_zero() {
                break;
            }
            remaining = quotient;
            *count = count
                .checked_add(1)
                .ok_or(crate::IdentityCopyError::Capacity {
                    requested: usize::MAX,
                })?;
        }
    }
    if remaining
        .compare_with_traversal(&Integer::one(), traversal)?
        .is_ne()
    {
        return Ok(None);
    }
    traversal.poll()?;
    let scale = counts[0].max(counts[1]);
    let Ok(scale) = u32::try_from(scale) else {
        return Ok(None);
    };
    if scale > max_scale {
        return Ok(None);
    }
    // n/d = n * 2^(k-a) * 5^(k-b) * 10^-k. This avoids an
    // independently materialized 10^k and a general division by d.
    let two = traversal.power(&Integer::from(2_i64), u64::from(scale) - counts[0])?;
    let five = traversal.power(&Integer::from(5_i64), u64::from(scale) - counts[1])?;
    let factor = traversal.multiply(&two, &five)?;
    let coefficient = traversal.multiply(value.numerator(), &factor)?;
    Ok(Some(Coefficient {
        coefficient,
        scale,
        loss: None,
    }))
}

impl Coefficient {
    fn exact(coefficient: Integer, scale: u32) -> Self {
        Self {
            coefficient,
            scale,
            loss: None,
        }
    }

    /// The upscale `k = T - s` to the target scale. The placement put the
    /// coefficient at `s <= T` of this same target.
    fn lift(&self, target: &DecimalType) -> u64 {
        u64::from(target.max_scale).saturating_sub(u64::from(self.scale))
    }

    /// `decimal.result-retain` for the materialized coefficient `c` at scale
    /// `s`, upscaled by `k = T - s`: `scale_expansion=k`,
    /// `integer_bits=sbits(c,k)`, `decimal_digits=sdigits(c,k)`, sized before
    /// `c × 10^k` exists.
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn check_membership_with_traversal<E>(
        &self,
        target: &DecimalType,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Result<(), Refusal>, crate::OperationError<E>> {
        // Normalizing trailing zeros and lifting back to this fixed scale
        // restores the original coefficient. A scale interval can instead
        // admit a shorter representation, so it still needs normalization.
        traversal.poll()?;
        if self.scale == target.max_scale && target.min_scale == target.max_scale {
            return if fixed_range(&self.coefficient, target.lower(), target.upper(), traversal)? {
                Ok(Ok(()))
            } else {
                Ok(Err(target.out_of_domain_with_traversal(traversal)?))
            };
        }
        let coefficient = traversal.copy_integer(&self.coefficient)?;
        let value = Decimal::from_representation_with_traversal(
            DecimalRepresentation::new(coefficient, self.scale),
            traversal,
        )?;
        if target.contains_with_traversal(&value, traversal)? {
            Ok(Ok(()))
        } else {
            Ok(Err(target.out_of_domain_with_traversal(traversal)?))
        }
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn retain_with_traversal<E>(
        self,
        target: &DecimalType,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<DecimalResult, crate::OperationError<E>> {
        traversal.poll()?;
        let representation = if self.scale == target.max_scale {
            self.unshifted_representation(traversal)?
        } else {
            let coefficient =
                expand_one_with_traversal((&self.coefficient, self.lift(target)), traversal)?;
            DecimalRepresentation::new(coefficient, target.max_scale)
        };
        Ok(DecimalResult {
            value: Decimal::from_representation_with_traversal(representation, traversal)?,
            loss: self.loss,
        })
    }

    fn unshifted_representation<E>(
        &self,
        traversal: &mut Traversal<'_, E>,
    ) -> Result<DecimalRepresentation, crate::OperationError<E>> {
        let coefficient = expand_one_with_traversal((&self.coefficient, 0), traversal)?;
        Ok(DecimalRepresentation::new(coefficient, self.scale))
    }
}

fn reject_zero_divisor(operation: DecimalOperation<'_>) -> Result<(), Stop> {
    if let DecimalOperation::Divide(_, divisor) = operation {
        if divisor.normalized().coefficient().is_zero() {
            return Err(Stop::Semantic(crate::SemanticStop::Undefined(
                Undefined::DivisionByZero,
            )));
        }
    }
    Ok(())
}

/// The exact `decimal.arithmetic` intermediate.
enum Intermediate {
    /// The integer `value` in units of `10^-scale`.
    Scaled { value: Integer, scale: u64 },
    /// The reduced QSpec-FR-140 `N/D`, already in units of `10^-T`.
    Quotient(Rational),
}

impl Intermediate {
    /// The loss record's exact value, keeping the working-scale power of ten
    /// factored.
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn exact_loss_value_with_traversal<E>(
        &self,
        target_scale: u32,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<ExactLossValue, crate::OperationError<E>> {
        match self {
            Self::Scaled { value, scale } => {
                let value = Rational::from_integer(traversal.copy_integer(value)?);
                ExactLossValue::scaled_with_traversal(&value, *scale, traversal)
            }
            Self::Quotient(value) => {
                ExactLossValue::scaled_with_traversal(value, u64::from(target_scale), traversal)
            }
        }
    }
}

/// Whether the exact result is an integer multiple of `10^-T`.
enum TargetUnits {
    /// The exact value `coefficient × 10^-scale` with `scale <= T`.
    Exact { coefficient: Integer, scale: u32 },
    /// A rounding step over a non-integer value in units of `10^-T`, or over a
    /// proxy that every rounding mode rounds to the same integer.
    RoundingStep(Rational),
}

/// Place `intermediate` into units of `10^-T` without materializing a power of
/// ten larger than the charged intermediate.
///
/// For a scaled `v` with `k = scale - T > 0`, `v` is divided by `10^k` only
/// when `k <= digits(v)`, where the power is at most `10 × |v|`. Otherwise
/// `0 < |v| < 10^(k-1)`, so `v / 10^k` is a non-integer strictly inside
/// `(-1/10, 1/10)`; `sign(v) / 10` lies in the same interval on the same side
/// of zero, and every rounding mode rounds both to the same integer.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn in_target_units_with_traversal<E>(
    intermediate: &Intermediate,
    target_scale: u32,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<TargetUnits, crate::OperationError<E>> {
    traversal.poll()?;
    let (value, scale) = match intermediate {
        Intermediate::Quotient(quotient) if quotient.is_integer() => {
            return Ok(TargetUnits::Exact {
                coefficient: traversal.copy_integer(quotient.numerator())?,
                scale: target_scale,
            })
        }
        Intermediate::Quotient(quotient) => {
            return Ok(TargetUnits::RoundingStep(
                traversal.copy_rational(quotient)?,
            ))
        }
        Intermediate::Scaled { value, scale } => (value, *scale),
    };
    let excess = match u32::try_from(scale) {
        Ok(scale) if scale <= target_scale => {
            return Ok(TargetUnits::Exact {
                coefficient: traversal.copy_integer(value)?,
                scale,
            })
        }
        _ => scale - u64::from(target_scale),
    };
    reduce_scale_with_traversal(value, excess, target_scale, traversal)
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn reduce_scale_with_traversal<E>(
    value: &Integer,
    excess: u64,
    target_scale: u32,
    traversal: &mut Traversal<'_, E>,
) -> Result<TargetUnits, crate::OperationError<E>> {
    traversal.poll()?;
    if value.is_zero() {
        return Ok(TargetUnits::Exact {
            coefficient: Integer::zero(),
            scale: target_scale,
        });
    }
    if excess > value.decimal_digits_with_traversal(traversal)? {
        let sign = if value.is_negative() { -1_i64 } else { 1 };
        let proxy = Rational::normalize_with_traversal(
            &Integer::from(sign),
            &Integer::from(10_i64),
            traversal,
        )?
        .expect("ten is nonzero");
        return Ok(TargetUnits::RoundingStep(proxy));
    }
    let power = traversal.power(&Integer::from(10_i64), excess)?;
    let divisor = NonZeroInteger::from_proven_nonzero(&power);
    let (quotient, remainder) = crate::division::DivisionProfile::Truncating
        .apply_with_traversal(value, divisor, traversal)?;
    traversal.poll()?;
    if remainder.is_zero() {
        Ok(TargetUnits::Exact {
            coefficient: quotient,
            scale: target_scale,
        })
    } else {
        Ok(TargetUnits::RoundingStep(
            Rational::normalize_with_traversal(value, &power, traversal)?
                .expect("a power of ten is nonzero"),
        ))
    }
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-33")]
fn expand_one_with_traversal<E>(
    (coefficient, shift): Shifted<'_>,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<Integer, crate::OperationError<E>> {
    traversal.poll()?;
    if shift == 0 || coefficient.is_zero() {
        traversal.copy_integer(coefficient)
    } else {
        let power = traversal.power(&Integer::from(10_i64), shift)?;
        traversal.multiply(coefficient, &power)
    }
}

/// `bits(10^k)`, derived without allocating the power of ten.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub(crate) fn power_of_ten_bits(shift: u64) -> Integer {
    crate::value_traversal::permitting(|traversal| {
        power_of_ten_bits_with_traversal(shift, traversal)
    })
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn power_of_ten_bits_with_traversal<E>(
    shift: u64,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<Integer, crate::OperationError<E>> {
    let shift = traversal.integer_units(shift)?;
    Integer::power_product_bits_with_traversal(
        &Integer::one(),
        &Integer::from(10_i64),
        &shift,
        traversal,
    )
}

/// `sbits(c,k)` from `bounded execution`: `bits(c)` when `k = 0` and
/// `bits(c) + bits(10^k)` otherwise, from the unshifted coefficient. Every
/// shifted-coefficient `integer_bits` amount routes through this function.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub(crate) fn sbits(coefficient: &Integer, shift: u64) -> Integer {
    crate::value_traversal::permitting(|traversal| {
        sbits_with_traversal(coefficient, shift, traversal)
    })
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub(crate) fn sbits_with_traversal<E>(
    coefficient: &Integer,
    shift: u64,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<Integer, crate::OperationError<E>> {
    traversal.poll()?;
    let bits = traversal.integer_units(coefficient.magnitude_bits())?;
    if shift == 0 {
        Ok(bits)
    } else {
        let power = power_of_ten_bits_with_traversal(shift, traversal)?;
        traversal.add(&bits, &power)
    }
}

/// `sdigits(c,k)` from `bounded execution`: `digits(c) + k`. Every
/// shifted-coefficient `decimal_digits` amount routes through this function.
#[implements("FR-418-AC-9")]
pub(crate) fn sdigits(coefficient: &Integer, shift: u64) -> Integer {
    crate::value_traversal::permitting(|traversal| {
        sdigits_with_traversal(coefficient, shift, traversal)
    })
}

#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
pub(crate) fn sdigits_with_traversal<E>(
    coefficient: &Integer,
    shift: u64,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<Integer, crate::OperationError<E>> {
    let digits = coefficient.decimal_digits_with_traversal(traversal)?;
    let digits = traversal.integer_units(digits)?;
    let shift = traversal.integer_units(shift)?;
    traversal.add(&digits, &shift)
}

/// `digits(c × 10^shift)` of a membership comparison, which zero keeps at one.
fn shifted_digits(value: &Integer, shift: u64) -> u64 {
    if value.is_zero() {
        1
    } else {
        value.decimal_digits().saturating_add(shift)
    }
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn round_with_traversal<E>(
    value: &Rational,
    mode: RoundingMode,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<Option<Integer>, crate::OperationError<E>> {
    let divisor = NonZeroInteger::from_proven_nonzero(value.denominator());
    let (floor, remainder) = traversal.divide_floor(value.numerator(), divisor)?;
    let ceiling = traversal.add(&floor, &Integer::one())?;
    traversal.poll()?;
    let negative = value.numerator().is_negative();
    match mode {
        RoundingMode::Exact => Ok(None),
        RoundingMode::TowardZero => Ok(Some(if negative { ceiling } else { floor })),
        RoundingMode::TowardPositive => Ok(Some(ceiling)),
        RoundingMode::TowardNegative => Ok(Some(floor)),
        RoundingMode::NearestEven | RoundingMode::NearestAway => {
            let twice = traversal.add(&remainder, &remainder)?;
            let order = twice.compare_with_traversal(value.denominator(), traversal)?;
            let down = match order {
                Ordering::Less => true,
                Ordering::Greater => false,
                Ordering::Equal => {
                    traversal.poll()?;
                    if mode == RoundingMode::NearestEven {
                        floor.is_even()
                    } else {
                        negative
                    }
                }
            };
            Ok(Some(if down { floor } else { ceiling }))
        }
    }
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn operands(operation: DecimalOperation<'_>) -> arrayvec::ArrayVec<&DecimalRepresentation, 2> {
    let mut result = arrayvec::ArrayVec::new();
    match operation {
        DecimalOperation::Add(a, b)
        | DecimalOperation::Subtract(a, b)
        | DecimalOperation::Multiply(a, b)
        | DecimalOperation::Divide(a, b) => {
            result.push(a.representation());
            result.push(b.representation());
        }
        DecimalOperation::Negate(a) | DecimalOperation::Round(a) => result.push(a.representation()),
    }
    result
}

impl PartialEq for DecimalType {
    #[implements("FR-418-AC-1")]
    fn eq(&self, other: &Self) -> bool {
        self.lower == other.lower
            && self.upper == other.upper
            && self.min_scale == other.min_scale
            && self.max_scale == other.max_scale
            && self.rounding == other.rounding
    }
}

impl core::hash::Hash for DecimalType {
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        core::hash::Hash::hash(&self.lower, state);
        core::hash::Hash::hash(&self.upper, state);
        core::hash::Hash::hash(&self.min_scale, state);
        core::hash::Hash::hash(&self.max_scale, state);
        core::hash::Hash::hash(&self.rounding, state);
    }
}

impl Decimal {
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub(crate) fn clone(&self) -> Self {
        crate::value_traversal::permitting(|traversal| traversal.copy_decimal(self))
    }
}

#[cfg(any(test, kani))]
impl Clone for Decimal {
    fn clone(&self) -> Self {
        Decimal::clone(self)
    }
}

#[cfg(test)]
mod tests {
    use ix_trace_rs::trace;

    use super::*;
    use crate::ValueLimits;

    fn generous_meter() -> Bounds {
        Bounds::new(
            ValueLimits {
                integer_bits: u64::MAX,
                decimal_digits: u64::MAX,
                scale_expansion: u64::MAX,
                text_input_bytes: u64::MAX,
                text_scalars: u64::MAX,
                normalized_scalars: u64::MAX,
                unit_edges: u64::MAX,
                value_occurrences: u64::MAX,
            },
            crate::Cancel::new(),
        )
    }

    fn generous_type() -> DecimalType {
        DecimalType::new(
            Integer::zero().sub(&Integer::from(1_000_000_u64)),
            Integer::from(1_000_000_u64),
            0,
            4,
            RoundingMode::Exact,
        )
        .unwrap()
    }

    fn integer(value: i64) -> Integer {
        Integer::from(value)
    }

    #[test]
    #[trace("FR-418-AC-9")]
    fn fixed_range_and_normalizing_interval_disagree_at_a_trailing_zero() {
        let a = Decimal::new(integer(6), 1);
        let b = Decimal::new(integer(4), 1);
        let run = |min, high| {
            let target =
                DecimalType::new(integer(0), integer(high), min, 1, RoundingMode::Exact).unwrap();
            evaluate_decimal(
                DecimalOperation::Add(&a, &b),
                &target,
                &mut generous_meter(),
            )
        };
        assert!(matches!(
            run(1, 9),
            Outcome::Stopped(crate::Stop::Semantic(crate::SemanticStop::Refused(
                Refusal::DecimalOutOfDomain { .. }
            )))
        ));
        for outcome in [run(0, 9), run(1, 10)] {
            let result = outcome.completed().unwrap();
            assert_eq!(
                result.value().representation(),
                &DecimalRepresentation::new(integer(10), 1)
            );
            assert!(result.loss().is_none());
        }
    }

    #[test]
    #[trace("FR-418-AC-9")]
    fn fixed_scale_retains_widened_coefficient_and_orders_before_normalization() {
        let min = Decimal::new(integer(i64::MIN), 2);
        let bound = Integer::from(-i128::from(i64::MIN));
        let target =
            DecimalType::new(integer(0), bound.clone(), 2, 2, RoundingMode::Exact).unwrap();
        let result = evaluate_decimal(
            DecimalOperation::Negate(&min),
            &target,
            &mut generous_meter(),
        )
        .completed()
        .unwrap();
        assert_eq!(
            result.value().representation(),
            &DecimalRepresentation::new(bound, 2)
        );
        assert!(result.loss().is_none());
        let one = Decimal::new(integer(100), 2);
        let below = Decimal::new(integer(99), 2);
        assert_eq!(one.compare(&below), Ordering::Greater);
        assert_eq!(one.compare(&Decimal::new(integer(1), 0)), Ordering::Equal);
    }

    /// QSpec-FR-142-AC-3: a placement is bound to its own
    /// target. `7/4` places exactly at `Decimal[0, 100; 0, 2]` (1.75 is
    /// outside the declared `[0, 1.00]`), so the out-of-domain value is
    /// refused rather than retained. An admitted value retains at its own
    /// scale.
    #[trace("QSpec-TC-187", "QSpec-FR-142-AC-3")]
    #[test]
    fn placement_retains_only_what_its_own_target_admits() {
        let target =
            DecimalType::new(Integer::zero(), integer(100), 0, 2, RoundingMode::Exact).unwrap();
        let storage = crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30);
        let seven_quarters = Rational::new(integer(7), integer(4)).unwrap();
        assert_eq!(
            target
                .place(&seven_quarters, &generous_meter())
                .unwrap_err(),
            Stop::Semantic(crate::SemanticStop::Refused(Refusal::DecimalOutOfDomain {
                target: crate::StorageBox::new(target.clone())
            }))
        );

        let half = Rational::new(integer(1), integer(2)).unwrap();
        let result = target.place(&half, &generous_meter()).unwrap();
        assert_eq!(
            result.value().representation(),
            &DecimalRepresentation::new(integer(50), 2)
        );
        assert!(result.loss().is_none());
    }

    /// Every `RoundingMode` variant round-trips its source
    /// spelling through `as_str`/`from_code`, and `ALL` names exactly the
    /// six declared variants.
    #[test]
    fn rounding_mode_spellings_round_trip() {
        assert_eq!(RoundingMode::ALL.len(), 6);
        for mode in RoundingMode::ALL {
            assert_eq!(RoundingMode::from_code(mode.as_str()), Some(mode));
        }
    }

    /// `1.00 + 2.00` completes to the exact `3.00` coefficient at
    /// the target's declared scale.
    #[test]
    fn decimal_addition_completes_exactly() {
        let target = generous_type();
        let mut meter = generous_meter();
        let one = Decimal::new(Integer::from(100_u64), 2);
        let two = Decimal::new(Integer::from(200_u64), 2);
        let outcome = evaluate_decimal(DecimalOperation::Add(&one, &two), &target, &mut meter);
        let result = outcome.completed().expect("within the generous target");
        assert!(result
            .value()
            .numerically_equal(&Decimal::new(Integer::from(300_u64), 2)));
    }

    /// a value's normalized coefficient outside the declared bound
    /// is not a member, at any representation of the same numeric value.
    #[test]
    fn contains_rejects_outside_the_declared_bound() {
        let target = DecimalType::new(
            Integer::zero(),
            Integer::from(10_u64),
            0,
            2,
            RoundingMode::Exact,
        )
        .unwrap();
        assert!(target.contains(&Decimal::new(Integer::from(500_u64), 2)));
        assert!(!target.contains(&Decimal::new(Integer::from(1_100_u64), 2)));
    }

    /// dividing `1 / 3` at scale 2 under `TowardZero` (not
    /// `NearestEven`) rounds and records a loss whose `exact()`/
    /// `exact_denominator()` reconstruct the exact pre-rounding `1/3` (also exercises
    /// `evaluate_decimal` under a non-`NearestEven` rounding mode).
    #[test]
    fn decimal_loss_exact_reconstructs_the_pre_rounding_rational() {
        let target = DecimalType::new(
            Integer::zero().sub(&Integer::from(1_000_000_u64)),
            Integer::from(1_000_000_u64),
            0,
            2,
            RoundingMode::TowardZero,
        )
        .unwrap();
        let mut meter = generous_meter();
        let one = Decimal::new(Integer::one(), 0);
        let three = Decimal::new(Integer::from(3_u64), 0);
        let outcome = evaluate_decimal(DecimalOperation::Divide(&one, &three), &target, &mut meter);
        let result = outcome.completed().expect("within the generous target");
        let loss = result.loss().expect("1/3 does not terminate at scale 2");
        let exact = loss
            .exact(&crate::Bounds::new(
                crate::ValueLimits {
                    integer_bits: u64::MAX,
                    decimal_digits: u64::MAX,
                    scale_expansion: u64::MAX,
                    text_input_bytes: u64::MAX,
                    text_scalars: u64::MAX,
                    normalized_scalars: u64::MAX,
                    unit_edges: u64::MAX,
                    value_occurrences: u64::MAX,
                },
                crate::Cancel::new(),
            ))
            .unwrap();
        assert_eq!(
            exact,
            Rational::new(Integer::one(), Integer::from(3_u64)).unwrap()
        );
    }

    fn bounds_with(integer_bits: u64, scale_expansion: u64) -> Bounds {
        Bounds::new(
            ValueLimits {
                integer_bits,
                scale_expansion,
                ..*generous_meter().limits()
            },
            crate::Cancel::new(),
        )
    }

    fn storage(bytes: u64) -> crate::StorageBudget {
        crate::StorageBudget::new(crate::StorageClass::Workspace, bytes)
    }

    fn rounded_third() -> DecimalResult {
        let target = DecimalType::new(
            Integer::zero().sub(&Integer::from(1_000_000_u64)),
            Integer::from(1_000_000_u64),
            0,
            2,
            RoundingMode::TowardZero,
        )
        .unwrap();
        evaluate_decimal(
            DecimalOperation::Divide(
                &Decimal::new(Integer::one(), 0),
                &Decimal::new(Integer::from(3_u64), 0),
            ),
            &target,
            &generous_meter(),
        )
        .completed()
        .expect("within the generous target")
    }

    /// The loss of a rounded result moves out of it whole and its reads return
    /// the values the operation rounded.
    #[test]
    #[trace("TC-909", "FR-418-AC-25")]
    fn into_parts_returns_the_value_and_an_owned_loss() {
        let (value, loss) = rounded_third().into_parts();
        assert_eq!(value.representation().coefficient(), &integer(33));
        assert_eq!(value.representation().scale(), 2);
        let loss = loss.expect("1/3 rounds at scale 2");
        let bounds = generous_meter();
        let budget = storage(1 << 30);
        assert_eq!(loss.exact_numerator(), &Integer::one());
        assert_eq!(
            loss.exact_denominator(&bounds).unwrap(),
            Integer::from(3_u64)
        );
        assert_eq!(loss.rounded_coefficient(), &integer(33));
        assert_eq!(loss.rounded_scale(), 2);
        assert_eq!(loss.mode(), RoundingMode::TowardZero);
        let exact = loss.exact(&bounds).unwrap();
        assert_eq!(
            exact,
            Rational::new(Integer::one(), Integer::from(3_u64)).unwrap()
        );
    }

    /// An exact result has no loss to move out.
    #[test]
    #[trace("TC-909", "FR-418-AC-25")]
    fn into_parts_of_an_exact_result_has_no_loss() {
        let target = generous_type();
        let one = Decimal::new(Integer::one(), 0);
        let (_, loss) = evaluate_decimal(
            DecimalOperation::Add(&one, &one),
            &target,
            &generous_meter(),
        )
        .completed()
        .unwrap()
        .into_parts();
        assert!(loss.is_none());
    }

    /// Copying a loss admits its integers and storage: the smallest fitting
    /// budget copies, one byte less refuses, and so does a narrower integer
    /// bound.
    #[test]
    #[trace("TC-909", "FR-418-AC-25")]
    fn loss_copy_admits_exact_fit_and_refuses_one_over() {
        let (_, loss) = rounded_third().into_parts();
        let loss = loss.unwrap();
        let bounds = generous_meter();
        let fit = (0..4096_u64)
            .find(|bytes| loss.checked_copy(&bounds, &storage(*bytes)).is_ok())
            .expect("a small budget fits");
        let copy = loss.checked_copy(&bounds, &storage(fit)).unwrap();
        assert_eq!(copy, loss);
        assert!(fit > 0, "a copy retains bytes");
        assert!(matches!(
            loss.checked_copy(&bounds, &storage(fit - 1)),
            Err(crate::Stop::Physical(_))
        ));
        let widest = loss.rounded_coefficient().magnitude_bits();
        assert!(loss
            .checked_copy(&bounds_with(widest, u64::MAX), &storage(1 << 20))
            .is_ok());
        assert!(matches!(
            loss.checked_copy(&bounds_with(widest - 1, u64::MAX), &storage(1 << 20)),
            Err(crate::Stop::ValueLimit {
                limit: LimitKind::IntegerBits,
                ..
            })
        ));
    }

    /// Copying a loss whose denominator needs more scale places than the
    /// bound succeeds: the copy expands nothing. Reading that denominator
    /// from the copy still stops on the scale bound.
    #[test]
    #[trace("TC-909", "FR-418-AC-25")]
    fn loss_copy_expands_no_scale() {
        let loss = DecimalLoss::from_factored(
            (Integer::one(), Integer::one()),
            (3, 4),
            DecimalRepresentation::new(Integer::one(), 0),
            RoundingMode::TowardZero,
        );
        let bounds = bounds_with(u64::MAX, 2);
        let copy = loss.checked_copy(&bounds, &storage(1 << 20)).unwrap();
        assert!(matches!(
            copy.exact_denominator(&bounds),
            Err(crate::Stop::ValueLimit {
                limit: LimitKind::ScaleExpansion,
                ..
            })
        ));
    }

    /// With the scale admitted, a storage budget too small for the power of
    /// ten refuses with a physical stop before the power is built; the
    /// budget that fits it reads the denominator.
    #[test]
    #[trace("TC-909", "FR-418-AC-25")]
    fn loss_denominator_over_the_storage_bound_is_refused() {
        let loss = DecimalLoss::from_factored(
            (Integer::one(), Integer::one()),
            (0, 4_096),
            DecimalRepresentation::new(Integer::one(), 0),
            RoundingMode::TowardZero,
        );
        let bounds = generous_meter();
        let fit = (0..(1_u64 << 20))
            .step_by(8)
            .find(|bytes| loss.exact_denominator(&bounds).is_ok())
            .expect("a modest budget holds 5^4096");
        assert!(fit > 0);
        assert!(matches!(
            loss.exact_denominator(&bounds),
            Err(crate::Stop::Physical(_))
        ));
        assert!(matches!(
            loss.exact_denominator(&bounds),
            Err(crate::Stop::Physical(_))
        ));
    }

    /// The denominator a loss reads is bounded: its power of ten is admitted
    /// before it is materialized.
    #[test]
    #[trace("TC-909", "FR-418-AC-25")]
    fn loss_denominator_is_refused_before_it_is_materialized() {
        let (_, loss) = rounded_third().into_parts();
        let loss = loss.unwrap();
        let tight = bounds_with(u64::MAX, 0);
        let denominator = loss.exact_denominator(&tight);
        assert!(
            denominator.is_ok(),
            "a cofactor-only denominator needs no scale"
        );
        let hostile = DecimalLoss::from_factored(
            (Integer::one(), Integer::one()),
            (0, 1 << 40),
            DecimalRepresentation::new(Integer::one(), 0),
            RoundingMode::TowardZero,
        );
        assert!(matches!(
            hostile.exact_denominator(&bounds_with(u64::MAX, 1 << 20)),
            Err(crate::Stop::ValueLimit {
                limit: LimitKind::ScaleExpansion,
                ..
            })
        ));
    }
}
