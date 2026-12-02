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

use alloc::{boxed::Box, vec, vec::Vec};
use core::cmp::Ordering;
use ix_trace_rs::implements;

use crate::accounting::{length_amount, Charge, ChargePoint, LimitKind, Meter};
use crate::comparison::{IllTyped, IllTypedCause};
use crate::integer::{Integer, IntegerDecimalBudget, IntegerReserveError, NonZeroInteger};
use crate::outcome::{InexactTarget, Outcome, Refusal, Stop, Undefined};
use crate::rational::Rational;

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
    pub fn to_rational(&self) -> Rational {
        Rational::from_integer(self.coefficient.clone())
            .divided_by_power_of_ten(u64::from(self.scale))
    }
}

/// A decimal value retaining its pre-normalized representation provenance.
///
/// Equality and ordering are mathematical and use [`Decimal::normalized`];
/// the type deliberately has no structural `PartialEq`.
#[derive(Clone, Debug)]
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
    /// Signs decide first; equal signs compare the magnitudes aligned to the
    /// larger scale without materializing a power of ten larger than the
    /// operands (see `compare_shifted` below).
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
    pub fn numerically_equal(&self, other: &Self) -> bool {
        self.normalized == other.normalized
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
    /// The canonical form of `value / 10^ten_exponent` for a reduced `value`.
    fn scaled(value: &Rational, ten_exponent: u64) -> Self {
        if value.is_zero() {
            return Self {
                numerator: Integer::zero(),
                cofactor: Integer::one(),
                twos: 0,
                fives: 0,
            };
        }
        // Cancel the common twos and fives of the numerator and `10^e`; a
        // reduced denominator shares no factor with the numerator.
        let (numerator, cancelled_twos) = value.numerator().split_factor_two(ten_exponent);
        let (numerator, cancelled_fives) = split_factor_five(&numerator, ten_exponent);
        let (cofactor, denominator_twos) = value.denominator().split_factor_two(u64::MAX);
        let (cofactor, denominator_fives) = split_factor_five(&cofactor, u64::MAX);
        // Each count is an in-memory bit length or a `u64` scale, so the sums
        // stay far below `u64::MAX`.
        Self {
            numerator,
            cofactor,
            twos: denominator_twos + (ten_exponent - cancelled_twos),
            fives: denominator_fives + (ten_exponent - cancelled_fives),
        }
    }
}

/// `(value / 5^k, k)` for the greatest `k <= limit` with `5^k | value`, for a
/// nonzero `value`, in `O(log k)` divisions.
///
/// The ascending pass divides out `5^1, 5^2, 5^4, ...` while each divides and
/// fits the limit, so it stops with the remaining multiplicity `m` and limit
/// `l` satisfying `min(m, l) < 2^(J+1)` for the last squared exponent `2^J`.
/// The descending pass then takes each `5^(2^j)`, `j = J..0`, exactly when
/// `2^j <= min(m, l)`, which strips the binary digits of `min(m, l)`.
fn split_factor_five(value: &Integer, limit: u64) -> (Integer, u64) {
    let mut remaining = value.clone();
    let mut count = 0_u64;
    // `(5^width, width)` with `width = 2^j`.
    let mut powers = vec![(Integer::from(5_i64), 1_u64)];
    loop {
        let (power, width) = powers.last().expect("the ladder starts with 5^1");
        if *width > limit - count {
            break;
        }
        // Every ladder entry starts at positive five and is only squared.
        let divisor = NonZeroInteger::from_proven_nonzero(power);
        let (quotient, remainder) = remaining.div_rem_truncating(divisor);
        if !remainder.is_zero() {
            break;
        }
        remaining = quotient;
        count += width;
        // `width <= multiplicity < bits(value)`, so doubling stays in `u64`.
        let next = (power.mul(power), width * 2);
        powers.push(next);
    }
    for (power, width) in powers.iter().rev() {
        if *width > limit - count {
            continue;
        }
        // Every ladder entry starts at positive five and is only squared.
        let divisor = NonZeroInteger::from_proven_nonzero(power);
        let (quotient, remainder) = remaining.div_rem_truncating(divisor);
        if remainder.is_zero() {
            remaining = quotient;
            count += width;
        }
    }
    (remaining, count)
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
#[derive(Clone, Debug, Eq)]
pub struct DecimalType {
    lower: Integer,
    upper: Integer,
    min_scale: u32,
    max_scale: u32,
    rounding: RoundingMode,
}

impl DecimalType {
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
    pub fn new(
        lower: Integer,
        upper: Integer,
        min_scale: u64,
        max_scale: u64,
        rounding: RoundingMode,
    ) -> Result<Self, IllTyped> {
        let malformed = IllTyped {
            cause: IllTypedCause::MalformedDecimalType,
        };
        let max_scale = u32::try_from(max_scale).map_err(|_| malformed)?;
        let min_scale = u32::try_from(min_scale).map_err(|_| malformed)?;
        if lower > upper || min_scale > max_scale {
            return Err(malformed);
        }
        Ok(Self {
            lower,
            upper,
            min_scale,
            max_scale,
            rounding,
        })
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
pub fn evaluate_decimal(
    operation: DecimalOperation<'_>,
    target: &DecimalType,
    meter: &mut Meter,
) -> Outcome<DecimalResult> {
    Outcome::from_stop(evaluate(operation, target, meter))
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
    fn arithmetic_sizes(&self) -> (Integer, Integer) {
        let one = Integer::one();
        match self {
            Self::Combine {
                combine,
                left,
                right,
                ..
            } => {
                let (a1, a2) = (sbits(left.0, left.1), sbits(right.0, right.1));
                let (g1, g2) = (sdigits(left.0, left.1), sdigits(right.0, right.1));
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
                sbits(numerator.0, numerator.1).max(sbits(denominator.0, denominator.1)),
                sdigits(numerator.0, numerator.1).max(sdigits(denominator.0, denominator.1)),
            ),
            Self::Unary { operand, .. } => (sbits(operand, 0), sdigits(operand, 0)),
        }
    }

    /// The exact intermediate, formed after `decimal.arithmetic` is granted.
    fn intermediate(self) -> Result<Intermediate, Stop> {
        Ok(match self {
            Self::Combine {
                combine,
                left,
                right,
                scale,
            } => {
                let (a, b) = (expand_one(left), expand_one(right));
                let value = match combine {
                    Combine::Add => a.add(&b),
                    Combine::Subtract => a.sub(&b),
                    Combine::Multiply => a.mul(&b),
                };
                Intermediate::Scaled { value, scale }
            }
            Self::Divide {
                numerator,
                denominator,
            } => Intermediate::Quotient(
                Rational::new(expand_one(numerator), expand_one(denominator))
                    .map_err(|_| Stop::Undefined(Undefined::DivisionByZero))?,
            ),
            Self::Unary {
                negate,
                operand,
                scale,
            } => {
                let value = if negate {
                    operand.neg()
                } else {
                    operand.clone()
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

fn evaluate(
    operation: DecimalOperation<'_>,
    target: &DecimalType,
    meter: &mut Meter,
) -> Result<DecimalResult, Stop> {
    let inputs = operands(operation);
    let count = length_amount(inputs.len());
    meter.charge(
        Charge::new(ChargePoint::DecimalOperands)
            .size(
                LimitKind::IntegerBits,
                max_of(
                    inputs
                        .iter()
                        .map(|value| value.coefficient().magnitude_bits()),
                ),
            )
            .size(
                LimitKind::DecimalDigits,
                max_of(
                    inputs
                        .iter()
                        .map(|value| value.coefficient().decimal_digits()),
                ),
            )
            .size(LimitKind::ValueOccurrences, count),
    )?;
    reject_zero_divisor(operation)?;

    let target_scale = u64::from(target.max_scale());
    let plan = plan(operation, target_scale);
    let (shift, expanded) = plan.expansion();
    let mut expansion =
        Charge::new(ChargePoint::DecimalScaleExpansion).size(LimitKind::ScaleExpansion, shift);
    if let Some((coefficient, shift)) = expanded {
        expansion = expansion
            .exact_size(LimitKind::IntegerBits, sbits(coefficient, shift))
            .exact_size(LimitKind::DecimalDigits, sdigits(coefficient, shift));
    }
    meter.charge(expansion)?;

    // `decimal.arithmetic` and any `decimal.rounding` carry the same
    // operand-derived amounts, charged before the intermediate exists.
    let (bits, digits) = plan.arithmetic_sizes();
    meter.charge(
        Charge::new(ChargePoint::DecimalArithmetic)
            .exact_size(LimitKind::IntegerBits, bits.clone())
            .exact_size(LimitKind::DecimalDigits, digits.clone()),
    )?;
    let intermediate = plan.intermediate()?;

    let placed = match in_target_units(&intermediate, target.max_scale()) {
        TargetUnits::Exact { coefficient, scale } => Coefficient {
            coefficient,
            scale,
            loss: None,
        },
        TargetUnits::RoundingStep(units) => {
            let mode = target.rounding();
            // Strict `exact` refuses here, before any charge or loss record.
            if mode == RoundingMode::Exact {
                return Err(Stop::Refused(target.inexact()));
            }
            meter.charge(
                Charge::new(ChargePoint::DecimalRounding)
                    .exact_size(LimitKind::IntegerBits, bits)
                    .exact_size(LimitKind::DecimalDigits, digits),
            )?;
            let rounded = round(&units, mode).ok_or_else(|| Stop::Refused(target.inexact()))?;
            Coefficient {
                loss: Some(DecimalLoss {
                    exact: intermediate.exact_loss_value(target.max_scale()),
                    rounded: DecimalRepresentation::new(rounded.clone(), target.max_scale()),
                    mode,
                }),
                coefficient: rounded,
                scale: target.max_scale(),
            }
        }
    };
    placed.check_membership(target).map_err(Stop::Refused)?;
    meter.charge(placed.retain_charge(target))?;
    Ok(placed.retain(target))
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
    pub(crate) fn inexact(&self) -> Refusal {
        Refusal::InexactDecimal {
            target: InexactTarget::Decimal(Box::new(self.clone())),
        }
    }

    /// The refusal for a value outside this target's membership.
    pub(crate) fn out_of_domain(&self) -> Refusal {
        Refusal::DecimalOutOfDomain {
            target: Box::new(self.clone()),
        }
    }

    /// Decide how `value` is placed at this type's scale `T` under its
    /// rounding mode, without materializing a coefficient larger than the
    /// inputs. Strict `exact` refuses a nonzero discarded digit. The
    /// placement carries this type, so every later step reads the one
    /// target it was placed for.
    #[implements("FR-418-AC-7")]
    pub fn placement(&self, value: &Rational) -> Result<Placement, Refusal> {
        let exact = crate::value_funding::permitting(|funding| {
            exact_coefficient_funded(value, self.max_scale, funding)
        });
        let placing = if let Some(coefficient) = exact {
            Placing::Placed(coefficient)
        } else if self.rounding == RoundingMode::Exact {
            // A reduced value that is not a multiple of `10^-T` always
            // discards a nonzero digit.
            return Err(self.inexact());
        } else {
            Placing::Deferred(value.clone())
        };
        Ok(Placement {
            target: self.clone(),
            placing,
        })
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
    fn round_at_target(&self, value: &Rational) -> Result<Coefficient, Refusal> {
        let (numerator, denominator) = (value.numerator(), value.denominator());
        // A reduced denominator is positive, so the division exists.
        let units = Rational::from_integer(
            numerator.mul(&Integer::power_of_ten(u64::from(self.max_scale))),
        )
        .div(&Rational::from_integer(denominator.clone()))
        .ok_or_else(|| self.inexact())?;
        let rounded = round(&units, self.rounding).ok_or_else(|| self.inexact())?;
        Ok(Coefficient {
            loss: Some(DecimalLoss {
                exact: ExactLossValue::scaled(value, 0),
                rounded: DecimalRepresentation::new(rounded.clone(), self.max_scale),
                mode: self.rounding,
            }),
            coefficient: rounded,
            scale: self.max_scale,
        })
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
    pub fn materialize(self) -> Result<Placed, Refusal> {
        let value = match self.placing {
            Placing::Placed(value) => value,
            Placing::Deferred(value) => self.target.round_at_target(&value)?,
        };
        Ok(Placed {
            target: self.target,
            value,
        })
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
    pub fn admit(self) -> Result<Admitted, Refusal> {
        self.value.check_membership(&self.target)?;
        Ok(Admitted(self))
    }
}

/// A placement its own target admitted: the only state that can be
/// retained.
#[derive(Debug)]
pub struct Admitted(Placed);

impl Admitted {
    /// The completed result retaining `(v × 10^T, T)`.
    pub fn retain(self) -> DecimalResult {
        let Placed { target, value } = self.0;
        value.retain(&target)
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
    /// The upscale `k = T - s` to the target scale. The placement put the
    /// coefficient at `s <= T` of this same target.
    fn lift(&self, target: &DecimalType) -> u64 {
        u64::from(target.max_scale).saturating_sub(u64::from(self.scale))
    }

    /// `decimal.result-retain` for the materialized coefficient `c` at scale
    /// `s`, upscaled by `k = T - s`: `scale_expansion=k`,
    /// `integer_bits=sbits(c,k)`, `decimal_digits=sdigits(c,k)`, sized before
    /// `c × 10^k` exists.
    fn retain_charge(&self, target: &DecimalType) -> Charge {
        let lift = self.lift(target);
        Charge::new(ChargePoint::DecimalResultRetain)
            .size(LimitKind::ScaleExpansion, lift)
            .exact_size(LimitKind::IntegerBits, sbits(&self.coefficient, lift))
            .exact_size(LimitKind::DecimalDigits, sdigits(&self.coefficient, lift))
            .size(LimitKind::ValueOccurrences, 1)
            .results(1)
    }

    /// Refuse a value outside the target's declared membership.
    fn check_membership(&self, target: &DecimalType) -> Result<(), Refusal> {
        if target.contains(&Decimal::new(self.coefficient.clone(), self.scale)) {
            Ok(())
        } else {
            Err(target.out_of_domain())
        }
    }

    /// The completed result retaining `(v × 10^T, T)`.
    fn retain(self, target: &DecimalType) -> DecimalResult {
        let lift = self.lift(target);
        DecimalResult {
            value: Decimal::new(expand_one((&self.coefficient, lift)), target.max_scale),
            loss: self.loss,
        }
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
    fn exact_loss_value(&self, target_scale: u32) -> ExactLossValue {
        match self {
            Self::Scaled { value, scale } => {
                ExactLossValue::scaled(&Rational::from_integer(value.clone()), *scale)
            }
            Self::Quotient(value) => ExactLossValue::scaled(value, u64::from(target_scale)),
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
fn in_target_units(intermediate: &Intermediate, target_scale: u32) -> TargetUnits {
    let (value, scale) = match intermediate {
        Intermediate::Quotient(quotient) if quotient.is_integer() => {
            return TargetUnits::Exact {
                coefficient: quotient.numerator().clone(),
                scale: target_scale,
            }
        }
        Intermediate::Quotient(quotient) => return TargetUnits::RoundingStep(quotient.clone()),
        Intermediate::Scaled { value, scale } => (value, *scale),
    };
    let excess = match u32::try_from(scale) {
        Ok(scale) if scale <= target_scale => {
            return TargetUnits::Exact {
                coefficient: value.clone(),
                scale,
            }
        }
        _ => scale - u64::from(target_scale),
    };
    if value.is_zero() {
        return TargetUnits::Exact {
            coefficient: Integer::zero(),
            scale: target_scale,
        };
    }
    if excess > value.decimal_digits() {
        let sign = if value.is_negative() { -1_i64 } else { 1 };
        let proxy = Rational::new(Integer::from(sign), Integer::from(10_i64))
            .expect("ten is a nonzero denominator");
        return TargetUnits::RoundingStep(proxy);
    }
    let power = Integer::power_of_ten(excess);
    // Ten to any nonnegative exponent is positive.
    let divisor = NonZeroInteger::from_proven_nonzero(&power);
    let (quotient, remainder) = value.div_rem_truncating(divisor);
    if remainder.is_zero() {
        TargetUnits::Exact {
            coefficient: quotient,
            scale: target_scale,
        }
    } else {
        TargetUnits::RoundingStep(
            Rational::new(value.clone(), power).expect("a power of ten is nonzero"),
        )
    }
}

fn expand_one((coefficient, shift): Shifted<'_>) -> Integer {
    if shift == 0 {
        coefficient.clone()
    } else {
        coefficient.mul(&Integer::power_of_ten(shift))
    }
}

/// `bits(10^k)`, derived without allocating the power of ten.
pub fn power_of_ten_bits(shift: u64) -> Integer {
    Integer::power_product_bits(
        &Integer::one(),
        &Integer::from(10_i64),
        &Integer::from(shift),
    )
}

/// `sbits(c,k)` from `filament.value.accounting/v1`: `bits(c)` when `k = 0` and
/// `bits(c) + bits(10^k)` otherwise, from the unshifted coefficient. Every
/// shifted-coefficient `integer_bits` amount routes through this function.
pub fn sbits(coefficient: &Integer, shift: u64) -> Integer {
    let bits = Integer::from(coefficient.magnitude_bits());
    if shift == 0 {
        bits
    } else {
        bits.add(&power_of_ten_bits(shift))
    }
}

/// `sdigits(c,k)` from `filament.value.accounting/v1`: `digits(c) + k`. Every
/// shifted-coefficient `decimal_digits` amount routes through this function.
#[implements("FR-418-AC-9")]
pub fn sdigits(coefficient: &Integer, shift: u64) -> Integer {
    crate::value_funding::permitting(|funding| sdigits_funded(coefficient, shift, funding))
}

#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
pub(crate) fn sdigits_funded<E>(
    coefficient: &Integer,
    shift: u64,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<Integer, crate::ValueFundingError<E>> {
    let digits = coefficient.decimal_digits_funded(funding)?;
    funding.add(&Integer::from(digits), &Integer::from(shift))
}

/// `digits(c × 10^shift)` of a membership comparison, which zero keeps at one.
fn shifted_digits(value: &Integer, shift: u64) -> u64 {
    if value.is_zero() {
        1
    } else {
        value.decimal_digits().saturating_add(shift)
    }
}

/// Round a non-integer reduced rational to an integer, or `None` for `exact`.
fn round(value: &Rational, mode: RoundingMode) -> Option<Integer> {
    // Canonical Rational construction establishes a positive denominator.
    let divisor = NonZeroInteger::from_proven_nonzero(value.denominator());
    let (floor, remainder) = value.numerator().div_mod_floor(divisor);
    let ceiling = floor.add(&Integer::one());
    let negative = value.numerator().is_negative();
    let nearest = || match remainder.add(&remainder).cmp(value.denominator()) {
        Ordering::Less => Some(floor.clone()),
        Ordering::Greater => Some(ceiling.clone()),
        Ordering::Equal => None,
    };
    match mode {
        RoundingMode::Exact => None,
        RoundingMode::TowardZero => Some(if negative { ceiling } else { floor }),
        RoundingMode::TowardPositive => Some(ceiling),
        RoundingMode::TowardNegative => Some(floor),
        RoundingMode::NearestEven => Some(nearest().unwrap_or_else(|| {
            if floor.is_even() {
                floor.clone()
            } else {
                ceiling.clone()
            }
        })),
        RoundingMode::NearestAway => Some(nearest().unwrap_or_else(|| {
            if negative {
                floor.clone()
            } else {
                ceiling.clone()
            }
        })),
    }
}

fn operands(operation: DecimalOperation<'_>) -> Vec<&DecimalRepresentation> {
    match operation {
        DecimalOperation::Add(a, b)
        | DecimalOperation::Subtract(a, b)
        | DecimalOperation::Multiply(a, b)
        | DecimalOperation::Divide(a, b) => vec![a.representation(), b.representation()],
        DecimalOperation::Negate(a) | DecimalOperation::Round(a) => vec![a.representation()],
    }
}

fn max_of(values: impl Iterator<Item = u64>) -> u64 {
    values.max().unwrap_or(0)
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
        let exact = loss.exact();
        assert_eq!(
            exact,
            Rational::new(Integer::one(), Integer::from(3_u64)).unwrap()
        );
    }
}
