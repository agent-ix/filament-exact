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

use crate::accounting::{length_amount, Charge, ChargePoint, LimitKind, Meter};
use crate::accounting_v2::{
    AdmissionResult, CancellationStatus, Cursor, EventDescriptor, EventKind, GrantRequest,
    PreflightOutcome, PreflightStop, SizeIncrement,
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
    /// The exact integer power used by Decimal evaluation stopped.
    IntegerPower(crate::IntegerPowV2Error),
    /// Rational normalization used by Decimal evaluation stopped.
    RationalNormalization(crate::RationalV2Error),
    /// An integer size census or exact copy used by Decimal evaluation stopped.
    IntegerSeam(crate::IntegerSeamV2Error),
    /// Integer arithmetic used by Decimal evaluation stopped.
    IntegerArithmetic(crate::IntegerV2Error),
    /// Integer division used by Decimal evaluation stopped.
    IntegerDivision(crate::DivisionV2Error),
    /// Numeric ordering used by a Decimal domain check stopped.
    NumericOrdering(crate::OrderNumbersV2Error),
    /// A native Decimal copy or result allocation failed.
    Physical(crate::ValueFundingError<core::convert::Infallible>),
}

/// Convert an Integer into a Decimal at the target's minimum scale, retained
/// as `(n × 10^smin, smin)`. The scale expansion and both sizes of the product
/// are admitted on the first grant, before any power of ten exists; the
/// product, like every intermediate, consumes no result unit, and the one
/// retained Decimal consumes one. Admitting the Decimal into its target's
/// domain is the caller's.
#[doc(hidden)]
#[implements("FR-418-AC-2", "FR-418-AC-4")]
#[allow(clippy::result_large_err)]
pub fn integer_to_decimal_v2_with_funding<E>(
    value: &Integer,
    target: &DecimalType,
    cursor: &mut Cursor<'_>,
    pending_for: impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Outcome<DecimalResult>, crate::V2Funded<E, DecimalV2Error>> {
    integer_to_decimal_with(value, target, true, cursor, pending_for, before)
}

/// [`integer_to_decimal_v2_with_funding`] without the result retention: the
/// same census, size gate and scale-up, and the same refusals, but the chain
/// ends at the scale-up's last grant and no result unit is consumed. The
/// Decimal is built on the caller's channel after that grant, and the owner
/// retains it once, at the ordinal the cursor is then pending at.
///
/// Ordinals: the retaining route's retention grant sits at the cursor's
/// pending ordinal after the scale-up, so on completion this route leaves the
/// cursor exactly one ordinal before where the retaining one ends, and the
/// owner's retention takes the ordinal the retaining route's would have.
#[doc(hidden)]
#[implements("FR-418-AC-2", "FR-418-AC-4")]
#[allow(clippy::result_large_err)]
pub fn integer_to_decimal_unretained_v2_with_funding<E>(
    value: &Integer,
    target: &DecimalType,
    cursor: &mut Cursor<'_>,
    pending_for: impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Outcome<DecimalResult>, crate::V2Funded<E, DecimalV2Error>> {
    integer_to_decimal_with(value, target, false, cursor, pending_for, before)
}

/// The chain of both integer entries: census, the one size gate, the scale-up,
/// then the retention grant when `retain`, then the build.
#[allow(clippy::result_large_err)]
fn integer_to_decimal_with<E>(
    value: &Integer,
    target: &DecimalType,
    retain: bool,
    cursor: &mut Cursor<'_>,
    mut pending_for: impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Outcome<DecimalResult>, crate::V2Funded<E, DecimalV2Error>> {
    let digits = decimal_census(value, cursor, &mut pending_for, before)?;
    let scale = u64::from(target.min_scale());
    let sizes = decimal_scaled_sizes(value, digits, scale, cursor, before)?;
    decimal_grant(cursor, &mut pending_for, 0, sizes.clone())?;
    let coefficient = decimal_scale_up(value, scale, cursor, &mut pending_for, before)?;
    if retain {
        decimal_grant(cursor, &mut pending_for, 1, sizes)?;
    }
    let representation = DecimalRepresentation::new(coefficient, target.min_scale());
    let value = Decimal::from_representation_funded(representation, &mut Funding::new(before))
        .map_err(decimal_funding_failure)?;
    Ok(Outcome::Completed(DecimalResult { value, loss: None }))
}

/// Convert a retained Decimal to its exact canonical Rational on the caller's
/// accounting cursor. The scale expansion and the sizes of the power-of-ten
/// denominator are admitted on the first grant, before it exists. The
/// denominator and GCD are intermediates; only the returned Rational consumes
/// a result unit.
#[doc(hidden)]
#[implements("FR-418-AC-2", "FR-418-AC-4")]
#[allow(clippy::result_large_err)]
pub fn decimal_to_rational_v2_with_funding<E>(
    value: &Decimal,
    cursor: &mut Cursor<'_>,
    pending_for: impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Outcome<Rational>, crate::V2Funded<E, DecimalV2Error>> {
    decimal_to_rational_with(value, true, cursor, pending_for, before)
}

/// [`decimal_to_rational_v2_with_funding`] without the result retention: the
/// same census, size gate, power of ten and normalization, and the same
/// refusals, but the chain ends at the normalization's last grant and no
/// result unit is consumed (R = 0). It is a child of an Equality, which owns
/// the one R = 1 comparison result and retains it once, at the ordinal the
/// cursor is then pending at.
///
/// Ordinals: the retaining route's retention grant sits at the cursor's
/// pending ordinal after the normalization, so on completion this route leaves
/// the cursor exactly one ordinal before where the retaining one ends.
#[doc(hidden)]
#[implements("FR-418-AC-2", "FR-418-AC-4")]
#[allow(clippy::result_large_err)]
pub fn decimal_to_rational_unretained_v2_with_funding<E>(
    value: &Decimal,
    cursor: &mut Cursor<'_>,
    pending_for: impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Outcome<Rational>, crate::V2Funded<E, DecimalV2Error>> {
    decimal_to_rational_with(value, false, cursor, pending_for, before)
}

/// The chain of both Decimal-to-Rational entries: census, the one size gate,
/// the power of ten, the normalization, then the retention grant when
/// `retain`.
#[allow(clippy::result_large_err)]
fn decimal_to_rational_with<E>(
    value: &Decimal,
    retain: bool,
    cursor: &mut Cursor<'_>,
    mut pending_for: impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Outcome<Rational>, crate::V2Funded<E, DecimalV2Error>> {
    let representation = value.representation();
    let coefficient = representation.coefficient();
    let scale = u64::from(representation.scale());

    let digits = decimal_census(coefficient, cursor, &mut pending_for, before)?;
    decimal_poll(cursor)?;
    let power_bits = power_of_ten_bits_funded(scale, &mut Funding::new(&mut *before))
        .map_err(decimal_funding_failure)?;
    let scale_digits = scale
        .checked_add(1)
        .ok_or_else(|| crate::V2Funded::Accounting(DecimalV2Error::SizeOverflow))?;
    decimal_grant(
        cursor,
        &mut pending_for,
        0,
        alloc::vec![
            SizeIncrement {
                kind: LimitKind::ScaleExpansion,
                amount: scale,
            },
            SizeIncrement {
                kind: LimitKind::IntegerBits,
                amount: coefficient.magnitude_bits().max(size_amount(&power_bits)),
            },
            SizeIncrement {
                kind: LimitKind::DecimalDigits,
                amount: digits.max(scale_digits),
            },
            SizeIncrement {
                kind: LimitKind::ValueOccurrences,
                amount: 1,
            },
        ],
    )?;

    let denominator = if scale == 0 {
        Integer::one()
    } else {
        decimal_pow10(scale, cursor, &mut pending_for, before)?
    };

    let grants = crate::normalize_rational_unretained_v2_grants(coefficient, &denominator)
        .map_err(|error| {
            crate::V2Funded::Accounting(DecimalV2Error::RationalNormalization(error))
        })?;
    let retention_ordinal = cursor
        .pending()
        .stream_ordinal
        .checked_add(grants)
        .ok_or_else(|| crate::V2Funded::Accounting(DecimalV2Error::SizeOverflow))?;
    let next_pending = if retain {
        EventDescriptor {
            kind: EventKind::ResultRetention,
            stream_ordinal: retention_ordinal,
            phase_block: None,
            locus: cursor.pending().locus.clone(),
        }
    } else {
        pending_for(retention_ordinal)
    };
    let normalized = crate::normalize_rational_unretained_v2_with_funding(
        coefficient,
        &denominator,
        None,
        cursor,
        next_pending,
        before,
    )
    .map_err(decimal_seam(DecimalV2Error::RationalNormalization))?;

    let value = match normalized {
        Outcome::Completed(value) => value,
        other => return Ok(other),
    };
    if retain {
        decimal_grant(cursor, &mut pending_for, 1, alloc::vec![])?;
    }
    Ok(Outcome::Completed(value))
}

/// Round a retained Decimal to the target's maximum scale on the caller's
/// cursor. The scale expansion and the sizes of the scaled coefficient are
/// admitted on the first grant, before any power of ten exists. Intermediate
/// integers and the exact loss numerator consume no R; the completed Decimal
/// consumes one result unit.
#[doc(hidden)]
#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-11")]
#[allow(clippy::result_large_err)]
pub fn round_decimal_v2_with_funding<E>(
    value: &Decimal,
    target: &DecimalType,
    cursor: &mut Cursor<'_>,
    pending_for: impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Outcome<DecimalResult>, crate::V2Funded<E, DecimalV2Error>> {
    round_decimal_with(value, target, true, cursor, pending_for, before)
}

/// [`round_decimal_v2_with_funding`] without the result retention: the same
/// census, size gate, scale change, loss, refusals and domain check, but the
/// chain ends at the last of those grants and no result unit is consumed. The
/// Decimal is built on the caller's channel after that grant, and the owner
/// retains it once, at the ordinal the cursor is then pending at.
///
/// Ordinals: the retaining route's retention grant sits at the cursor's
/// pending ordinal after the domain check. When the scale grows or stays, the
/// retention is the only grant after that check, so on completion this route
/// leaves the cursor exactly one ordinal before where the retaining one ends.
/// When the scale is reduced, the retaining route first counts the digits of
/// the rounded coefficient, two grants that exist only to size its retention;
/// this route makes neither, and ends three ordinals before it. A refusal ends
/// at the same ordinal as the retaining route's, which never reaches either.
#[doc(hidden)]
#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-11")]
#[allow(clippy::result_large_err)]
pub fn round_decimal_unretained_v2_with_funding<E>(
    value: &Decimal,
    target: &DecimalType,
    cursor: &mut Cursor<'_>,
    pending_for: impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Outcome<DecimalResult>, crate::V2Funded<E, DecimalV2Error>> {
    round_decimal_with(value, target, false, cursor, pending_for, before)
}

/// The chain of both rounding entries: census, the one size gate, the scale
/// change with its loss, the refusals and domain check, then the retention
/// grant when `retain`, then the build.
#[allow(clippy::result_large_err)]
fn round_decimal_with<E>(
    value: &Decimal,
    target: &DecimalType,
    retain: bool,
    cursor: &mut Cursor<'_>,
    mut pending_for: impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Outcome<DecimalResult>, crate::V2Funded<E, DecimalV2Error>> {
    let representation = value.representation();
    let input = representation.coefficient();
    let input_digits = decimal_census(input, cursor, &mut pending_for, before)?;

    let target_scale = target.max_scale;
    let input_scale = representation.scale();
    let expansion = u64::from(target_scale.saturating_sub(input_scale));
    let sizes = decimal_scaled_sizes(input, input_digits, expansion, cursor, before)?;
    decimal_grant(cursor, &mut pending_for, 0, sizes)?;

    let (mut rounded, discarded) = if target_scale >= input_scale {
        let scaled = decimal_scale_up(input, expansion, cursor, &mut pending_for, before)?;
        (scaled, Discarded::Nothing)
    } else {
        decimal_scale_down(
            input,
            input_digits,
            u64::from(input_scale - target_scale),
            target.rounding,
            cursor,
            &mut pending_for,
            before,
        )?
    };

    let mut loss = None;
    if let Discarded::Fraction { against_half } = discarded {
        if target.rounding == RoundingMode::Exact {
            let refusal = decimal_inexact_refusal(target, cursor, before)?;
            return Ok(Outcome::Refused(refusal));
        }
        let negative = input.is_negative();
        let choose_ceiling = decimal_rounds_up(target.rounding, negative, against_half, || {
            rounded.is_even()
        });
        if choose_ceiling {
            rounded = decimal_arithmetic_v2(
                crate::IntegerArithmetic::Add(&rounded, &Integer::one()),
                cursor,
                &mut pending_for,
                before,
            )?;
        }
        let exact = decimal_loss_exact_v2(
            input,
            u64::from(input_scale),
            cursor,
            &mut pending_for,
            before,
        )?;
        let rounded_copy = decimal_copy(&rounded, cursor, &mut pending_for, before)?;
        loss = Some(DecimalLoss {
            exact,
            rounded: DecimalRepresentation::new(rounded_copy, target_scale),
            mode: target.rounding,
        });
    }

    if let Some(refusal) =
        decimal_domain_refusal(&rounded, target, cursor, &mut pending_for, before)?
    {
        return Ok(Outcome::Refused(refusal));
    }

    if !retain {
        let result = decimal_build_placed(rounded, loss, target, before)?;
        return Ok(Outcome::Completed(result));
    }
    // An expanded coefficient has the digits its first grant admitted; a
    // reduced one is counted, for the retention's size gate alone.
    let digits = if target_scale >= input_scale {
        input_digits
            .checked_add(expansion)
            .ok_or_else(|| crate::V2Funded::Accounting(DecimalV2Error::SizeOverflow))?
    } else {
        decimal_census(&rounded, cursor, &mut pending_for, before)?
    };
    let result = decimal_retain_placed(
        rounded,
        loss,
        target,
        expansion,
        digits,
        cursor,
        &mut pending_for,
        before,
    )?;
    Ok(Outcome::Completed(result))
}

/// Whether `value` is a member of `ty`, on the caller's cursor and without
/// retaining anything: no intermediate and no result consumes a result unit,
/// because the owner retains its own value.
///
/// Membership is QSpec-FR-140's, over the normalized pair `(c, s)`: with
/// `s* = max(s, smin)`, the value is a member exactly when `s* <= smax` and
/// `lo <= c × 10^(s* - s) <= hi`. A scale above `smax` answers `false` after
/// the cancellation poll and before any grant. Otherwise the first grant
/// admits the lift's sizes, `ScaleExpansion = s* - s`, `IntegerBits =
/// sbits(c, s* - s)`, `DecimalDigits = sdigits(c, s* - s)` and one value
/// occurrence, before any power of ten exists; a lift of zero or by no shift
/// forms none. The coefficient's own digit census precedes that gate and
/// forms no power. The comparison with the lower bound then the upper bound
/// follows, and a value below the lower bound does not reach the upper one.
///
/// The cursor may be pending at any event kind. Every grant of the provider
/// seams used here (census, power of ten, multiply, order) is recorded at the
/// pending ordinal and locus, and `pending_for(n)` names the owner's event at
/// ordinal `n` that follows each grant; only its ordinal is checked. The
/// grants are data dependent, so the owner reads the ordinal it continues
/// from at the cursor after the call.
#[doc(hidden)]
#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-7")]
#[allow(clippy::result_large_err)]
pub fn decimal_type_contains_v2_with_funding<E>(
    ty: &DecimalType,
    value: &Decimal,
    cursor: &mut Cursor<'_>,
    mut pending_for: impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<bool, crate::V2Funded<E, DecimalV2Error>> {
    decimal_poll(cursor)?;
    let normalized = value.normalized();
    let coefficient = normalized.coefficient();
    let scale = normalized.scale().max(ty.min_scale);
    if scale > ty.max_scale {
        return Ok(false);
    }
    let shift = u64::from(scale - normalized.scale());

    let digits = decimal_census(coefficient, cursor, &mut pending_for, before)?;
    let sizes = decimal_scaled_sizes(coefficient, digits, shift, cursor, before)?;
    decimal_grant(cursor, &mut pending_for, 0, sizes)?;
    let lifted = if shift == 0 || coefficient.is_zero() {
        None
    } else {
        Some(decimal_scale_up(
            coefficient,
            shift,
            cursor,
            &mut pending_for,
            before,
        )?)
    };
    let member = lifted.as_ref().unwrap_or(coefficient);

    let lower = crate::OrderedOperands::Integers(member, ty.lower());
    if decimal_order_v2(lower, cursor, &mut pending_for, before)?.is_lt() {
        return Ok(false);
    }
    let upper = crate::OrderedOperands::Integers(member, ty.upper());
    Ok(!decimal_order_v2(upper, cursor, &mut pending_for, before)?.is_gt())
}

/// An integer placed by a scale-zero target and admitted by its membership,
/// with the loss of a rounding step. Nothing is retained: the owner admits the
/// integer into its own domain and retains it once.
#[doc(hidden)]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IntegerPlacement {
    coefficient: Integer,
    loss: Option<DecimalLoss>,
}

impl IntegerPlacement {
    /// The placed integer.
    pub fn coefficient(&self) -> &Integer {
        &self.coefficient
    }

    /// The loss record when a rounding step occurred.
    pub fn loss(&self) -> Option<&DecimalLoss> {
        self.loss.as_ref()
    }

    /// The placed integer and loss record, moved out without a copy.
    pub fn into_parts(self) -> (Integer, Option<DecimalLoss>) {
        (self.coefficient, self.loss)
    }
}

/// Which size gate the first grant of a rational placement makes.
#[derive(Clone, Copy, Eq, PartialEq)]
enum PlacementGate {
    /// A Decimal of the target's scale: `ScaleExpansion = T`, `IntegerBits =
    /// sbits(n, T)`, `DecimalDigits = sdigits(n, T)` and one value occurrence,
    /// the sizes of `n × 10^T`, after the census of `n`.
    Decimal,
    /// A scale-zero integer: `IntegerBits = bits(n)` and one value occurrence.
    /// There is no scale to expand, and no digit count, because the result is
    /// not a Decimal.
    Integer,
}

/// A coefficient placed at the target's scale and admitted by its membership.
struct PlacedRational {
    coefficient: Integer,
    loss: Option<DecimalLoss>,
    /// The `DecimalDigits` amount the first grant admitted.
    digits: u64,
}

/// Place the rational `value` at the target's scale `T = smax` and admit it by
/// the target's membership, on the caller's cursor and without retaining.
///
/// 1. After a cancellation poll, the grid test of the placement: the
///    denominator is copied and at most `T + 1` factors of two and, unless
///    those exceed `T`, of five are divided out, which forms no power of ten.
///    A value is on the grid when nothing else remains and neither count
///    exceeds `T`; for `T = 0` only an integer is, and a strict-`exact` target
///    refuses any other without factoring. A value off the grid under strict
///    `exact` is refused `InexactDecimal` after that decision alone; a rounding
///    completes the counts, which its loss needs.
/// 2. The one size gate of the materialization, on its first grant and before
///    any power of ten exists ([`PlacementGate`]).
/// 3. The coefficient: on the grid `n × 2^(k - a) × 5^(k - b)` at the needed
///    scale `k = max(a, b)` and then `× 10^(T - k)`; off the grid the floor of
///    `n × 10^T / d` and its remainder, rounded by the target's mode, with the
///    exact value and the rounded coefficient as the loss.
/// 4. QSpec-FR-140 membership at `s* = max(s, smin)`, else `DecimalOutOfDomain`.
#[allow(clippy::result_large_err)]
fn decimal_place_rational<E>(
    target: &DecimalType,
    value: &Rational,
    gate: PlacementGate,
    cursor: &mut Cursor<'_>,
    pending_for: &mut impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Result<PlacedRational, Refusal>, crate::V2Funded<E, DecimalV2Error>> {
    let numerator = value.numerator();
    let denominator = value.denominator();
    let scale = u64::from(target.max_scale);
    let whole = denominator == &Integer::one();
    let strict = target.rounding == RoundingMode::Exact;

    decimal_poll(cursor)?;
    if !whole && strict && scale == 0 {
        return decimal_inexact_refusal(target, cursor, before).map(Err);
    }
    let grid = decimal_grid_factors(denominator, scale, cursor, pending_for, before)?;
    let on_grid = grid.on_grid(scale).is_some();
    if !on_grid && strict {
        return decimal_inexact_refusal(target, cursor, before).map(Err);
    }
    let factors = decimal_complete_factors(grid, scale, cursor, pending_for, before)?;

    let sizes = match gate {
        PlacementGate::Decimal => {
            let digits = decimal_census(numerator, cursor, pending_for, before)?;
            decimal_scaled_sizes(numerator, digits, scale, cursor, before)?
        }
        PlacementGate::Integer => decimal_integer_sizes(numerator, cursor, before)?,
    };
    let admitted_digits = sizes
        .iter()
        .find(|size| size.kind == LimitKind::DecimalDigits)
        .map_or(0, |size| size.amount);
    decimal_grant(cursor, pending_for, 0, sizes)?;

    let (coefficient, loss) = if on_grid {
        let coefficient = if numerator.is_zero() {
            decimal_copy(numerator, cursor, pending_for, before)?
        } else {
            let needed = factors.twos.max(factors.fives);
            let exact = decimal_grid_coefficient(
                numerator,
                factors.twos,
                factors.fives,
                cursor,
                pending_for,
                before,
            )?;
            if scale > needed {
                let exact = exact.as_ref().unwrap_or(numerator);
                decimal_scale_up(exact, scale - needed, cursor, pending_for, before)?
            } else if let Some(exact) = exact {
                exact
            } else {
                decimal_copy(numerator, cursor, pending_for, before)?
            }
        };
        (coefficient, None)
    } else {
        decimal_round_rational(target, value, factors, cursor, pending_for, before)?
    };

    if let Some(refusal) =
        decimal_domain_refusal(&coefficient, target, cursor, pending_for, before)?
    {
        return Ok(Err(refusal));
    }
    Ok(Ok(PlacedRational {
        coefficient,
        loss,
        digits: admitted_digits,
    }))
}

/// The rounded coefficient of a value off the grid and its loss: the floor and
/// remainder of `n × 10^T / d`, the choice of the target's mode, and the exact
/// value `n / (rest × 2^a × 5^b)` the placement already factored.
#[allow(clippy::result_large_err)]
fn decimal_round_rational<E>(
    target: &DecimalType,
    value: &Rational,
    factors: DenominatorFactors,
    cursor: &mut Cursor<'_>,
    pending_for: &mut impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<(Integer, Option<DecimalLoss>), crate::V2Funded<E, DecimalV2Error>> {
    let numerator = value.numerator();
    let denominator = value.denominator();
    let scale = u64::from(target.max_scale);

    let scaled = if scale == 0 {
        None
    } else {
        Some(decimal_scale_up(
            numerator,
            scale,
            cursor,
            pending_for,
            before,
        )?)
    };
    let units = scaled.as_ref().unwrap_or(numerator);
    let (mut rounded, remainder) = decimal_divide_pair(
        crate::division::DivisionProfile::Floor,
        units,
        denominator,
        cursor,
        pending_for,
        before,
    )?;
    let against_half = if matches!(
        target.rounding,
        RoundingMode::NearestEven | RoundingMode::NearestAway
    ) {
        let twice = decimal_arithmetic_v2(
            crate::IntegerArithmetic::Multiply(&remainder, &Integer::from(2_i64)),
            cursor,
            pending_for,
            before,
        )?;
        decimal_order_v2(
            crate::OrderedOperands::Integers(&twice, denominator),
            cursor,
            pending_for,
            before,
        )?
    } else {
        Ordering::Less
    };
    let ceiling = decimal_rounds_up(
        target.rounding,
        numerator.is_negative(),
        against_half,
        || rounded.is_even(),
    );
    if ceiling {
        rounded = decimal_arithmetic_v2(
            crate::IntegerArithmetic::Add(&rounded, &Integer::one()),
            cursor,
            pending_for,
            before,
        )?;
    }
    let exact = ExactLossValue {
        numerator: decimal_copy(numerator, cursor, pending_for, before)?,
        cofactor: factors.rest,
        twos: factors.twos,
        fives: factors.fives,
    };
    let rounded_copy = decimal_copy(&rounded, cursor, pending_for, before)?;
    let loss = DecimalLoss {
        exact,
        rounded: DecimalRepresentation::new(rounded_copy, target.max_scale),
        mode: target.rounding,
    };
    Ok((rounded, Some(loss)))
}

/// The denominator of a rational with its factors of two and five divided out:
/// `d = rest × 2^twos × 5^fives`.
struct DenominatorFactors {
    rest: Integer,
    twos: u64,
    fives: u64,
}

/// The factors of two and five of a denominator, each counted up to `smax + 1`:
/// enough to decide whether the value is on the grid of a target with scale
/// `smax`, and no more. The fives are not counted once the twos exceed `smax`.
struct GridFactors {
    rest: Integer,
    twos: u64,
    fives: Option<u64>,
}

impl GridFactors {
    /// The exponents `(a, b)` of a denominator `2^a 5^b` with both at most
    /// `max_scale`, or `None` when the value is off the grid.
    fn on_grid(&self, max_scale: u64) -> Option<(u64, u64)> {
        let fives = self.fives?;
        (self.twos <= max_scale && fives <= max_scale && self.rest == Integer::one())
            .then_some((self.twos, fives))
    }
}

/// Decide the grid question of a denominator on the cursor with the
/// provider's own division schedules and no power of ten: copy it, divide out
/// at most `smax + 1` factors of two and, unless those exceed `smax`, of five.
/// A denominator of one has none and is not copied. This is the one grid test
/// of the grid predicate and of placement.
#[allow(clippy::result_large_err)]
fn decimal_grid_factors<E>(
    denominator: &Integer,
    max_scale: u64,
    cursor: &mut Cursor<'_>,
    pending_for: &mut impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<GridFactors, crate::V2Funded<E, DecimalV2Error>> {
    if denominator == &Integer::one() {
        return Ok(GridFactors {
            rest: Integer::one(),
            twos: 0,
            fives: Some(0),
        });
    }
    let limit = max_scale + 1;
    let copy = decimal_copy(denominator, cursor, pending_for, before)?;
    let (rest, twos) = split_decimal_factor(copy, 2, limit, cursor, pending_for, before)?;
    if twos > max_scale {
        return Ok(GridFactors {
            rest,
            twos,
            fives: None,
        });
    }
    let (rest, fives) = split_decimal_factor(rest, 5, limit, cursor, pending_for, before)?;
    Ok(GridFactors {
        rest,
        twos,
        fives: Some(fives),
    })
}

/// The complete factors `d = rest × 2^twos × 5^fives` of a denominator whose
/// grid test is `grid`, as the loss of a rounding needs them. A count below
/// `smax + 1` is already complete; one that reached it, or the fives not yet
/// started, continue from the rest, and a rest of one needs no division.
#[allow(clippy::result_large_err)]
fn decimal_complete_factors<E>(
    grid: GridFactors,
    max_scale: u64,
    cursor: &mut Cursor<'_>,
    pending_for: &mut impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<DenominatorFactors, crate::V2Funded<E, DecimalV2Error>> {
    let GridFactors {
        mut rest,
        mut twos,
        fives,
    } = grid;
    let one = Integer::one();
    let overflow = || crate::V2Funded::Accounting(DecimalV2Error::SizeOverflow);
    let fives = match fives {
        // The twos stopped at the cap, so more may follow and no five was split.
        None => {
            if rest != one {
                let (next, more) =
                    split_decimal_factor(rest, 2, u64::MAX, cursor, pending_for, before)?;
                rest = next;
                twos = twos.checked_add(more).ok_or_else(overflow)?;
            }
            if rest == one {
                0
            } else {
                let (next, count) =
                    split_decimal_factor(rest, 5, u64::MAX, cursor, pending_for, before)?;
                rest = next;
                count
            }
        }
        Some(count) if count > max_scale && rest != one => {
            let (next, more) =
                split_decimal_factor(rest, 5, u64::MAX, cursor, pending_for, before)?;
            rest = next;
            count.checked_add(more).ok_or_else(overflow)?
        }
        Some(count) => count,
    };
    Ok(DenominatorFactors { rest, twos, fives })
}

/// The sizes of a scale-zero integer coefficient: `IntegerBits = bits(c)` and
/// one value occurrence.
#[allow(clippy::result_large_err)]
fn decimal_integer_sizes<E>(
    coefficient: &Integer,
    cursor: &mut Cursor<'_>,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<alloc::vec::Vec<SizeIncrement>, crate::V2Funded<E, DecimalV2Error>> {
    decimal_poll(cursor)?;
    let bits =
        sbits_funded(coefficient, 0, &mut Funding::new(before)).map_err(decimal_funding_failure)?;
    Ok(alloc::vec![
        SizeIncrement {
            kind: LimitKind::IntegerBits,
            amount: size_amount(&bits),
        },
        SizeIncrement {
            kind: LimitKind::ValueOccurrences,
            amount: 1,
        },
    ])
}

/// Convert a Rational into a Decimal of the target's scale `smax`, retained as
/// `(v × 10^smax, smax)`, with the rounding, loss and membership of the
/// target, on the caller's cursor: placement, materialization, domain
/// admission and retention as one chain with exact ordinals.
///
/// The value is placed exactly when its denominator is `2^a 5^b` with both
/// exponents at most `smax`; otherwise it is rounded by the target's mode and
/// the result carries the loss, and strict `exact` refuses `InexactDecimal`
/// before anything is sized. A placed coefficient outside the target's
/// QSpec-FR-140 membership is refused `DecimalOutOfDomain`. Both refusals
/// carry a copy of the target made on the caller's channel.
///
/// Events, in order, each a grant at the pending ordinal and locus (only the
/// ordinal is checked; the kind and phase come from the provider seam that
/// makes it): the denominator's copy and factor divisions (none for an integer
/// value); the census of the numerator; the one size gate of the
/// materialization, `ScaleExpansion = smax`, `IntegerBits = sbits(n, smax)`,
/// `DecimalDigits = sdigits(n, smax)` and one value occurrence, before any
/// power of ten exists; the coefficient's provider events; the loss copies;
/// the membership events; and the one `ResultRetention` grant, `R = 1`, whose
/// sizes are the coefficient's own bits and the admitted digits, after which
/// the Decimal is built on the caller's channel. A refusal or any stop before
/// that grant retains nothing; a refusal's target copy is shown to `before`
/// after the last grant.
///
/// The first event is at the ordinal the cursor is pending at on entry; the
/// grants are data dependent, so the owner reads the ordinal it continues from
/// at the cursor after the call: one past the retention grant of a completed
/// value, one past the last grant otherwise. `pending_for(n)` is asked for the
/// owner's event at each ordinal `n` that follows a grant, and the last
/// answer is the one the cursor is left pending at.
#[doc(hidden)]
#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-7")]
#[allow(clippy::result_large_err)]
pub fn rational_to_decimal_v2_with_funding<E>(
    ty: &DecimalType,
    value: &Rational,
    cursor: &mut Cursor<'_>,
    pending_for: impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Outcome<DecimalResult>, crate::V2Funded<E, DecimalV2Error>> {
    rational_to_decimal_with(ty, value, true, cursor, pending_for, before)
}

/// [`rational_to_decimal_v2_with_funding`] without its retention, for an owner
/// that retains once for a larger value: the same placement, refusals,
/// ordinals and first size gate, and then the end of the chain at the last
/// grant of the membership with no `ResultRetention` and no result unit, `R =
/// 0`. The Decimal is built after that grant on the caller's channel, its
/// allocation shown to `before`, and a stop there leaves every grant paid.
///
/// The retaining route's final grant re-gates the coefficient's actual bits
/// beside the digits and scale the first grant admitted; those amounts never
/// exceed the first gate's (`sbits(n, smax)`, `sdigits(n, smax)`), which stays
/// the one bound on every coefficient this route forms and builds, so nothing
/// is charged in its place. The owner reads the ordinal it continues from at
/// the cursor after the call: one past the last grant of the membership (the
/// retaining route's retention grant ordinal), and for a refusal one past the
/// last grant, as there.
#[doc(hidden)]
#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-7")]
#[allow(clippy::result_large_err)]
pub fn rational_to_decimal_unretained_v2_with_funding<E>(
    ty: &DecimalType,
    value: &Rational,
    cursor: &mut Cursor<'_>,
    pending_for: impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Outcome<DecimalResult>, crate::V2Funded<E, DecimalV2Error>> {
    rational_to_decimal_with(ty, value, false, cursor, pending_for, before)
}

/// The chain of both Decimal entries: placement, refusals and membership, then
/// the one retention grant when `retain`, then the build.
#[allow(clippy::result_large_err)]
fn rational_to_decimal_with<E>(
    ty: &DecimalType,
    value: &Rational,
    retain: bool,
    cursor: &mut Cursor<'_>,
    mut pending_for: impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Outcome<DecimalResult>, crate::V2Funded<E, DecimalV2Error>> {
    let placed = decimal_place_rational(
        ty,
        value,
        PlacementGate::Decimal,
        cursor,
        &mut pending_for,
        before,
    )?;
    let placed = match placed {
        Ok(placed) => placed,
        Err(refusal) => return Ok(Outcome::Refused(refusal)),
    };
    let result = if retain {
        decimal_retain_placed(
            placed.coefficient,
            placed.loss,
            ty,
            u64::from(ty.max_scale),
            placed.digits,
            cursor,
            &mut pending_for,
            before,
        )?
    } else {
        decimal_build_placed(placed.coefficient, placed.loss, ty, before)?
    };
    Ok(Outcome::Completed(result))
}

/// Place a Rational at the scale-zero target of an integer domain, on the
/// caller's cursor and without retaining: the rounded or exact integer, its
/// loss, and the target's membership, which for scale zero is the closed
/// interval `lo..=hi`.
///
/// This is [`rational_to_decimal_v2_with_funding`] for `smax = 0` with the
/// gate of an integer: the one size grant is `IntegerBits = bits(n)` and one
/// value occurrence, with no census and no `DecimalDigits`, because the result
/// is not a Decimal; and the chain ends at the last grant of the membership
/// with no `ResultRetention`, because the owner admits the integer into its
/// own domain and retains it once. A target whose `smax` is not zero is
/// refused `CheckedInvariant { ExpectedIntegerPlacement }` after the
/// cancellation poll and before any grant. Strict `exact` refuses a
/// non-integer `InexactDecimal` before factoring or any grant but the poll.
///
/// The owner reads the ordinal it continues from at the cursor after the call.
#[doc(hidden)]
#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-7")]
#[allow(clippy::result_large_err)]
pub fn rational_to_integer_v2_with_funding<E>(
    ty: &DecimalType,
    value: &Rational,
    cursor: &mut Cursor<'_>,
    mut pending_for: impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Outcome<IntegerPlacement>, crate::V2Funded<E, DecimalV2Error>> {
    if ty.max_scale != 0 {
        decimal_poll(cursor)?;
        return Ok(Outcome::Refused(Refusal::CheckedInvariant {
            cause: crate::CheckedInvariantCause::ExpectedIntegerPlacement,
        }));
    }
    let placed = decimal_place_rational(
        ty,
        value,
        PlacementGate::Integer,
        cursor,
        &mut pending_for,
        before,
    )?;
    Ok(match placed {
        Ok(placed) => Outcome::Completed(IntegerPlacement {
            coefficient: placed.coefficient,
            loss: placed.loss,
        }),
        Err(refusal) => Outcome::Refused(refusal),
    })
}

/// The rounding step's choice between the floor and the ceiling of a
/// discarded fraction. `against_half` orders the fraction against one half and
/// `floor_is_even` is read only for a nearest-even tie; the exact mode never
/// reaches a choice.
fn decimal_rounds_up(
    rounding: RoundingMode,
    negative: bool,
    against_half: Ordering,
    floor_is_even: impl FnOnce() -> bool,
) -> bool {
    match rounding {
        RoundingMode::Exact => unreachable!("exact rounding refuses before a choice"),
        RoundingMode::TowardZero => negative,
        RoundingMode::TowardPositive => true,
        RoundingMode::TowardNegative => false,
        RoundingMode::NearestEven | RoundingMode::NearestAway => match against_half {
            Ordering::Less => false,
            Ordering::Greater => true,
            Ordering::Equal if rounding == RoundingMode::NearestEven => !floor_is_even(),
            Ordering::Equal => !negative,
        },
    }
}

/// A refusal whose target copy runs on the caller's one channel: every native
/// request of the copy is shown to `before` after a cancellation poll, in
/// execution order, so a cancellation raised during one request stops before
/// the next and a caller refusal is returned unchanged.
#[allow(clippy::result_large_err)]
fn decimal_refusal<E>(
    target: &DecimalType,
    build: for<'a> fn(
        &DecimalType,
        &mut Funding<'a, ()>,
    ) -> Result<Refusal, crate::ValueFundingError<()>>,
    cursor: &mut Cursor<'_>,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Refusal, crate::V2Funded<E, DecimalV2Error>> {
    let mut stopped = None;
    let built = {
        let mut policy = |request: crate::ValueFundingRequest| {
            if let Err(error) = decimal_poll::<E>(cursor) {
                stopped = Some(error);
                return Err(());
            }
            before(request).map_err(|error| {
                stopped = Some(crate::V2Funded::Funding(error));
            })
        };
        build(target, &mut Funding::new(&mut policy))
    };
    built.map_err(|error| match error {
        crate::ValueFundingError::Policy(()) => {
            stopped.expect("a refused native request records why")
        }
        crate::ValueFundingError::Allocation { requested } => crate::V2Funded::Accounting(
            DecimalV2Error::Physical(crate::ValueFundingError::Allocation { requested }),
        ),
        crate::ValueFundingError::Capacity { requested } => crate::V2Funded::Accounting(
            DecimalV2Error::Physical(crate::ValueFundingError::Capacity { requested }),
        ),
    })
}

/// The strict-`exact` refusal of `target`, its copy funded as [`decimal_refusal`].
#[allow(clippy::result_large_err)]
fn decimal_inexact_refusal<E>(
    target: &DecimalType,
    cursor: &mut Cursor<'_>,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Refusal, crate::V2Funded<E, DecimalV2Error>> {
    decimal_refusal(target, DecimalType::inexact_funded, cursor, before)
}

/// The out-of-domain refusal of `target`, its copy funded as [`decimal_refusal`].
#[allow(clippy::result_large_err)]
fn decimal_outside_refusal<E>(
    target: &DecimalType,
    cursor: &mut Cursor<'_>,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Refusal, crate::V2Funded<E, DecimalV2Error>> {
    decimal_refusal(target, DecimalType::out_of_domain_funded, cursor, before)
}

/// QSpec-FR-140 membership of `placed`, a coefficient at the target's scale
/// `smax`: the coefficient is compared at `s* = max(s, smin)` of its
/// normalized pair, with the lower bound and then, only if that holds, the
/// upper bound. `Some` is the out-of-domain refusal.
#[allow(clippy::result_large_err)]
fn decimal_domain_refusal<E>(
    placed: &Integer,
    target: &DecimalType,
    cursor: &mut Cursor<'_>,
    pending_for: &mut impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Option<Refusal>, crate::V2Funded<E, DecimalV2Error>> {
    let lifted = decimal_membership_coefficient(placed, target, cursor, pending_for, before)?;
    let member = lifted.as_ref().unwrap_or(placed);
    let lower = crate::OrderedOperands::Integers(member, target.lower());
    if decimal_order_v2(lower, cursor, pending_for, before)?.is_lt() {
        return decimal_outside_refusal(target, cursor, before).map(Some);
    }
    let upper = crate::OrderedOperands::Integers(member, target.upper());
    if decimal_order_v2(upper, cursor, pending_for, before)?.is_gt() {
        return decimal_outside_refusal(target, cursor, before).map(Some);
    }
    Ok(None)
}

/// The one retention of a placed Decimal: a final grant with one result unit
/// and the sizes of the coefficient, and then the value built on the caller's
/// channel, after the unit is committed. `expansion` and `digits` are the
/// amounts the first grant of the route admitted.
#[allow(clippy::result_large_err)]
fn decimal_retain_placed<E>(
    coefficient: Integer,
    loss: Option<DecimalLoss>,
    target: &DecimalType,
    expansion: u64,
    digits: u64,
    cursor: &mut Cursor<'_>,
    pending_for: &mut impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<DecimalResult, crate::V2Funded<E, DecimalV2Error>> {
    decimal_grant(
        cursor,
        pending_for,
        1,
        alloc::vec![
            SizeIncrement {
                kind: LimitKind::ScaleExpansion,
                amount: expansion,
            },
            SizeIncrement {
                kind: LimitKind::IntegerBits,
                amount: coefficient.magnitude_bits(),
            },
            SizeIncrement {
                kind: LimitKind::DecimalDigits,
                amount: digits,
            },
            SizeIncrement {
                kind: LimitKind::ValueOccurrences,
                amount: 1,
            },
        ],
    )?;
    decimal_build_placed(coefficient, loss, target, before)
}

/// The Decimal `(c, smax)` of a placed coefficient, built on the caller's
/// channel: its allocation is shown to `before` and nothing is granted.
#[allow(clippy::result_large_err)]
fn decimal_build_placed<E>(
    coefficient: Integer,
    loss: Option<DecimalLoss>,
    target: &DecimalType,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<DecimalResult, crate::V2Funded<E, DecimalV2Error>> {
    let representation = DecimalRepresentation::new(coefficient, target.max_scale);
    let value = Decimal::from_representation_funded(representation, &mut Funding::new(before))
        .map_err(decimal_funding_failure)?;
    Ok(DecimalResult { value, loss })
}

/// `n × 2^(k - twos) × 5^(k - fives)` for the numerator `n` of a value on the
/// decimal grid whose denominator has `twos` factors of two and `fives` of
/// five, with `k = max(twos, fives)`: the exact coefficient of `n/d` at scale
/// `k`, since `n/d = n × 2^(k - twos) × 5^(k - fives) × 10^-k` and one exponent
/// is zero. `None` is `n` itself. The caller admitted the sizes.
#[allow(clippy::result_large_err)]
fn decimal_grid_coefficient<E>(
    numerator: &Integer,
    twos: u64,
    fives: u64,
    cursor: &mut Cursor<'_>,
    pending_for: &mut impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Option<Integer>, crate::V2Funded<E, DecimalV2Error>> {
    let scale = twos.max(fives);
    let (base, exponent) = if twos < scale {
        (2_i64, scale - twos)
    } else {
        (5_i64, scale - fives)
    };
    if exponent == 0 {
        return Ok(None);
    }
    let factor = crate::evaluate_integer_pow_unretained_v2_with_funding(
        &Integer::from(base),
        &Integer::from(exponent),
        None,
        cursor,
        &mut *pending_for,
        before,
    )
    .map_err(decimal_seam(DecimalV2Error::IntegerPower))?;
    decimal_arithmetic_v2(
        crate::IntegerArithmetic::Multiply(numerator, &factor),
        cursor,
        pending_for,
        before,
    )
    .map(Some)
}

/// The part of an exact quotient that a rounding step discards.
enum Discarded {
    /// The quotient is an integer.
    Nothing,
    /// The quotient has a fraction. `against_half` orders it against one half;
    /// only the nearest modes read it, and no other mode computes it.
    Fraction { against_half: Ordering },
}

/// `coefficient × 10^shift` on the cursor, whose sizes the caller admitted.
#[allow(clippy::result_large_err)]
fn decimal_scale_up<E>(
    coefficient: &Integer,
    shift: u64,
    cursor: &mut Cursor<'_>,
    pending_for: &mut impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Integer, crate::V2Funded<E, DecimalV2Error>> {
    if shift == 0 {
        return decimal_copy(coefficient, cursor, pending_for, before);
    }
    let power = decimal_pow10(shift, cursor, pending_for, before)?;
    decimal_arithmetic_v2(
        crate::IntegerArithmetic::Multiply(coefficient, &power),
        cursor,
        pending_for,
        before,
    )
}

/// `floor(coefficient / 10^shift)` and what the floor discards.
///
/// A power of ten is formed only when `shift <= digits(coefficient)`, where it
/// is at most ten times the coefficient. Otherwise `0 < |c| < 10^(shift - 1)`
/// and the quotient is a fraction inside `(-1/10, 1/10)`: the floor is `0` or
/// `-1` and the discarded fraction is below one half for a positive value and
/// above it for a negative one, which every rounding mode resolves the same
/// way as the exact quotient.
#[allow(clippy::result_large_err)]
fn decimal_scale_down<E>(
    coefficient: &Integer,
    digits: u64,
    shift: u64,
    rounding: RoundingMode,
    cursor: &mut Cursor<'_>,
    pending_for: &mut impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<(Integer, Discarded), crate::V2Funded<E, DecimalV2Error>> {
    if coefficient.is_zero() {
        return Ok((Integer::zero(), Discarded::Nothing));
    }
    if shift > digits {
        let negative = coefficient.is_negative();
        let floor = if negative {
            Integer::from(-1_i64)
        } else {
            Integer::zero()
        };
        let against_half = if negative {
            Ordering::Greater
        } else {
            Ordering::Less
        };
        return Ok((floor, Discarded::Fraction { against_half }));
    }
    let power = decimal_pow10(shift, cursor, pending_for, before)?;
    let (quotient, remainder) = decimal_divide_pair(
        crate::division::DivisionProfile::Floor,
        coefficient,
        &power,
        cursor,
        pending_for,
        before,
    )?;
    if remainder.is_zero() {
        return Ok((quotient, Discarded::Nothing));
    }
    let against_half = if matches!(
        rounding,
        RoundingMode::NearestEven | RoundingMode::NearestAway
    ) {
        let twice = decimal_arithmetic_v2(
            crate::IntegerArithmetic::Multiply(&remainder, &Integer::from(2_i64)),
            cursor,
            pending_for,
            before,
        )?;
        decimal_order_v2(
            crate::OrderedOperands::Integers(&twice, &power),
            cursor,
            pending_for,
            before,
        )?
    } else {
        Ordering::Less
    };
    Ok((quotient, Discarded::Fraction { against_half }))
}

/// Name the external continuation after `grants` events from the current
/// cursor position. Each admitted event consumes the current pending ordinal.
#[allow(clippy::result_large_err)]
fn decimal_pending_after_grants(
    cursor: &Cursor<'_>,
    grants: u64,
    pending_for: &mut impl FnMut(u64) -> EventDescriptor,
) -> Result<EventDescriptor, DecimalV2Error> {
    let ordinal = cursor
        .pending()
        .stream_ordinal
        .checked_add(grants)
        .ok_or(DecimalV2Error::SizeOverflow)?;
    Ok(pending_for(ordinal))
}

#[allow(clippy::result_large_err)]
fn decimal_pending_after(
    cursor: &Cursor<'_>,
    pending_for: &mut impl FnMut(u64) -> EventDescriptor,
) -> Result<EventDescriptor, DecimalV2Error> {
    decimal_pending_after_grants(cursor, 1, pending_for)
}

/// The `u64` of a size amount, saturating.
fn size_amount(amount: &Integer) -> u64 {
    amount.to_u64().unwrap_or(u64::MAX)
}

/// Lift the failure of a provider seam into the Decimal failure.
fn decimal_seam<E, X>(
    wrap: fn(X) -> DecimalV2Error,
) -> impl FnOnce(crate::V2Funded<E, X>) -> crate::V2Funded<E, DecimalV2Error> {
    move |error| match error {
        crate::V2Funded::Funding(error) => crate::V2Funded::Funding(error),
        crate::V2Funded::Accounting(error) => crate::V2Funded::Accounting(wrap(error)),
    }
}

/// One grant at the pending ordinal: `sizes`, no work, and `results` result
/// units. It ends at the next ordinal.
#[allow(clippy::result_large_err)]
fn decimal_grant<E>(
    cursor: &mut Cursor<'_>,
    pending_for: &mut impl FnMut(u64) -> EventDescriptor,
    results: u64,
    sizes: alloc::vec::Vec<SizeIncrement>,
) -> Result<(), crate::V2Funded<E, DecimalV2Error>> {
    let next_pending =
        decimal_pending_after(cursor, pending_for).map_err(crate::V2Funded::Accounting)?;
    let token = match cursor.preflight(GrantRequest {
        event: cursor.pending().clone(),
        next_pending,
        work: 0,
        results,
        projection: 0,
        sizes,
    }) {
        PreflightOutcome::Ready(token) => token,
        PreflightOutcome::Stopped(stop) => {
            return Err(crate::V2Funded::Accounting(DecimalV2Error::Preflight(stop)))
        }
    };
    match cursor.commit(token) {
        AdmissionResult::Granted(_) => Ok(()),
        stopped => Err(crate::V2Funded::Accounting(DecimalV2Error::Admission(
            stopped,
        ))),
    }
}

/// Stop on a cancelled cursor before the next native request is shown.
#[allow(clippy::result_large_err)]
fn decimal_poll<E>(cursor: &mut Cursor<'_>) -> Result<(), crate::V2Funded<E, DecimalV2Error>> {
    match cursor.observe_cancellation() {
        None => Ok(()),
        Some(record) => Err(crate::V2Funded::Accounting(DecimalV2Error::Preflight(
            PreflightStop::Cancelled(CancellationStatus {
                policy: record.policy,
                cause: record.cause,
                paid: record.paid,
            }),
        ))),
    }
}

/// The sizes of `coefficient × 10^shift`, known before any power exists:
/// `ScaleExpansion = shift`, `IntegerBits = sbits(c, shift)`, and
/// `DecimalDigits = sdigits(c, shift)`, which is the census count plus the
/// shift, with one value occurrence.
#[allow(clippy::result_large_err)]
fn decimal_scaled_sizes<E>(
    coefficient: &Integer,
    digits: u64,
    shift: u64,
    cursor: &mut Cursor<'_>,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<alloc::vec::Vec<SizeIncrement>, crate::V2Funded<E, DecimalV2Error>> {
    decimal_poll(cursor)?;
    let bits = sbits_funded(coefficient, shift, &mut Funding::new(before))
        .map_err(decimal_funding_failure)?;
    let digits = digits
        .checked_add(shift)
        .ok_or_else(|| crate::V2Funded::Accounting(DecimalV2Error::SizeOverflow))?;
    Ok(alloc::vec![
        SizeIncrement {
            kind: LimitKind::ScaleExpansion,
            amount: shift,
        },
        SizeIncrement {
            kind: LimitKind::IntegerBits,
            amount: size_amount(&bits),
        },
        SizeIncrement {
            kind: LimitKind::DecimalDigits,
            amount: digits,
        },
        SizeIncrement {
            kind: LimitKind::ValueOccurrences,
            amount: 1,
        },
    ])
}

/// The decimal digit count of `value` on the cursor.
#[allow(clippy::result_large_err)]
fn decimal_census<E>(
    value: &Integer,
    cursor: &mut Cursor<'_>,
    pending_for: &mut impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<u64, crate::V2Funded<E, DecimalV2Error>> {
    crate::integer_decimal_digits_v2_with_funding(value, cursor, pending_for, before)
        .map_err(decimal_seam(DecimalV2Error::IntegerSeam))
}

/// An exact copy of `value` on the cursor.
#[allow(clippy::result_large_err)]
fn decimal_copy<E>(
    value: &Integer,
    cursor: &mut Cursor<'_>,
    pending_for: &mut impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Integer, crate::V2Funded<E, DecimalV2Error>> {
    crate::reserve_integer_copy_v2_with_funding(value, cursor, pending_for, before)
        .map_err(decimal_seam(DecimalV2Error::IntegerSeam))
}

/// `10^exponent` on the cursor, with the provider's own schedule.
#[allow(clippy::result_large_err)]
fn decimal_pow10<E>(
    exponent: u64,
    cursor: &mut Cursor<'_>,
    pending_for: &mut impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Integer, crate::V2Funded<E, DecimalV2Error>> {
    crate::evaluate_integer_pow10_unretained_v2_with_funding(
        exponent,
        None,
        cursor,
        pending_for,
        before,
    )
    .map_err(decimal_seam(DecimalV2Error::IntegerPower))
}

/// Compare `value × 10^shift` with `bound` on the cursor without forming the
/// product unless the digit counts agree, and then no larger than `bound`.
/// `digits` caches the census of `value` across both bounds.
#[allow(clippy::result_large_err)]
fn decimal_compare_shifted<E>(
    value: &Integer,
    shift: u64,
    bound: &Integer,
    digits: &mut Option<u64>,
    cursor: &mut Cursor<'_>,
    pending_for: &mut impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Ordering, crate::V2Funded<E, DecimalV2Error>> {
    // A positive power of ten leaves the sign alone, so without a shift, and
    // whenever a zero or the signs decide, the plain order is the answer.
    if shift == 0
        || value.is_zero()
        || bound.is_zero()
        || value.is_negative() != bound.is_negative()
    {
        return decimal_order_v2(
            crate::OrderedOperands::Integers(value, bound),
            cursor,
            pending_for,
            before,
        );
    }
    let value_digits = match *digits {
        Some(count) => count,
        None => {
            let count = decimal_census(value, cursor, pending_for, before)?;
            *digits = Some(count);
            count
        }
    };
    let bound_digits = decimal_census(bound, cursor, pending_for, before)?;
    let shifted = value_digits
        .checked_add(shift)
        .ok_or_else(|| crate::V2Funded::Accounting(DecimalV2Error::SizeOverflow))?;
    match shifted.cmp(&bound_digits) {
        Ordering::Equal => {
            let scaled = decimal_scale_up(value, shift, cursor, pending_for, before)?;
            decimal_order_v2(
                crate::OrderedOperands::Integers(&scaled, bound),
                cursor,
                pending_for,
                before,
            )
        }
        magnitude if value.is_negative() => Ok(magnitude.reverse()),
        magnitude => Ok(magnitude),
    }
}

/// The coefficient QSpec-FR-140 membership compares with the bounds, for the
/// value `rounded × 10^-T` of a target with scales `smin..=T`. With the
/// normalized pair `(c, s)` the membership scale is `s* = max(s, smin)` and
/// the coefficient `c × 10^(s* - s)`, which is `rounded` with `T - s*` of its
/// trailing zeros removed. `None` is `rounded` itself.
#[allow(clippy::result_large_err)]
fn decimal_membership_coefficient<E>(
    rounded: &Integer,
    target: &DecimalType,
    cursor: &mut Cursor<'_>,
    pending_for: &mut impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Option<Integer>, crate::V2Funded<E, DecimalV2Error>> {
    let slack = u64::from(target.max_scale - target.min_scale);
    if slack == 0 || rounded.is_zero() {
        return Ok(None);
    }
    let copy = decimal_copy(rounded, cursor, pending_for, before)?;
    let (_, twos) = split_decimal_factor(copy, 2, slack, cursor, pending_for, before)?;
    if twos == 0 {
        return Ok(None);
    }
    let copy = decimal_copy(rounded, cursor, pending_for, before)?;
    let (_, zeros) = split_decimal_factor(copy, 5, twos, cursor, pending_for, before)?;
    if zeros == 0 {
        return Ok(None);
    }
    let power = decimal_pow10(zeros, cursor, pending_for, before)?;
    let (quotient, _) = decimal_divide_pair(
        crate::division::DivisionProfile::Truncating,
        rounded,
        &power,
        cursor,
        pending_for,
        before,
    )?;
    Ok(Some(quotient))
}

#[allow(clippy::result_large_err)]
fn decimal_arithmetic_v2<E>(
    operation: crate::IntegerArithmetic<'_>,
    cursor: &mut Cursor<'_>,
    pending_for: &mut impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Integer, crate::V2Funded<E, DecimalV2Error>> {
    let schedule = crate::integer_arithmetic_unretained_v2_schedule(operation)
        .map_err(|error| crate::V2Funded::Accounting(DecimalV2Error::IntegerArithmetic(error)))?;
    // A bulk operation ends at the pending ordinal plus its work grants; an
    // ordinary one makes a single size grant.
    let grants = schedule.work_grants.max(1);
    let next = decimal_pending_after_grants(cursor, grants, pending_for)
        .map_err(crate::V2Funded::Accounting)?;
    crate::evaluate_integer_arithmetic_unretained_v2_with_funding(
        operation, None, cursor, next, before,
    )
    .map_err(|error| match error {
        crate::V2Funded::Funding(error) => crate::V2Funded::Funding(error),
        crate::V2Funded::Accounting(error) => {
            crate::V2Funded::Accounting(DecimalV2Error::IntegerArithmetic(error))
        }
    })
}

#[allow(clippy::result_large_err)]
fn decimal_order_v2<E>(
    operands: crate::OrderedOperands<'_>,
    cursor: &mut Cursor<'_>,
    pending_for: &mut impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Ordering, crate::V2Funded<E, DecimalV2Error>> {
    let grants = crate::order_numbers_unretained_v2_grants(operands)
        .map_err(|error| crate::V2Funded::Accounting(DecimalV2Error::NumericOrdering(error)))?;
    let next = decimal_pending_after_grants(cursor, grants, pending_for)
        .map_err(crate::V2Funded::Accounting)?;
    crate::order_numbers_unretained_v2_with_funding(operands, cursor, next, before).map_err(
        |error| match error {
            crate::V2Funded::Funding(error) => crate::V2Funded::Funding(error),
            crate::V2Funded::Accounting(error) => {
                crate::V2Funded::Accounting(DecimalV2Error::NumericOrdering(error))
            }
        },
    )
}

/// Divide `limit`-bounded powers of `prime` out of `value`: the quotient and
/// the count of factors removed, at most `limit`. Each division is one
/// provider division, so the schedule is the provider's own; this adds no
/// grant.
#[allow(clippy::result_large_err)]
fn split_decimal_factor<E>(
    value: Integer,
    prime: u32,
    limit: u64,
    cursor: &mut Cursor<'_>,
    pending_for: &mut impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<(Integer, u64), crate::V2Funded<E, DecimalV2Error>> {
    let mut remaining = value;
    if remaining.is_zero() {
        return Ok((remaining, 0));
    }

    let mut powers: [Option<(Integer, u64)>; 64] = core::array::from_fn(|_| None);
    let mut len = 1_usize;
    powers[0] = Some((Integer::from(i64::from(prime)), 1));
    let mut count = 0_u64;
    loop {
        let (power, width) = powers[len - 1].as_ref().expect("ladder is nonempty");
        if *width > limit - count {
            break;
        }
        let (quotient, remainder) = decimal_divide_pair(
            crate::division::DivisionProfile::Truncating,
            &remaining,
            power,
            cursor,
            pending_for,
            before,
        )?;
        if !remainder.is_zero() {
            break;
        }
        remaining = quotient;
        count = count
            .checked_add(*width)
            .ok_or_else(|| crate::V2Funded::Accounting(DecimalV2Error::SizeOverflow))?;
        let next_width = width
            .checked_mul(2)
            .ok_or_else(|| crate::V2Funded::Accounting(DecimalV2Error::SizeOverflow))?;
        if next_width > limit - count {
            break;
        }
        let next_power = decimal_arithmetic_v2(
            crate::IntegerArithmetic::Multiply(power, power),
            cursor,
            pending_for,
            before,
        )?;
        if len == powers.len() {
            return Err(crate::V2Funded::Accounting(DecimalV2Error::SizeOverflow));
        }
        powers[len] = Some((next_power, next_width));
        len += 1;
    }

    for index in (0..len).rev() {
        let (power, width) = powers[index].as_ref().expect("ladder entries are dense");
        if *width > limit - count {
            continue;
        }
        let (quotient, remainder) = decimal_divide_pair(
            crate::division::DivisionProfile::Truncating,
            &remaining,
            power,
            cursor,
            pending_for,
            before,
        )?;
        if remainder.is_zero() {
            remaining = quotient;
            count = count
                .checked_add(*width)
                .ok_or_else(|| crate::V2Funded::Accounting(DecimalV2Error::SizeOverflow))?;
        }
    }
    Ok((remaining, count))
}

/// The quotient and remainder of one integer division on the cursor, with the
/// provider's own division schedule.
#[allow(clippy::result_large_err)]
fn decimal_divide_pair<E>(
    profile: crate::division::DivisionProfile,
    dividend: &Integer,
    divisor: &Integer,
    cursor: &mut Cursor<'_>,
    pending_for: &mut impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<(Integer, Integer), crate::V2Funded<E, DecimalV2Error>> {
    crate::evaluate_integer_division_pair_unretained_v2_with_funding(
        profile,
        dividend,
        divisor,
        &crate::IntegerDomain::Mathematical,
        cursor,
        pending_for,
        before,
    )
    .map_err(|error| match error {
        crate::V2Funded::Funding(error) => crate::V2Funded::Funding(error),
        crate::V2Funded::Accounting(error) => {
            crate::V2Funded::Accounting(DecimalV2Error::IntegerDivision(error))
        }
    })
}

/// The reduced exact value `coefficient / 10^scale` with its power of ten kept
/// as exponents, from the provider divisions of the factor ladders alone.
#[allow(clippy::result_large_err)]
fn decimal_loss_exact_v2<E>(
    coefficient: &Integer,
    scale: u64,
    cursor: &mut Cursor<'_>,
    pending_for: &mut impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<ExactLossValue, crate::V2Funded<E, DecimalV2Error>> {
    if coefficient.is_zero() {
        return Ok(ExactLossValue {
            numerator: Integer::zero(),
            cofactor: Integer::one(),
            twos: 0,
            fives: 0,
        });
    }
    let copy =
        crate::reserve_integer_copy_v2_with_funding(coefficient, cursor, &mut *pending_for, before)
            .map_err(|error| match error {
                crate::V2Funded::Funding(error) => crate::V2Funded::Funding(error),
                crate::V2Funded::Accounting(error) => {
                    crate::V2Funded::Accounting(DecimalV2Error::IntegerSeam(error))
                }
            })?;
    let (numerator, cancelled_twos) =
        split_decimal_factor(copy, 2, scale, cursor, pending_for, before)?;
    let (numerator, cancelled_fives) =
        split_decimal_factor(numerator, 5, scale, cursor, pending_for, before)?;
    Ok(ExactLossValue {
        numerator,
        cofactor: Integer::one(),
        twos: scale
            .checked_sub(cancelled_twos)
            .ok_or_else(|| crate::V2Funded::Accounting(DecimalV2Error::SizeOverflow))?,
        fives: scale
            .checked_sub(cancelled_fives)
            .ok_or_else(|| crate::V2Funded::Accounting(DecimalV2Error::SizeOverflow))?,
    })
}

fn decimal_funding_failure<E>(
    error: crate::ValueFundingError<E>,
) -> crate::V2Funded<E, DecimalV2Error> {
    match error {
        crate::ValueFundingError::Policy(error) => crate::V2Funded::Funding(error),
        crate::ValueFundingError::Allocation { requested } => crate::V2Funded::Accounting(
            DecimalV2Error::Physical(crate::ValueFundingError::Allocation { requested }),
        ),
        crate::ValueFundingError::Capacity { requested } => crate::V2Funded::Accounting(
            DecimalV2Error::Physical(crate::ValueFundingError::Capacity { requested }),
        ),
    }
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

    /// The result's value, moved out without a copy.
    pub fn into_value(self) -> Decimal {
        self.value
    }

    /// The result's value and loss record, moved out without a copy.
    pub fn into_parts(self) -> (Decimal, Option<DecimalLoss>) {
        (self.value, self.loss)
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
#[allow(clippy::result_large_err)]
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
                        .is_none_or(|output_bits| output_bits > 126)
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

    /// Test strict retained rational membership in this decimal grid/domain on
    /// the shared cursor, without retaining an intermediate coefficient or a
    /// result.
    ///
    /// The denominator is factored first: a value with a prime other than two
    /// or five, or one that needs a scale above `smax`, is not on the grid and
    /// forms no power. Otherwise the needed scale `k` is the one ScaleExpansion
    /// and the membership is QSpec-FR-140's: `s* = max(k, smin)` and
    /// `lo <= c × 10^(s* - k) <= hi` for the exact coefficient `c`.
    #[doc(hidden)]
    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-7")]
    #[allow(clippy::result_large_err)]
    pub fn contains_rational_exact_v2_with_funding<E>(
        &self,
        value: &Rational,
        cursor: &mut Cursor<'_>,
        mut pending_for: impl FnMut(u64) -> EventDescriptor,
        before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<bool, crate::V2Funded<E, DecimalV2Error>> {
        let numerator = value.numerator();
        let denominator = value.denominator();
        let max_scale = u64::from(self.max_scale);

        let grid = decimal_grid_factors(denominator, max_scale, cursor, &mut pending_for, before)?;
        let Some((twos, fives)) = grid.on_grid(max_scale) else {
            return Ok(false);
        };
        let scale = twos.max(fives);

        decimal_poll(cursor)?;
        let bits = sbits_funded(numerator, scale, &mut Funding::new(&mut *before))
            .map_err(decimal_funding_failure)?;
        decimal_grant(
            cursor,
            &mut pending_for,
            0,
            alloc::vec![
                SizeIncrement {
                    kind: LimitKind::ScaleExpansion,
                    amount: scale,
                },
                SizeIncrement {
                    kind: LimitKind::IntegerBits,
                    amount: size_amount(&bits),
                },
                SizeIncrement {
                    kind: LimitKind::ValueOccurrences,
                    amount: 1,
                },
            ],
        )?;

        let scaled = decimal_grid_coefficient(
            numerator,
            twos,
            fives,
            &mut *cursor,
            &mut pending_for,
            before,
        )?;
        let coefficient = scaled.as_ref().unwrap_or(numerator);

        let shift = u64::from(self.min_scale).saturating_sub(scale);
        let mut digits = None;
        let lower = decimal_compare_shifted(
            coefficient,
            shift,
            self.lower(),
            &mut digits,
            cursor,
            &mut pending_for,
            before,
        )?;
        if lower.is_lt() {
            return Ok(false);
        }
        let upper = decimal_compare_shifted(
            coefficient,
            shift,
            self.upper(),
            &mut digits,
            cursor,
            &mut pending_for,
            before,
        )?;
        Ok(!upper.is_gt())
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
        v2_decimal_account_with(integer_bits, 0, 1)
    }

    fn v2_decimal_account_with(
        integer_bits: u64,
        work_units: u64,
        result_units: u64,
    ) -> crate::accounting_v2::SelectedAccount {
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
                work_units,
                result_units,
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

    fn v2_next(ordinal: u64) -> EventDescriptor {
        EventDescriptor {
            kind: crate::accounting_v2::EventKind::Span,
            stream_ordinal: ordinal,
            phase_block: None,
            locus: crate::accounting_v2::EventLocus::RoutePosition { route: 11, ordinal },
        }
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
    #[trace("FR-418-AC-2")]
    fn integer_to_decimal_v2_scales_and_retains_once() {
        // Census of 12 (0, 1), size grant (2), 10^2 (3), 12 x 100 (4) and the
        // one retention (5): the cursor ends at ordinal 6 with no work.
        let input = integer(12);
        let target =
            DecimalType::new(integer(-10_000), integer(10_000), 2, 2, RoundingMode::Exact).unwrap();
        let mut account = v2_decimal_account_with(u64::MAX, 0, 1);
        let mut cursor = account.cursor();
        let mut before = |_| Ok::<_, ()>(());
        let outcome = integer_to_decimal_v2_with_funding(
            &input,
            &target,
            &mut cursor,
            |ordinal| v2_next(ordinal),
            &mut before,
        )
        .unwrap();
        let Outcome::Completed(result) = outcome else {
            panic!("integer conversion should complete");
        };
        assert_eq!(
            result.value().representation().coefficient(),
            &integer(1200)
        );
        assert_eq!(result.value().representation().scale(), 2);
        assert_eq!(result.loss(), None);
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(1));
        assert_eq!(cursor.pending().stream_ordinal, 6);
    }

    #[test]
    #[trace("FR-418-AC-2", "FR-418-AC-4")]
    fn decimal_to_rational_v2_normalizes_intermediates_without_extra_results() {
        // Census of 1200 (0, 1), size grant (2), 10^2 (3), the normalization
        // of 1200 over 100 (b = 11: 432 compute and 2 capacity blocks, 434
        // grants at 4 to 437) and the one retention (438).
        let decimal = Decimal::new(integer(1200), 2);
        let mut account = v2_decimal_account_with(u64::MAX, u64::MAX, 1);
        let mut cursor = account.cursor();
        let mut before = |_| Ok::<_, ()>(());
        let result = decimal_to_rational_v2_with_funding(
            &decimal,
            &mut cursor,
            |ordinal| v2_next(ordinal),
            &mut before,
        )
        .unwrap();
        let Outcome::Completed(result) = result else {
            panic!("positive Decimal denominator should normalize");
        };
        assert_eq!(result, Rational::new(integer(12), integer(1)).unwrap());
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(434));
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(1));
        assert_eq!(cursor.pending().stream_ordinal, 439);
    }

    #[test]
    #[trace("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-7")]
    fn decimal_exact_grid_v2_uses_cursor_without_retaining_a_result() {
        let value = Rational::new(integer(1), integer(2)).unwrap();
        let tenths = DecimalType::new(integer(0), integer(10), 0, 1, RoundingMode::Exact).unwrap();
        let mut account = v2_decimal_account_with(u64::MAX, u64::MAX, 0);
        let mut cursor = account.cursor();
        let mut before = |_| Ok::<_, ()>(());
        assert!(tenths
            .contains_rational_exact_v2_with_funding(
                &value,
                &mut cursor,
                |ordinal| v2_next(ordinal),
                &mut before,
            )
            .unwrap());
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
        // Copy of 2 (0); with smax = 1 the ladder limit is 2: the ladder for
        // two divides once (1 to 3) and retries the entry (4 to 6), for five a
        // pair and its retry (7 to 12); size grant (13), 5^1 (14), 1 x 5 (15)
        // and two orders (16, 17).
        assert_eq!(cursor.pending().stream_ordinal, 18);

        let integer_grid =
            DecimalType::new(integer(0), integer(10), 0, 0, RoundingMode::Exact).unwrap();
        let mut account = v2_decimal_account_with(u64::MAX, u64::MAX, 0);
        let mut cursor = account.cursor();
        let mut before = |_| Ok::<_, ()>(());
        assert!(!integer_grid
            .contains_rational_exact_v2_with_funding(
                &value,
                &mut cursor,
                |ordinal| v2_next(ordinal),
                &mut before,
            )
            .unwrap());
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
    }

    #[test]
    #[trace("FR-418-AC-2", "FR-418-AC-11")]
    fn decimal_round_v2_preserves_midpoint_and_exact_loss() {
        let input = Decimal::new(integer(125), 2);
        let target = DecimalType::new(
            integer(-1000),
            integer(1000),
            1,
            1,
            RoundingMode::NearestEven,
        )
        .unwrap();
        // The loss and the midpoint order pay no work: 28 ordinary events.
        let mut account = v2_decimal_account_with(u64::MAX, 0, 1);
        let mut cursor = account.cursor();
        let mut before = |_| Ok::<_, ()>(());
        let outcome = round_decimal_v2_with_funding(
            &input,
            &target,
            &mut cursor,
            |ordinal| v2_next(ordinal),
            &mut before,
        )
        .unwrap();
        let Outcome::Completed(result) = outcome else {
            panic!("midpoint rounding should complete");
        };
        assert_eq!(result.value().representation().coefficient(), &integer(12));
        assert_eq!(result.value().representation().scale(), 1);
        assert_eq!(
            result.loss().unwrap().exact(),
            Rational::new(integer(5), integer(4)).unwrap()
        );
        assert_eq!(result.loss().unwrap().mode(), RoundingMode::NearestEven);
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(1));
        assert_eq!(cursor.pending().stream_ordinal, 28);

        let exact =
            DecimalType::new(integer(-1000), integer(1000), 1, 1, RoundingMode::Exact).unwrap();
        let mut account = v2_decimal_account_with(u64::MAX, u64::MAX, 1);
        let mut cursor = account.cursor();
        let mut before = |_| Ok::<_, ()>(());
        let outcome = round_decimal_v2_with_funding(
            &input,
            &exact,
            &mut cursor,
            |ordinal| v2_next(ordinal),
            &mut before,
        )
        .unwrap();
        assert!(matches!(
            outcome,
            Outcome::Refused(Refusal::InexactDecimal { .. })
        ));
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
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

    /// The consuming accessors move the retained coefficient: its heap limbs keep
    /// their address, so nothing was copied.
    #[test]
    #[trace("FR-418-AC-2")]
    fn consuming_accessors_move_the_value() {
        let large = || {
            let result = DecimalResult::from_parts(
                Decimal::new(Integer::from(10_u64).pow(&Integer::from(400_u64)), 0),
                None,
            );
            let address = result
                .value()
                .representation()
                .coefficient()
                .limbs_address();
            let normalized = result.value().normalized().coefficient().limbs_address();
            assert!(address.is_some() && normalized.is_some());
            (result, address, normalized)
        };

        let (result, address, normalized) = large();
        let value = result.into_value();
        assert_eq!(
            value.representation().coefficient().limbs_address(),
            address
        );
        assert_eq!(value.normalized().coefficient().limbs_address(), normalized);

        let (result, address, normalized) = large();
        let (value, loss) = result.into_parts();
        assert!(loss.is_none());
        assert_eq!(
            value.representation().coefficient().limbs_address(),
            address
        );
        assert_eq!(value.normalized().coefficient().limbs_address(), normalized);
    }
}
