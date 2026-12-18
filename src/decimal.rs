// SPDX-License-Identifier: AGPL-3.0-or-later
//! QSpec-FR-140 exact decimals: coefficient/scale values, the six rounding spellings,
//! canonical-rational loss records and metered evaluation.
//!
//! Every intermediate is an exact integer or reduced rational; no binary
//! floating-point value exists anywhere on this path.
//!
//! [`DecimalType::placement`], [`Placement::materialize`], [`Placed::admit`]
//! and [`Admitted`] place an exact rational at a decimal target's scale for a
//! caller that meters the placement itself, such as a unit
//! conversion into a `Decimal` or integer target, which charges
//! `unit.target-domain` rather than any `decimal.*` point. Like
//! [`sbits`] and [`sdigits`], they are unmetered exact arithmetic, so the
//! caller charges or bounds the sizes before [`Placement::materialize`]. Each
//! state carries the target it was placed for, and only an [`Admitted`]
//! value, one that passed that target's membership, can be retained:
//!
//! ```compile_fail,E0599
//! # use filament_exact::{DecimalType, Integer, Rational, RoundingMode};
//! let target = DecimalType::new(Integer::zero(), Integer::from(100_i64), 0, 2, RoundingMode::Exact).unwrap();
//! let placed = target.placement(&Rational::from_integer(Integer::one())).unwrap().materialize().unwrap();
//! let _ = placed.retain(); // `retain` exists only after `admit`
//! ```
//!
//! and an admitted value is retained at its own target, never another's:
//!
//! ```compile_fail,E0061
//! # use filament_exact::{DecimalType, Integer, Rational, RoundingMode};
//! let wide = DecimalType::new(Integer::zero(), Integer::from(100_000_i64), 0, 5, RoundingMode::Exact).unwrap();
//! let narrow = DecimalType::new(Integer::zero(), Integer::from(100_i64), 0, 2, RoundingMode::Exact).unwrap();
//! let one = Rational::from_integer(Integer::one());
//! let admitted = wide.placement(&one).unwrap().materialize().unwrap().admit().unwrap();
//! let _ = admitted.retain(&narrow);
//! ```

#[cfg(test)]
use alloc::boxed::Box;
use core::cmp::Ordering;
use ix_trace_rs::implements;

use crate::accounting::{Charge, ChargePoint, LimitKind, Meter, length_amount};
use crate::accounting_v2::{
    AdmissionResult, Cursor, EventDescriptor, GrantRequest, PreflightOutcome, PreflightStop,
    SizeIncrement,
};
use crate::comparison::{IllTyped, IllTypedCause};
use crate::integer::{Integer, IntegerDecimalBudget, IntegerReserveError, NonZeroInteger};
use crate::outcome::{InexactTarget, Outcome, Refusal, Stop, Undefined};
use crate::rational::Rational;
use crate::value_funding::Funding;

#[cfg(kani)]
#[doc(hidden)]
pub mod kani_decimal;

// Arithmetic is on Exact integers after alignment. This also covers the
// zero-shift case where both authored scales already equal the target.
fn add_coefficients<E>(
    a: &Integer,
    b: &Integer,
    funding: &mut Funding<'_, E>,
) -> Result<Integer, crate::ValueFundingError<E>> {
    funding.add(a, b)
}

fn subtract_coefficients<E>(
    a: &Integer,
    b: &Integer,
    funding: &mut Funding<'_, E>,
) -> Result<Integer, crate::ValueFundingError<E>> {
    funding.subtract(a, b)
}

fn negate_coefficient<E>(
    a: &Integer,
    funding: &mut Funding<'_, E>,
) -> Result<Integer, crate::ValueFundingError<E>> {
    funding.subtract(&Integer::zero(), a)
}

fn coefficient_order<E>(
    a: &Integer,
    b: &Integer,
    funding: &mut Funding<'_, E>,
) -> Result<Ordering, crate::ValueFundingError<E>> {
    a.compare_funded(b, funding)
}

fn fixed_range<E>(
    c: &Integer,
    low: &Integer,
    high: &Integer,
    funding: &mut Funding<'_, E>,
) -> Result<bool, crate::ValueFundingError<E>> {
    Ok(coefficient_order(c, low, funding)?.is_ge() && coefficient_order(c, high, funding)?.is_le())
}

/// An authored or computed `(coefficient, scale)` pair denoting
/// `coefficient × 10^-scale`.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct DecimalRepresentation {
    coefficient: Integer,
    scale: u32,
}

impl DecimalRepresentation {
    /// The exact pair.
    pub fn new(coefficient: Integer, scale: u32) -> Self {
        Self { coefficient, scale }
    }

    /// Signed coefficient.
    pub fn coefficient(&self) -> &Integer {
        &self.coefficient
    }

    /// Nonnegative scale.
    pub fn scale(&self) -> u32 {
        self.scale
    }

    /// Remove trailing decimal zeros while `scale > 0`; zero becomes `(0, 0)`.
    #[implements("FR-418-AC-8")]
    pub fn normalized(&self) -> Self {
        crate::value_funding::permitting(|funding| self.normalized_funded(funding))
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-8")]
    fn normalized_funded<E>(
        &self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Self, crate::ValueFundingError<E>> {
        funding.work(1)?;
        if self.coefficient.is_zero() {
            return Ok(Self::new(Integer::zero(), 0));
        }
        let ten = Integer::from(10_i64);
        let divisor = NonZeroInteger::from_proven_nonzero(&ten);
        let mut coefficient = funding.copy_integer(&self.coefficient)?;
        let mut scale = self.scale;
        while scale > 0 {
            funding.work(1)?;
            let (quotient, remainder) = funding.divide_floor(&coefficient, divisor)?;
            funding.work(1)?;
            if !remainder.is_zero() {
                break;
            }
            coefficient = quotient;
            scale -= 1;
        }
        Ok(Self::new(coefficient, scale))
    }

    /// The exact mathematical value. `scale` is caller-supplied and
    /// unmetered: a caller charges or bounds it before calling, the same
    /// discipline [`crate::rational::Rational::divided_by_power_of_ten`]
    /// documents for its own caller-supplied exponent.
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    pub fn to_rational(&self) -> Rational {
        crate::value_funding::permitting(|funding| self.to_rational_funded(funding))
    }

    /// Convert the authored pair to its reduced exact value with caller funding.
    /// The caller retains its original scale/arithmetic/retention charges.
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    pub fn to_rational_with_funding<E>(
        &self,
        before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<Rational, crate::ValueFundingError<E>> {
        self.to_rational_funded(&mut crate::value_funding::Funding::new(before))
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    pub(crate) fn to_rational_funded<E>(
        &self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Rational, crate::ValueFundingError<E>> {
        let denominator = funding.power(&Integer::from(10_i64), u64::from(self.scale))?;
        Ok(
            Rational::normalize_funded(&self.coefficient, &denominator, funding)?
                .expect("a power of ten is nonzero"),
        )
    }
}

/// A decimal value retaining its pre-normalized representation provenance.
///
/// Equality uses [`Decimal::normalized`]. Ordering can compare the retained
/// coefficients directly when the scales agree. There is no structural `PartialEq`.
#[derive(Debug)]
pub struct Decimal {
    representation: DecimalRepresentation,
    normalized: DecimalRepresentation,
}

impl Decimal {
    #[implements("FR-379-AC-8")]
    pub(crate) fn retained_bytes(&self) -> usize {
        self.representation
            .coefficient
            .retained_bytes()
            .saturating_add(self.normalized.coefficient.retained_bytes())
    }

    /// A decimal with this exact representation.
    #[implements("FR-418-AC-8")]
    pub fn new(coefficient: Integer, scale: u32) -> Self {
        Self::from_representation(DecimalRepresentation::new(coefficient, scale))
    }

    /// A decimal retaining `representation` as provenance.
    #[implements("FR-418-AC-8")]
    pub fn from_representation(representation: DecimalRepresentation) -> Self {
        crate::value_funding::permitting(|funding| {
            Self::from_representation_funded(representation, funding)
        })
    }

    /// Construct a decimal through the caller's original work/storage policy,
    /// retaining the authored pair and computing the shared normalized pair.
    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-8")]
    pub fn new_with_funding<E>(
        coefficient: Integer,
        scale: u32,
        before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<Self, crate::ValueFundingError<E>> {
        Self::from_representation_funded(
            DecimalRepresentation::new(coefficient, scale),
            &mut crate::value_funding::Funding::new(before),
        )
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-8")]
    fn from_representation_funded<E>(
        representation: DecimalRepresentation,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Self, crate::ValueFundingError<E>> {
        let normalized = representation.normalized_funded(funding)?;
        Ok(Self {
            representation,
            normalized,
        })
    }

    /// Copy both retained representations through a caller budget.
    ///
    /// The authored representation and its normalized form are copied
    /// independently so the original provenance and scale remain unchanged.
    #[implements("FR-390-AC-10")]
    pub fn try_clone_with_budget(
        &self,
        budget: &mut (impl IntegerDecimalBudget + ?Sized),
    ) -> Result<Self, IntegerReserveError> {
        budget.work(1).map_err(|_| IntegerReserveError::Denied)?;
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

    /// A decimal from the two representations of an existing one, kept as
    /// they are: nothing is renormalized.
    pub(crate) fn from_copied_parts(
        representation: DecimalRepresentation,
        normalized: DecimalRepresentation,
    ) -> Self {
        Self {
            representation,
            normalized,
        }
    }

    /// Pre-normalized provenance.
    pub fn representation(&self) -> &DecimalRepresentation {
        &self.representation
    }

    /// Canonical mathematical representation.
    #[implements("FR-418-AC-8")]
    pub fn normalized(&self) -> &DecimalRepresentation {
        &self.normalized
    }

    /// Mathematical ordering. This is the unmetered scalar primitive consumed
    /// by the metered equality matrix; it is not itself an evaluator result.
    ///
    /// Equal retained scales have a common denominator. Otherwise compare
    /// normalized values by aligning their scales without materializing a
    /// power of ten larger than the operands.
    #[implements("FR-418-AC-1")]
    pub fn compare(&self, other: &Self) -> Ordering {
        crate::value_funding::permitting(|funding| self.compare_funded(other, funding))
    }

    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn compare_funded<E>(
        &self,
        other: &Self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Ordering, crate::ValueFundingError<E>> {
        funding.work(1)?;
        if self.representation.scale == other.representation.scale {
            return coefficient_order(
                self.representation.coefficient(),
                other.representation.coefficient(),
                funding,
            );
        }
        let (left, right) = (&self.normalized, &other.normalized);
        let (left_scale, right_scale) = (u64::from(left.scale), u64::from(right.scale));
        // `l / 10^ls` against `r / 10^rs`, both sides multiplied by `10^max(ls, rs)`.
        if left_scale >= right_scale {
            crate::decimal_membership::compare_shifted_funded(
                &right.coefficient,
                left_scale - right_scale,
                &left.coefficient,
                funding,
            )
            .map(core::cmp::Ordering::reverse)
        } else {
            crate::decimal_membership::compare_shifted_funded(
                &left.coefficient,
                right_scale - left_scale,
                &right.coefficient,
                funding,
            )
        }
    }

    /// Mathematical equality over normalized values.
    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub fn numerically_equal(&self, other: &Self) -> bool {
        crate::value_funding::permitting(|funding| self.numerically_equal_funded(other, funding))
    }
    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn numerically_equal_funded<E>(
        &self,
        other: &Self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<bool, crate::ValueFundingError<E>> {
        funding.work(1)?;
        if self.normalized.scale != other.normalized.scale {
            return Ok(false);
        }
        Ok(self
            .normalized
            .coefficient
            .compare_funded(&other.normalized.coefficient, funding)?
            .is_eq())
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
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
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
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct ExactLossValue {
    numerator: Integer,
    cofactor: Integer,
    twos: u64,
    fives: u64,
}

impl ExactLossValue {
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn scaled_funded<E>(
        value: &Rational,
        ten_exponent: u64,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Self, crate::ValueFundingError<E>> {
        funding.work(1)?;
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
                .split_factor_prime_funded(2, ten_exponent, funding)?;
        let (numerator, cancelled_fives) =
            numerator.split_factor_prime_funded(5, ten_exponent, funding)?;
        let (cofactor, denominator_twos) =
            value
                .denominator()
                .split_factor_prime_funded(2, u64::MAX, funding)?;
        let (cofactor, denominator_fives) =
            cofactor.split_factor_prime_funded(5, u64::MAX, funding)?;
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

    /// Reduced exact numerator.
    pub fn exact_numerator(&self) -> &Integer {
        &self.exact.numerator
    }

    /// Reduced positive exact denominator. This unmetered accessor
    /// materializes the denominator, including any power of ten contributed by
    /// a large working scale.
    ///
    /// The scale driving `self.exact.fives`/`self.exact.twos` is bounded
    /// only by `DecimalType::new`'s `smax <= u32::MAX`, so this is the same
    /// class of unmetered materialization as
    /// [`Rational::divided_by_power_of_ten`](crate::rational::Rational::divided_by_power_of_ten)
    /// and [`DecimalRepresentation::to_rational`]: a caller charges or
    /// bounds the scale before calling. `evaluate_decimal` itself already
    /// charges `decimal.scale-expansion` and `decimal.arithmetic`'s
    /// `decimal_digits` amount on the same scale expansion that produces a
    /// `DecimalLoss` in the first place, so a realistic meter refuses the
    /// operation long before a loss with a dangerous `max_scale` could exist.
    pub fn exact_denominator(&self) -> Integer {
        let fives = Integer::from(5_i64).pow(&Integer::from(self.exact.fives));
        self.exact
            .cofactor
            .mul(&fives)
            .shifted_left(self.exact.twos)
    }

    /// The exact mathematical value, materialized as for
    /// [`DecimalLoss::exact_denominator`]: a caller charges or bounds the
    /// scale before calling.
    pub fn exact(&self) -> Rational {
        Rational::new(self.exact.numerator.clone(), self.exact_denominator())
            .expect("a loss denominator is a product of positive factors")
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

impl Clone for DecimalType {
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    fn clone(&self) -> Self {
        crate::value_funding::permitting(|funding| self.copy_funded(funding))
    }
}

impl DecimalType {
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    pub(crate) fn copy_funded<E>(
        &self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Self, crate::ValueFundingError<E>> {
        funding.work(1)?;
        Ok(Self {
            lower: funding.copy_integer(&self.lower)?,
            upper: funding.copy_integer(&self.upper)?,
            min_scale: self.min_scale,
            max_scale: self.max_scale,
            rounding: self.rounding,
        })
    }

    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn equal_funded<E>(
        &self,
        other: &Self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<bool, crate::ValueFundingError<E>> {
        Ok(self.lower.compare_funded(&other.lower, funding)?.is_eq()
            && self.upper.compare_funded(&other.upper, funding)?.is_eq()
            && self.min_scale == other.min_scale
            && self.max_scale == other.max_scale
            && self.rounding == other.rounding)
    }
}

impl DecimalType {
    /// Type-check a declaration; `lo > hi`, `smin > smax` or
    /// `smax > u32::MAX` is `ill_typed`.
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub fn new(
        lower: Integer,
        upper: Integer,
        min_scale: u64,
        max_scale: u64,
        rounding: RoundingMode,
    ) -> Result<Self, IllTyped> {
        crate::value_funding::permitting(|funding| {
            Self::new_funded(lower, upper, min_scale, max_scale, rounding, funding)
        })
    }

    /// Type-check an owned target with caller-funded validation and no Meter.
    /// Native declaration errors remain the inner result.
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub fn new_with_funding<E>(
        lower: Integer,
        upper: Integer,
        min_scale: u64,
        max_scale: u64,
        rounding: RoundingMode,
        before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<Result<Self, IllTyped>, crate::ValueFundingError<E>> {
        Self::new_funded(
            lower,
            upper,
            min_scale,
            max_scale,
            rounding,
            &mut crate::value_funding::Funding::new(before),
        )
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn new_funded<E>(
        lower: Integer,
        upper: Integer,
        min_scale: u64,
        max_scale: u64,
        rounding: RoundingMode,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Result<Self, IllTyped>, crate::ValueFundingError<E>> {
        let malformed = IllTyped {
            cause: IllTypedCause::MalformedDecimalType,
        };
        funding.work(1)?;
        let Ok(max_scale) = u32::try_from(max_scale) else {
            return Ok(Err(malformed));
        };
        funding.work(1)?;
        let Ok(min_scale) = u32::try_from(min_scale) else {
            return Ok(Err(malformed));
        };
        if lower.compare_funded(&upper, funding)?.is_gt() {
            return Ok(Err(malformed));
        }
        funding.work(1)?;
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
    /// materialized and no charge is made.
    #[implements("FR-418-AC-1")]
    pub fn contains(&self, value: &Decimal) -> bool {
        crate::value_funding::permitting(|funding| self.contains_funded(value, funding))
    }
}

/// Compare `value × 10^shift` with `bound` without materializing the power.
pub fn compare_shifted(value: &Integer, shift: u64, bound: &Integer) -> Ordering {
    let sign = |integer: &Integer| {
        if integer.is_zero() {
            Ordering::Equal
        } else if integer.is_negative() {
            Ordering::Less
        } else {
            Ordering::Greater
        }
    };
    match sign(value).cmp(&sign(bound)) {
        Ordering::Equal if value.is_zero() => Ordering::Equal,
        Ordering::Equal => {
            let magnitude = shifted_digits(value, shift)
                .cmp(&bound.decimal_digits())
                .then_with(|| {
                    // Equal digit counts bound `shift` by the materialized bound.
                    value
                        .abs()
                        .mul(&Integer::power_of_ten(shift))
                        .cmp(&bound.abs())
                });
            if value.is_negative() {
                magnitude.reverse()
            } else {
                magnitude
            }
        }
        unequal => unequal,
    }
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
#[derive(Clone, Debug)]
pub struct DecimalResult {
    value: Decimal,
    loss: Option<DecimalLoss>,
}

/// A cursor-based decimal operation stopped before retaining its result.
#[doc(hidden)]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DecimalV2Error {
    /// Pre-route cancellation or semantic-size checks stopped execution.
    Preflight(PreflightStop),
    /// Result-retention admission or cancellation stopped execution.
    Admission(AdmissionResult),
    /// This operation reaches a Decimal power/division schedule that remains
    /// open in the shared reference table.
    ScheduleOpen,
    /// A checked size or update envelope does not fit host counters.
    SizeOverflow,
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
}

/// Evaluate `operation` into `target` under `filament.value.accounting/v1`.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub fn evaluate_decimal(
    operation: DecimalOperation<'_>,
    target: &DecimalType,
    meter: &mut Meter,
) -> Outcome<DecimalResult> {
    crate::value_funding::permitting(|funding| {
        crate::scalar_funding::finish(evaluate(operation, target, meter, funding))
    })
}

/// Evaluate a no-expansion Decimal operation through the caller's coarse
/// cursor. This ordinary path applies semantic S gates and result retention;
/// work remains with the enclosing span.
#[doc(hidden)]
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub fn evaluate_decimal_v2(
    operation: DecimalOperation<'_>,
    target: &DecimalType,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
) -> Result<Outcome<DecimalResult>, DecimalV2Error> {
    if target.lower().native().is_none() || target.upper().native().is_none() {
        return Err(DecimalV2Error::ScheduleOpen);
    }
    let (count, result_scale, input_bits, input_digits, output_bits, output_digits) =
        match operation {
            DecimalOperation::Add(left, right) | DecimalOperation::Subtract(left, right) => {
                let (left, right) = (left.representation(), right.representation());
                if left.scale() != right.scale() {
                    return Err(DecimalV2Error::ScheduleOpen);
                }
                let bits = left
                    .coefficient()
                    .magnitude_bits()
                    .max(right.coefficient().magnitude_bits());
                if left.coefficient().native().is_none()
                    || right.coefficient().native().is_none()
                    || bits > 126
                    || bits
                        .checked_add(1)
                        .map_or(true, |output_bits| output_bits > 126)
                    || target.min_scale() != target.max_scale()
                    || target.max_scale() != left.scale()
                {
                    return Err(DecimalV2Error::ScheduleOpen);
                }
                let digits = left
                    .coefficient()
                    .decimal_digits()
                    .max(right.coefficient().decimal_digits());
                let output_bits = bits.checked_add(1).ok_or(DecimalV2Error::SizeOverflow)?;
                let output_digits = digits.checked_add(1).ok_or(DecimalV2Error::SizeOverflow)?;
                let limbs = bits
                    .div_ceil(32)
                    .max(right.coefficient().magnitude_bits().div_ceil(32));
                let updates = limbs
                    .checked_mul(5)
                    .and_then(|units| units.checked_add(6))
                    .ok_or(DecimalV2Error::SizeOverflow)?;
                let capacity = limbs
                    .checked_add(1)
                    .and_then(|limbs| limbs.checked_mul(4))
                    .ok_or(DecimalV2Error::SizeOverflow)?;
                if updates > 256 || capacity > 512 || output_bits > 126 {
                    return Err(DecimalV2Error::ScheduleOpen);
                }
                (2, left.scale(), bits, digits, output_bits, output_digits)
            }
            DecimalOperation::Multiply(left, right) => {
                let (left, right) = (left.representation(), right.representation());
                let left_bits = left.coefficient().magnitude_bits();
                let right_bits = right.coefficient().magnitude_bits();
                let output_bits = left_bits
                    .checked_add(right_bits)
                    .ok_or(DecimalV2Error::SizeOverflow)?;
                let scale = left
                    .scale()
                    .checked_add(right.scale())
                    .ok_or(DecimalV2Error::SizeOverflow)?;
                if left.coefficient().native().is_none()
                    || right.coefficient().native().is_none()
                    || output_bits > 126
                    || target.min_scale() != target.max_scale()
                    || target.max_scale() != scale
                {
                    return Err(DecimalV2Error::ScheduleOpen);
                }
                let left_digits = left.coefficient().decimal_digits();
                let right_digits = right.coefficient().decimal_digits();
                let output_digits = left_digits
                    .checked_add(right_digits)
                    .ok_or(DecimalV2Error::SizeOverflow)?;
                let n = left_bits.div_ceil(32).max(1);
                let m = right_bits.div_ceil(32).max(1);
                let edge = n
                    .checked_add(m)
                    .and_then(|sum| sum.checked_add(1))
                    .ok_or(DecimalV2Error::SizeOverflow)?;
                let cross = n.checked_mul(m).ok_or(DecimalV2Error::SizeOverflow)?;
                let capacity = edge.checked_mul(4).ok_or(DecimalV2Error::SizeOverflow)?;
                if edge > 256 || cross > 256 || capacity > 512 || output_bits > 126 {
                    return Err(DecimalV2Error::ScheduleOpen);
                }
                (
                    2,
                    scale,
                    left_bits.max(right_bits),
                    left_digits.max(right_digits),
                    output_bits,
                    output_digits,
                )
            }
            DecimalOperation::Negate(value) | DecimalOperation::Round(value) => {
                let representation = value.representation();
                let bits = representation.coefficient().magnitude_bits();
                if representation.coefficient().native().is_none()
                    || bits > 126
                    || target.min_scale() != target.max_scale()
                    || target.max_scale() != representation.scale()
                {
                    return Err(DecimalV2Error::ScheduleOpen);
                }
                let digits = representation.coefficient().decimal_digits();
                (1, representation.scale(), bits, digits, bits, digits)
            }
            DecimalOperation::Divide(_, _) => return Err(DecimalV2Error::ScheduleOpen),
        };
    if target.min_scale() != target.max_scale() || target.max_scale() != result_scale {
        return Err(DecimalV2Error::ScheduleOpen);
    }

    let inputs = match operation {
        DecimalOperation::Add(left, right)
        | DecimalOperation::Subtract(left, right)
        | DecimalOperation::Multiply(left, right) => [Some(left), Some(right)],
        DecimalOperation::Negate(value) | DecimalOperation::Round(value) => [Some(value), None],
        DecimalOperation::Divide(_, _) => unreachable!("division returned before admission"),
    };
    if inputs
        .iter()
        .flatten()
        .any(|value| value.representation().coefficient().native().is_none())
        || target.lower().native().is_none()
        || target.upper().native().is_none()
    {
        return Err(DecimalV2Error::ScheduleOpen);
    }

    let sizes = alloc::vec![
        SizeIncrement {
            kind: LimitKind::IntegerBits,
            amount: input_bits.max(output_bits),
        },
        SizeIncrement {
            kind: LimitKind::DecimalDigits,
            amount: input_digits.max(output_digits),
        },
        SizeIncrement {
            kind: LimitKind::ValueOccurrences,
            amount: count,
        },
    ];
    let token = match cursor.preflight(GrantRequest {
        event: cursor.pending().clone(),
        next_pending,
        work: 0,
        results: 1,
        projection: 0,
        sizes,
    }) {
        PreflightOutcome::Ready(token) => token,
        PreflightOutcome::Stopped(stopped) => return Err(DecimalV2Error::Preflight(stopped)),
    };

    let (coefficient, scale) = match operation {
        DecimalOperation::Add(left, right) => (
            left.representation()
                .coefficient()
                .add(right.representation().coefficient()),
            result_scale,
        ),
        DecimalOperation::Subtract(left, right) => (
            left.representation()
                .coefficient()
                .sub(right.representation().coefficient()),
            result_scale,
        ),
        DecimalOperation::Multiply(left, right) => (
            left.representation()
                .coefficient()
                .mul(right.representation().coefficient()),
            result_scale,
        ),
        DecimalOperation::Negate(value) => (
            Integer::zero().sub(value.representation().coefficient()),
            result_scale,
        ),
        DecimalOperation::Round(value) => {
            (value.representation().coefficient().clone(), result_scale)
        }
        DecimalOperation::Divide(_, _) => unreachable!("division returned before admission"),
    };
    if coefficient.magnitude_bits() > 126 {
        return Err(DecimalV2Error::SizeOverflow);
    }
    if coefficient < *target.lower() || coefficient > *target.upper() {
        return Ok(Outcome::Refused(target.out_of_domain()));
    }
    let result = DecimalResult {
        value: Decimal::new(coefficient, scale),
        loss: None,
    };
    match cursor.commit(token) {
        AdmissionResult::Granted(_) => Ok(Outcome::Completed(result)),
        stopped => Err(DecimalV2Error::Admission(stopped)),
    }
}

/// One retained coefficient multiplied by `10^shift`.
type Shifted<'a> = (&'a Integer, u64);

/// Evaluate Decimal arithmetic with original Meter and caller funding for
/// size measurement, intermediate arithmetic, loss/refusal and result blocks.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub fn evaluate_decimal_with_funding<E>(
    operation: DecimalOperation<'_>,
    target: &DecimalType,
    meter: &mut Meter,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Outcome<DecimalResult>, crate::ValueFundingError<E>> {
    crate::scalar_funding::finish(evaluate(
        operation,
        target,
        meter,
        &mut crate::value_funding::Funding::new(before),
    ))
}

/// The retained-representation plan of an operation.
enum Plan<'a> {
    /// `left ± right` or `left × right` at `scale`.
    Combine {
        combine: Combine,
        left: Shifted<'a>,
        right: Shifted<'a>,
        scale: u64,
    },
    /// `N/D` already in units of `10^-T`.
    Divide {
        numerator: Shifted<'a>,
        denominator: Shifted<'a>,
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
            } => expanded([*numerator, *denominator]),
        }
    }
}

impl Plan<'_> {
    /// The `decimal.arithmetic` `(integer_bits, decimal_digits)` from the
    /// aligned operands `A_i = sbits(c_i,k_i)` and `G_i = sdigits(c_i,k_i)`.
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn arithmetic_sizes_funded<E>(
        &self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<(Integer, Integer), crate::ValueFundingError<E>> {
        funding.work(1)?;
        let one = Integer::one();
        Ok(match self {
            Self::Combine {
                combine,
                left,
                right,
                ..
            } => {
                let (a1, a2) = (
                    sbits_funded(left.0, left.1, funding)?,
                    sbits_funded(right.0, right.1, funding)?,
                );
                let (g1, g2) = (
                    sdigits_funded(left.0, left.1, funding)?,
                    sdigits_funded(right.0, right.1, funding)?,
                );
                match combine {
                    Combine::Add | Combine::Subtract => {
                        (a1.max(a2).add(&one), g1.max(g2).add(&one))
                    }
                    Combine::Multiply => (a1.add(&a2), g1.add(&g2)),
                }
            }
            Self::Divide {
                numerator,
                denominator,
            } => (
                sbits_funded(numerator.0, numerator.1, funding)?.max(sbits_funded(
                    denominator.0,
                    denominator.1,
                    funding,
                )?),
                sdigits_funded(numerator.0, numerator.1, funding)?.max(sdigits_funded(
                    denominator.0,
                    denominator.1,
                    funding,
                )?),
            ),
            Self::Unary { operand, .. } => (
                sbits_funded(operand, 0, funding)?,
                sdigits_funded(operand, 0, funding)?,
            ),
        })
    }

    /// The exact intermediate, formed after `decimal.arithmetic` is granted.
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn intermediate_funded<E>(
        self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Intermediate, crate::scalar_funding::Failure<E>> {
        funding.work(1)?;
        Ok(match self {
            Self::Combine {
                combine,
                left,
                right,
                scale,
            } => {
                let a = expand_one_funded(left, funding)?;
                let b = expand_one_funded(right, funding)?;
                let value = match combine {
                    Combine::Add => add_coefficients(&a, &b, funding)?,
                    Combine::Subtract => subtract_coefficients(&a, &b, funding)?,
                    Combine::Multiply => funding.multiply(&a, &b)?,
                };
                Intermediate::Scaled { value, scale }
            }
            Self::Divide {
                numerator,
                denominator,
            } => {
                let n = expand_one_funded(numerator, funding)?;
                let d = expand_one_funded(denominator, funding)?;
                Intermediate::Quotient(
                    Rational::normalize_funded(&n, &d, funding)?
                        .map_err(|_| Stop::Undefined(Undefined::DivisionByZero))?,
                )
            }
            Self::Unary {
                negate,
                operand,
                scale,
            } => {
                let value = if negate {
                    negate_coefficient(operand, funding)?
                } else {
                    funding.copy_integer(operand)?
                };
                Intermediate::Scaled { value, scale }
            }
        })
    }
}

fn plan(operation: DecimalOperation<'_>, target_scale: u64) -> Plan<'_> {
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
            let up = target_scale + sb;
            Plan::Divide {
                numerator: (ca, up.saturating_sub(sa)),
                denominator: (cb, sa.saturating_sub(up)),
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
fn charge_operands<E>(
    operation: DecimalOperation<'_>,
    meter: &mut Meter,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<(), crate::scalar_funding::Failure<E>> {
    funding.work(1)?;
    let inputs = operands(operation);
    let count = length_amount(inputs.len());
    let mut input_bits = 0;
    let mut input_digits = 0;
    for value in inputs {
        funding.work(1)?;
        input_bits = input_bits.max(value.coefficient().magnitude_bits());
        input_digits = input_digits.max(value.coefficient().decimal_digits_funded(funding)?);
    }
    Meter::charge_funded(
        meter,
        Charge::new(ChargePoint::DecimalOperands)
            .push_units_funded(LimitKind::IntegerBits, input_bits, funding)?
            .push_units_funded(LimitKind::DecimalDigits, input_digits, funding)?
            .push_units_funded(LimitKind::ValueOccurrences, count, funding)?,
        funding,
    )?;
    Ok(())
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn charge_plan<E>(
    plan: &Plan<'_>,
    meter: &mut Meter,
    funding: &mut Funding<'_, E>,
) -> Result<(Integer, Integer), crate::scalar_funding::Failure<E>> {
    let (shift, expanded) = plan.expansion();
    let mut expansion = Charge::new(ChargePoint::DecimalScaleExpansion).push_units_funded(
        LimitKind::ScaleExpansion,
        shift,
        funding,
    )?;
    if let Some((coefficient, shift)) = expanded {
        expansion = expansion
            .exact_size_funded(
                LimitKind::IntegerBits,
                sbits_funded(coefficient, shift, funding)?,
                funding,
            )?
            .exact_size_funded(
                LimitKind::DecimalDigits,
                sdigits_funded(coefficient, shift, funding)?,
                funding,
            )?;
    }
    Meter::charge_funded(meter, expansion, funding)?;
    let (bits, digits) = plan.arithmetic_sizes_funded(funding)?;
    Meter::charge_funded(
        meter,
        Charge::new(ChargePoint::DecimalArithmetic)
            .exact_size_funded(
                LimitKind::IntegerBits,
                funding.copy_integer(&bits)?,
                funding,
            )?
            .exact_size_funded(
                LimitKind::DecimalDigits,
                funding.copy_integer(&digits)?,
                funding,
            )?,
        funding,
    )?;
    Ok((bits, digits))
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn charge_retention<E>(
    placed: &Coefficient,
    target: &DecimalType,
    meter: &mut Meter,
    funding: &mut Funding<'_, E>,
) -> Result<(), crate::scalar_funding::Failure<E>> {
    let charge = placed.retain_charge_funded(target, funding)?;
    Meter::charge_funded(meter, charge, funding)
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn evaluate<E>(
    operation: DecimalOperation<'_>,
    target: &DecimalType,
    meter: &mut Meter,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<DecimalResult, crate::scalar_funding::Failure<E>> {
    charge_operands(operation, meter, funding)?;
    reject_zero_divisor(operation)?;
    let plan = plan(operation, u64::from(target.max_scale()));
    let (bits, digits) = charge_plan(&plan, meter, funding)?;
    let intermediate = plan.intermediate_funded(funding)?;
    let placed = match in_target_units_funded(&intermediate, target.max_scale(), funding)? {
        TargetUnits::Exact { coefficient, scale } => Coefficient::exact(coefficient, scale),
        TargetUnits::RoundingStep(units) => {
            place_rounded(units, &intermediate, target, (bits, digits), meter, funding)?
        }
    };
    if let Err(refusal) = placed.check_membership_funded(target, funding)? {
        return Err(Stop::Refused(refusal).into());
    }
    charge_retention(&placed, target, meter, funding)?;
    Ok(placed.retain_funded(target, funding)?)
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn place_rounded<E>(
    units: Rational,
    intermediate: &Intermediate,
    target: &DecimalType,
    sizes: (Integer, Integer),
    meter: &mut Meter,
    funding: &mut Funding<'_, E>,
) -> Result<Coefficient, crate::scalar_funding::Failure<E>> {
    let (bits, digits) = sizes;
    let mode = target.rounding();
    if mode == RoundingMode::Exact {
        return Err(Stop::Refused(target.inexact_funded(funding)?).into());
    }
    Meter::charge_funded(
        meter,
        Charge::new(ChargePoint::DecimalRounding)
            .exact_size_funded(LimitKind::IntegerBits, bits, funding)?
            .exact_size_funded(LimitKind::DecimalDigits, digits, funding)?,
        funding,
    )?;
    let Some(rounded) = round_funded(&units, mode, funding)? else {
        return Err(Stop::Refused(target.inexact_funded(funding)?).into());
    };
    let exact = intermediate.exact_loss_value_funded(target.max_scale(), funding)?;
    let rounded_copy = funding.copy_integer(&rounded)?;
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
/// loss record: the engine's own intermediate and the payload of the public
/// [`Placed`]/[`Admitted`] states, which bind it to its target.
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
        crate::value_funding::permitting(|funding| self.inexact_funded(funding))
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn inexact_funded<E>(
        &self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Refusal, crate::ValueFundingError<E>> {
        let target = self.copy_funded(funding)?;
        Ok(Refusal::InexactDecimal {
            target: InexactTarget::Decimal(funding.boxed(target)?),
        })
    }

    /// The refusal for a value outside this target's membership.
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub(crate) fn out_of_domain(&self) -> Refusal {
        crate::value_funding::permitting(|funding| self.out_of_domain_funded(funding))
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn out_of_domain_funded<E>(
        &self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Refusal, crate::ValueFundingError<E>> {
        let target = self.copy_funded(funding)?;
        Ok(Refusal::DecimalOutOfDomain {
            target: funding.boxed(target)?,
        })
    }

    /// Decide how `value` is placed at this type's scale `T` under its
    /// rounding mode, without materializing a coefficient larger than the
    /// inputs. Strict `exact` refuses a nonzero discarded digit. The
    /// placement carries this type, so every later step reads the one
    /// target it was placed for.
    #[implements("FR-418-AC-2", "FR-418-AC-7", "FR-418-AC-9", "FR-418-AC-11")]
    pub fn placement(&self, value: &Rational) -> Result<Placement, Refusal> {
        crate::value_funding::permitting(|funding| self.placement_funded(value, funding))
    }

    /// Decide placement using the original caller, without semantic charges.
    /// Strict-exact refusal is decided here, before materialization or sizing.
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    pub fn placement_with_funding<E>(
        &self,
        value: &Rational,
        before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<Result<Placement, Refusal>, crate::ValueFundingError<E>> {
        self.placement_funded(value, &mut crate::value_funding::Funding::new(before))
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    fn placement_funded<E>(
        &self,
        value: &Rational,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Result<Placement, Refusal>, crate::ValueFundingError<E>> {
        let exact = exact_coefficient_funded(value, self.max_scale, funding)?;
        let placing = if let Some(coefficient) = exact {
            Placing::Placed(coefficient)
        } else {
            funding.work(1)?;
            if self.rounding == RoundingMode::Exact {
                return Ok(Err(self.inexact_funded(funding)?));
            }
            Placing::Deferred(funding.copy_rational(value)?)
        };
        Ok(Ok(Placement {
            target: self.copy_funded(funding)?,
            placing,
        }))
    }

    /// Test strict retained rational membership in this decimal grid/domain.
    /// Production rounding is deliberately not applied to retained admission.
    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-7")]
    pub fn contains_rational_exact_with_funding<E>(
        &self,
        value: &Rational,
        before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<bool, crate::ValueFundingError<E>> {
        let mut funding = crate::value_funding::Funding::new(before);
        let Some(coefficient) = exact_coefficient_funded(value, self.max_scale, &mut funding)?
        else {
            return Ok(false);
        };
        self.contains_parts_funded(&coefficient.coefficient, coefficient.scale, &mut funding)
    }

    /// Round `value × 10^T` to an integer coefficient at `T`, recording the
    /// loss. The caller has charged or bounded its size.
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    fn round_at_target_funded<E>(
        &self,
        value: &Rational,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Result<Coefficient, Refusal>, crate::ValueFundingError<E>> {
        let (numerator, denominator) = (value.numerator(), value.denominator());
        let power = funding.power(&Integer::from(10_i64), u64::from(self.max_scale))?;
        let numerator = funding.multiply(numerator, &power)?;
        let denominator = funding.copy_integer(denominator)?;
        // A reduced denominator is positive, so the division exists.
        let numerator = Rational::from_integer_funded(numerator, funding)?;
        let denominator = Rational::from_integer_funded(denominator, funding)?;
        let units = numerator.div_funded(&denominator, funding)?;
        let Some(units) = units else {
            return Ok(Err(self.inexact_funded(funding)?));
        };
        let Some(rounded) = round_funded(&units, self.rounding, funding)? else {
            return Ok(Err(self.inexact_funded(funding)?));
        };
        let exact = ExactLossValue::scaled_funded(value, 0, funding)?;
        let rounded_copy = funding.copy_integer(&rounded)?;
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

/// A decided placement at its target's scale ([`DecimalType::placement`]),
/// before its coefficient is sized and materialized.
#[derive(Debug)]
pub struct Placement {
    target: DecimalType,
    placing: Placing,
}

#[derive(Debug)]
enum Placing {
    /// A coefficient already bounded by the inputs.
    Placed(Coefficient),
    /// A rounded coefficient whose materialization waits for its charge.
    Deferred(Rational),
}

impl Placement {
    /// Materialize the placed coefficient after its sizes were charged.
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    pub fn materialize(self) -> Result<Placed, Refusal> {
        crate::value_funding::permitting(|funding| self.materialize_funded(funding))
    }

    /// Materialize with caller-funded arithmetic, loss and native storage.
    /// The caller retains its own preceding semantic size charge.
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    pub fn materialize_with_funding<E>(
        self,
        before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<Result<Placed, Refusal>, crate::ValueFundingError<E>> {
        self.materialize_funded(&mut crate::value_funding::Funding::new(before))
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    fn materialize_funded<E>(
        self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Result<Placed, Refusal>, crate::ValueFundingError<E>> {
        funding.work(1)?;
        let value = match self.placing {
            Placing::Placed(value) => value,
            Placing::Deferred(value) => {
                match self.target.round_at_target_funded(&value, funding)? {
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
/// Nothing can be retained from it: [`Placed::admit`] is the only way on.
#[derive(Debug)]
pub struct Placed {
    target: DecimalType,
    value: Coefficient,
}

impl Placed {
    /// Admit the placed value by its own target's QSpec-FR-140 membership, or
    /// refuse it `DecimalOutOfDomain`.
    #[implements("FR-418-AC-2", "FR-418-AC-7", "FR-418-AC-9", "FR-418-AC-11")]
    pub fn admit(self) -> Result<Admitted, Refusal> {
        crate::value_funding::permitting(|funding| self.admit_funded(funding))
    }

    /// Apply native membership with caller funding and no semantic charge.
    #[implements("FR-418-AC-2", "FR-418-AC-7", "FR-418-AC-9", "FR-418-AC-11")]
    pub fn admit_with_funding<E>(
        self,
        before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<Result<Admitted, Refusal>, crate::ValueFundingError<E>> {
        self.admit_funded(&mut crate::value_funding::Funding::new(before))
    }

    #[implements("FR-418-AC-2", "FR-418-AC-7", "FR-418-AC-9", "FR-418-AC-11")]
    fn admit_funded<E>(
        self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Result<Admitted, Refusal>, crate::ValueFundingError<E>> {
        match self.value.check_membership_funded(&self.target, funding)? {
            Ok(()) => Ok(Ok(Admitted(self))),
            Err(refusal) => Ok(Err(refusal)),
        }
    }
}

/// A placement its own target admitted: the only state that can be
/// retained.
#[derive(Debug)]
pub struct Admitted(Placed);

impl Admitted {
    /// The completed result retaining `(v × 10^T, T)`.
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    pub fn retain(self) -> DecimalResult {
        crate::value_funding::permitting(|funding| self.retain_funded(funding))
    }

    /// Retain the admitted pair and loss with caller-funded native storage.
    /// The caller retains its own preceding result-retention semantic charge.
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    pub fn retain_with_funding<E>(
        self,
        before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<DecimalResult, crate::ValueFundingError<E>> {
        self.retain_funded(&mut crate::value_funding::Funding::new(before))
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    fn retain_funded<E>(
        self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<DecimalResult, crate::ValueFundingError<E>> {
        let Placed { target, value } = self.0;
        value.retain_funded(&target, funding)
    }

    /// The coefficient and loss record of a scale-zero target, or `None`
    /// when the target's scale is not zero.
    pub fn into_integer(self) -> Option<(Integer, Option<DecimalLoss>)> {
        let Placed { target, value } = self.0;
        (target.max_scale == 0).then_some((value.coefficient, value.loss))
    }
}

/// The exact coefficient uses the same denominator factorization for strict
/// membership and legacy placement. A reduced positive denominator containing
/// any prime other than two/five cannot be represented on a decimal grid.
#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-7")]
fn exact_coefficient_funded<E>(
    value: &Rational,
    max_scale: u32,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<Option<Coefficient>, crate::ValueFundingError<E>> {
    let mut remaining = funding.copy_integer(value.denominator())?;
    let mut counts = [0_u64; 2];
    for (count, prime) in counts.iter_mut().zip([2_i64, 5]) {
        funding.work(1)?;
        let prime = Integer::from(prime);
        let divisor = NonZeroInteger::from_proven_nonzero(&prime);
        loop {
            funding.work(1)?;
            let (quotient, remainder) = funding.divide_floor(&remaining, divisor)?;
            funding.work(1)?;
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
    if remaining.compare_funded(&Integer::one(), funding)?.is_ne() {
        return Ok(None);
    }
    funding.work(1)?;
    let scale = counts[0].max(counts[1]);
    let Ok(scale) = u32::try_from(scale) else {
        return Ok(None);
    };
    if scale > max_scale {
        return Ok(None);
    }
    // n/d = n * 2^(k-a) * 5^(k-b) * 10^-k. This avoids an
    // independently materialized 10^k and a general division by d.
    let two = funding.power(&Integer::from(2_i64), u64::from(scale) - counts[0])?;
    let five = funding.power(&Integer::from(5_i64), u64::from(scale) - counts[1])?;
    let factor = funding.multiply(&two, &five)?;
    let coefficient = funding.multiply(value.numerator(), &factor)?;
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
    fn retain_charge_funded<E>(
        &self,
        target: &DecimalType,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Charge, crate::ValueFundingError<E>> {
        funding.work(1)?;
        let lift = self.lift(target);
        Ok(Charge::new(ChargePoint::DecimalResultRetain)
            .push_units_funded(LimitKind::ScaleExpansion, lift, funding)?
            .exact_size_funded(
                LimitKind::IntegerBits,
                sbits_funded(&self.coefficient, lift, funding)?,
                funding,
            )?
            .exact_size_funded(
                LimitKind::DecimalDigits,
                sdigits_funded(&self.coefficient, lift, funding)?,
                funding,
            )?
            .push_units_funded(LimitKind::ValueOccurrences, 1, funding)?
            .results(1))
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn check_membership_funded<E>(
        &self,
        target: &DecimalType,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Result<(), Refusal>, crate::ValueFundingError<E>> {
        // Normalizing trailing zeros and lifting back to this fixed scale
        // restores the original coefficient. A scale interval can instead
        // admit a shorter representation, so it still needs normalization.
        funding.work(1)?;
        if self.scale == target.max_scale && target.min_scale == target.max_scale {
            return if fixed_range(&self.coefficient, target.lower(), target.upper(), funding)? {
                Ok(Ok(()))
            } else {
                Ok(Err(target.out_of_domain_funded(funding)?))
            };
        }
        let coefficient = funding.copy_integer(&self.coefficient)?;
        let value = Decimal::from_representation_funded(
            DecimalRepresentation::new(coefficient, self.scale),
            funding,
        )?;
        if target.contains_funded(&value, funding)? {
            Ok(Ok(()))
        } else {
            Ok(Err(target.out_of_domain_funded(funding)?))
        }
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn retain_funded<E>(
        self,
        target: &DecimalType,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<DecimalResult, crate::ValueFundingError<E>> {
        funding.work(1)?;
        let representation = if self.scale == target.max_scale {
            self.unshifted_representation(funding)?
        } else {
            let coefficient = expand_one_funded((&self.coefficient, self.lift(target)), funding)?;
            DecimalRepresentation::new(coefficient, target.max_scale)
        };
        Ok(DecimalResult {
            value: Decimal::from_representation_funded(representation, funding)?,
            loss: self.loss,
        })
    }

    fn unshifted_representation<E>(
        &self,
        funding: &mut Funding<'_, E>,
    ) -> Result<DecimalRepresentation, crate::ValueFundingError<E>> {
        let coefficient = expand_one_funded((&self.coefficient, 0), funding)?;
        Ok(DecimalRepresentation::new(coefficient, self.scale))
    }
}

fn reject_zero_divisor(operation: DecimalOperation<'_>) -> Result<(), Stop> {
    if let DecimalOperation::Divide(_, divisor) = operation {
        if divisor.normalized().coefficient().is_zero() {
            return Err(Stop::Undefined(Undefined::DivisionByZero));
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
    fn exact_loss_value_funded<E>(
        &self,
        target_scale: u32,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<ExactLossValue, crate::ValueFundingError<E>> {
        match self {
            Self::Scaled { value, scale } => {
                let value = Rational::from_integer(funding.copy_integer(value)?);
                ExactLossValue::scaled_funded(&value, *scale, funding)
            }
            Self::Quotient(value) => {
                ExactLossValue::scaled_funded(value, u64::from(target_scale), funding)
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
fn in_target_units_funded<E>(
    intermediate: &Intermediate,
    target_scale: u32,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<TargetUnits, crate::ValueFundingError<E>> {
    funding.work(1)?;
    let (value, scale) = match intermediate {
        Intermediate::Quotient(quotient) if quotient.is_integer() => {
            return Ok(TargetUnits::Exact {
                coefficient: funding.copy_integer(quotient.numerator())?,
                scale: target_scale,
            });
        }
        Intermediate::Quotient(quotient) => {
            return Ok(TargetUnits::RoundingStep(funding.copy_rational(quotient)?));
        }
        Intermediate::Scaled { value, scale } => (value, *scale),
    };
    let excess = match u32::try_from(scale) {
        Ok(scale) if scale <= target_scale => {
            return Ok(TargetUnits::Exact {
                coefficient: funding.copy_integer(value)?,
                scale,
            });
        }
        _ => scale - u64::from(target_scale),
    };
    reduce_scale_funded(value, excess, target_scale, funding)
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn reduce_scale_funded<E>(
    value: &Integer,
    excess: u64,
    target_scale: u32,
    funding: &mut Funding<'_, E>,
) -> Result<TargetUnits, crate::ValueFundingError<E>> {
    funding.work(1)?;
    if value.is_zero() {
        return Ok(TargetUnits::Exact {
            coefficient: Integer::zero(),
            scale: target_scale,
        });
    }
    if excess > value.decimal_digits_funded(funding)? {
        let sign = if value.is_negative() { -1_i64 } else { 1 };
        let proxy =
            Rational::normalize_funded(&Integer::from(sign), &Integer::from(10_i64), funding)?
                .expect("ten is nonzero");
        return Ok(TargetUnits::RoundingStep(proxy));
    }
    let power = funding.power(&Integer::from(10_i64), excess)?;
    let divisor = NonZeroInteger::from_proven_nonzero(&power);
    let (quotient, remainder) =
        crate::division::DivisionProfile::Truncating.apply_funded(value, divisor, funding)?;
    funding.work(1)?;
    if remainder.is_zero() {
        Ok(TargetUnits::Exact {
            coefficient: quotient,
            scale: target_scale,
        })
    } else {
        Ok(TargetUnits::RoundingStep(
            Rational::normalize_funded(value, &power, funding)?.expect("a power of ten is nonzero"),
        ))
    }
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn expand_one_funded<E>(
    (coefficient, shift): Shifted<'_>,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<Integer, crate::ValueFundingError<E>> {
    funding.work(1)?;
    if shift == 0 {
        funding.copy_integer(coefficient)
    } else {
        let power = funding.power(&Integer::from(10_i64), shift)?;
        funding.multiply(coefficient, &power)
    }
}

/// `bits(10^k)`, derived without allocating the power of ten.
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
pub fn power_of_ten_bits(shift: u64) -> Integer {
    crate::value_funding::permitting(|funding| power_of_ten_bits_funded(shift, funding))
}

/// Derive the exact power-of-ten bit count with native sizing admission.
/// No power is materialized and no semantic Meter charge is added.
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
pub fn power_of_ten_bits_with_funding<E>(
    shift: u64,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Integer, crate::ValueFundingError<E>> {
    power_of_ten_bits_funded(shift, &mut crate::value_funding::Funding::new(before))
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
fn power_of_ten_bits_funded<E>(
    shift: u64,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<Integer, crate::ValueFundingError<E>> {
    let shift = funding.integer_units(shift)?;
    Integer::power_product_bits_funded(&Integer::one(), &Integer::from(10_i64), &shift, funding)
}

/// `sbits(c,k)` from `filament.value.accounting/v1`: `bits(c)` when `k = 0` and
/// `bits(c) + bits(10^k)` otherwise, from the unshifted coefficient. Every
/// shifted-coefficient `integer_bits` amount routes through this function.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub fn sbits(coefficient: &Integer, shift: u64) -> Integer {
    crate::value_funding::permitting(|funding| sbits_funded(coefficient, shift, funding))
}

/// Caller-funded `sbits` sizing without a scalar Meter or semantic charge.
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
pub fn sbits_with_funding<E>(
    coefficient: &Integer,
    shift: u64,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Integer, crate::ValueFundingError<E>> {
    sbits_funded(
        coefficient,
        shift,
        &mut crate::value_funding::Funding::new(before),
    )
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
pub(crate) fn sbits_funded<E>(
    coefficient: &Integer,
    shift: u64,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<Integer, crate::ValueFundingError<E>> {
    funding.work(1)?;
    let bits = funding.integer_units(coefficient.magnitude_bits())?;
    if shift == 0 {
        Ok(bits)
    } else {
        let power = power_of_ten_bits_funded(shift, funding)?;
        funding.add(&bits, &power)
    }
}

/// `sdigits(c,k)` from `filament.value.accounting/v1`: `digits(c) + k`. Every
/// shifted-coefficient `decimal_digits` amount routes through this function.
#[implements("FR-418-AC-9")]
pub fn sdigits(coefficient: &Integer, shift: u64) -> Integer {
    crate::value_funding::permitting(|funding| sdigits_funded(coefficient, shift, funding))
}

/// Caller-funded `sdigits` sizing without a scalar Meter or semantic charge.
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
pub fn sdigits_with_funding<E>(
    coefficient: &Integer,
    shift: u64,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Integer, crate::ValueFundingError<E>> {
    sdigits_funded(
        coefficient,
        shift,
        &mut crate::value_funding::Funding::new(before),
    )
}

#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9", "FR-418-AC-11")]
pub(crate) fn sdigits_funded<E>(
    coefficient: &Integer,
    shift: u64,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<Integer, crate::ValueFundingError<E>> {
    let digits = coefficient.decimal_digits_funded(funding)?;
    let digits = funding.integer_units(digits)?;
    let shift = funding.integer_units(shift)?;
    funding.add(&digits, &shift)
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
fn round_funded<E>(
    value: &Rational,
    mode: RoundingMode,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<Option<Integer>, crate::ValueFundingError<E>> {
    let divisor = NonZeroInteger::from_proven_nonzero(value.denominator());
    let (floor, remainder) = funding.divide_floor(value.numerator(), divisor)?;
    let ceiling = funding.add(&floor, &Integer::one())?;
    funding.work(1)?;
    let negative = value.numerator().is_negative();
    match mode {
        RoundingMode::Exact => Ok(None),
        RoundingMode::TowardZero => Ok(Some(if negative { ceiling } else { floor })),
        RoundingMode::TowardPositive => Ok(Some(ceiling)),
        RoundingMode::TowardNegative => Ok(Some(floor)),
        RoundingMode::NearestEven | RoundingMode::NearestAway => {
            let twice = funding.add(&remainder, &remainder)?;
            let order = twice.compare_funded(value.denominator(), funding)?;
            let down = match order {
                Ordering::Less => true,
                Ordering::Greater => false,
                Ordering::Equal => {
                    funding.work(1)?;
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
        crate::value_funding::permitting(|funding| self.equal_funded(other, funding))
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

impl Clone for Decimal {
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    fn clone(&self) -> Self {
        crate::value_funding::permitting(|funding| funding.copy_decimal(self))
    }
}

#[cfg(test)]
mod tests {
    use ix_trace_rs::trace;

    use super::*;
    use crate::accounting::ScalarLimits;

    fn generous_meter() -> Meter {
        Meter::new(ScalarLimits {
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
        })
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

    fn v2_decimal_account(integer_bits: u64) -> crate::accounting_v2::SelectedAccount {
        crate::accounting_v2::SelectedAccount::new(
            ScalarLimits {
                integer_bits,
                decimal_digits: u64::MAX,
                scale_expansion: u64::MAX,
                text_input_bytes: u64::MAX,
                text_scalars: u64::MAX,
                normalized_scalars: u64::MAX,
                unit_edges: u64::MAX,
                value_occurrences: u64::MAX,
                work_units: 0,
                result_units: 1,
                projection_bytes: u64::MAX,
            },
            EventDescriptor {
                kind: crate::accounting_v2::EventKind::ResultRetention,
                stream_ordinal: 0,
                phase_block: None,
                locus: crate::accounting_v2::EventLocus::RoutePosition {
                    route: 11,
                    ordinal: 0,
                },
            },
        )
        .expect("valid Decimal result event")
    }

    #[test]
    #[trace("FR-418-AC-2", "FR-418-AC-9")]
    fn decimal_v2_same_scale_add_is_s_gated_and_work_free() {
        let left = Decimal::new(integer(12), 1);
        let right = Decimal::new(integer(23), 1);
        let target =
            DecimalType::new(integer(0), integer(100), 1, 1, RoundingMode::NearestEven).unwrap();
        let next = EventDescriptor {
            kind: crate::accounting_v2::EventKind::Span,
            stream_ordinal: 1,
            phase_block: None,
            locus: crate::accounting_v2::EventLocus::RoutePosition {
                route: 11,
                ordinal: 1,
            },
        };
        let mut account = v2_decimal_account(u64::MAX);
        let mut cursor = account.cursor();
        let result = evaluate_decimal_v2(
            DecimalOperation::Add(&left, &right),
            &target,
            &mut cursor,
            next.clone(),
        )
        .expect("ordinary same-scale addition");
        let result = match result {
            Outcome::Completed(result) => result,
            other => panic!("unexpected Decimal v2 result: {other:?}"),
        };
        assert_eq!(result.value().representation().coefficient(), &integer(35));
        assert_eq!(result.value().representation().scale(), 1);
        assert_eq!(result.loss(), None);
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));
        assert_eq!(cursor.snapshot().consumed(LimitKind::IntegerBits), Some(6));
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(1));
        assert_eq!(cursor.pending(), &next);
    }

    #[test]
    #[trace("FR-418-AC-2", "FR-418-AC-9")]
    fn decimal_v2_size_denial_precedes_addition_and_scale_growth_stays_open() {
        let left = Decimal::new(integer(12), 1);
        let right = Decimal::new(integer(23), 1);
        let target = DecimalType::new(integer(0), integer(100), 1, 1, RoundingMode::Exact).unwrap();
        let next = EventDescriptor {
            kind: crate::accounting_v2::EventKind::Span,
            stream_ordinal: 1,
            phase_block: None,
            locus: crate::accounting_v2::EventLocus::RoutePosition {
                route: 11,
                ordinal: 1,
            },
        };
        let mut account = v2_decimal_account(5);
        let mut cursor = account.cursor();
        assert!(matches!(
            evaluate_decimal_v2(
                DecimalOperation::Add(&left, &right),
                &target,
                &mut cursor,
                next.clone(),
            ),
            Err(DecimalV2Error::Preflight(PreflightStop::Denied(_)))
        ));
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));
        assert_eq!(cursor.pending().stream_ordinal, 0);

        let different_scale = Decimal::new(integer(3), 0);
        let mut account = v2_decimal_account(u64::MAX);
        let mut cursor = account.cursor();
        assert_eq!(
            evaluate_decimal_v2(
                DecimalOperation::Add(&left, &different_scale),
                &target,
                &mut cursor,
                next,
            ),
            Err(DecimalV2Error::ScheduleOpen)
        );
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));
        assert_eq!(cursor.pending().stream_ordinal, 0);
    }

    #[test]
    #[trace("FR-418-AC-2", "FR-418-AC-9")]
    fn decimal_v2_rejects_non_native_coefficients_before_digit_measurement() {
        let large: Integer = "340282366920938463463374607431768211456".parse().unwrap();
        let left = Decimal::new(large.clone(), 0);
        let right = Decimal::new(large, 0);
        let target = DecimalType::new(integer(0), integer(10), 0, 0, RoundingMode::Exact).unwrap();
        let next = EventDescriptor {
            kind: crate::accounting_v2::EventKind::Span,
            stream_ordinal: 1,
            phase_block: None,
            locus: crate::accounting_v2::EventLocus::RoutePosition {
                route: 11,
                ordinal: 1,
            },
        };
        let mut account = v2_decimal_account(u64::MAX);
        let mut cursor = account.cursor();
        let mut result = None;
        let allocation = allocation_counter::measure(|| {
            result = Some(evaluate_decimal_v2(
                DecimalOperation::Add(&left, &right),
                &target,
                &mut cursor,
                next,
            ));
        });
        assert_eq!(result, Some(Err(DecimalV2Error::ScheduleOpen)));
        assert_eq!(allocation.count_total, 0);
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
        assert_eq!(cursor.pending().stream_ordinal, 0);
    }

    #[test]
    #[trace("FR-418-AC-2", "FR-418-AC-9")]
    fn fixed_membership_denial_preserves_the_pre_retention_meter() {
        use crate::{ValueFundingError, ValueFundingRequest};

        let a = Decimal::new(integer(2), 1);
        let b = Decimal::new(integer(3), 1);
        let operation = DecimalOperation::Add(&a, &b);
        let target = DecimalType::new(integer(0), integer(5), 1, 1, RoundingMode::Exact).unwrap();

        // Locate the membership boundary without pinning a callback index.
        let mut prefix = generous_meter();
        let mut before_membership = 0;
        let mut count = |_| {
            before_membership += 1;
            Ok::<_, ()>(())
        };
        let mut funding = Funding::new(&mut count);
        assert!(charge_operands(operation, &mut prefix, &mut funding).is_ok());
        let plan = plan(operation, 1);
        assert!(charge_plan(&plan, &mut prefix, &mut funding).is_ok());
        let Ok(intermediate) = plan.intermediate_funded(&mut funding) else {
            panic!("funded addition failed");
        };
        let TargetUnits::Exact { coefficient, scale } =
            in_target_units_funded(&intermediate, 1, &mut funding).unwrap()
        else {
            panic!("addition changed scale");
        };
        assert_eq!(prefix.admission_count(), 3);

        // The scale decision adds exactly one request before the comparisons.
        let placed = Coefficient::exact(coefficient, scale);
        let mut requests = alloc::vec::Vec::new();
        placed
            .check_membership_funded(
                &target,
                &mut Funding::new(&mut |request| {
                    requests.push(request);
                    Ok::<_, ()>(())
                }),
            )
            .unwrap()
            .unwrap();
        let mut expected = alloc::vec![ValueFundingRequest::Work { units: 1 }];
        assert!(
            fixed_range(
                &placed.coefficient,
                target.lower(),
                target.upper(),
                &mut Funding::new(&mut |request| {
                    expected.push(request);
                    Ok::<_, ()>(())
                })
            )
            .unwrap()
        );
        assert_eq!(requests, expected);

        let mut meter = generous_meter();
        let mut seen = 0;
        let result =
            evaluate_decimal_with_funding(operation, &target, &mut meter, &mut |request| {
                seen += 1;
                if seen == before_membership + 1 {
                    assert_eq!(request, ValueFundingRequest::Work { units: 1 });
                    Err("denied scale decision")
                } else {
                    Ok(())
                }
            });
        assert!(matches!(
            result,
            Err(ValueFundingError::Policy("denied scale decision"))
        ));
        assert_eq!(seen, before_membership + 1);
        assert_eq!(meter, prefix);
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
            Outcome::Refused(Refusal::DecimalOutOfDomain { .. })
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
    /// outside the declared `[0, 1.00]`), and the placement cannot be
    /// retained unless admitted, so the out-of-domain value is refused
    /// rather than retained. An admitted value retains at its own scale.
    #[trace("QSpec-TC-187", "QSpec-FR-142-AC-3")]
    #[test]
    fn placement_retains_only_what_its_own_target_admits() {
        let target =
            DecimalType::new(Integer::zero(), integer(100), 0, 2, RoundingMode::Exact).unwrap();
        let seven_quarters = Rational::new(integer(7), integer(4)).unwrap();
        let placed = target
            .placement(&seven_quarters)
            .unwrap()
            .materialize()
            .unwrap();
        assert_eq!(
            placed.admit().unwrap_err(),
            Refusal::DecimalOutOfDomain {
                target: Box::new(target.clone())
            }
        );

        let half = Rational::new(integer(1), integer(2)).unwrap();
        let result = target
            .placement(&half)
            .unwrap()
            .materialize()
            .unwrap()
            .admit()
            .unwrap()
            .retain();
        assert_eq!(
            result.value().representation(),
            &DecimalRepresentation::new(integer(50), 2)
        );
        assert!(result.loss().is_none());
    }

    /// QSpec-FR-142-AC-3 (review M1): the integer view exists only for a
    /// scale-zero target; an admitted placement at a nonzero scale has none.
    #[trace("QSpec-TC-187", "QSpec-FR-142-AC-3")]
    #[test]
    fn into_integer_requires_a_scale_zero_target() {
        let one = Rational::from_integer(Integer::one());
        let admitted = |max_scale| {
            DecimalType::new(
                Integer::zero(),
                integer(1_000),
                0,
                max_scale,
                RoundingMode::Exact,
            )
            .unwrap()
            .placement(&one)
            .unwrap()
            .materialize()
            .unwrap()
            .admit()
            .unwrap()
        };
        assert_eq!(
            admitted(0).into_integer().map(|(value, _)| value),
            Some(Integer::one())
        );
        assert!(admitted(2).into_integer().is_none());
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
        assert!(
            result
                .value()
                .numerically_equal(&Decimal::new(Integer::from(300_u64), 2))
        );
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
        let exact = loss.exact();
        assert_eq!(
            exact,
            Rational::new(Integer::one(), Integer::from(3_u64)).unwrap()
        );
    }
}
