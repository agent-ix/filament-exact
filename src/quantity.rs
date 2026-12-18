// SPDX-License-Identifier: AGPL-3.0-or-later
//! Bare quantity values: a magnitude in a unit, with no unit graph.
//!
//! A quantity is a `(magnitude, UnitId)` pair with no reference to quantity
//! declarations. No unit graph (dimension, composed conversion factors and
//! offsets, edge traversal) is a kernel type; it belongs to the caller's unit
//! declarations. The kernel `Quantity` therefore only supports operations
//! between quantities already in the *same* unit; converting first to a common
//! unit, when the units differ but are compatible, is the caller's job, done
//! above this module with the unit graph it holds.
//!
//! This is a deliberate capability limit at the kernel boundary (no cross-unit
//! arithmetic, comparison or equality), mirroring the Enum-ordering and
//! Reference-identity limits in `crate::value`'s and `crate::key`'s module docs.

use crate::accounting::{Charge, ChargePoint, LimitKind, Meter};
use crate::accounting_v2::{Cursor, EventDescriptor, EventKind};
use crate::comparison::{ComparisonOperator, IllTyped, IllTypedCause};
use crate::decimal::{DecimalType, RoundingMode};
use crate::identity::UnitId;
use crate::integer::{IntegerDecimalBudget, IntegerInterval, IntegerReserveError};
use crate::numeric::{
    evaluate_rational_arithmetic, rational_ordering_bits_funded, RationalArithmetic,
};
use crate::outcome::{Outcome, Refusal, Stop};
use crate::rational::{Rational, RationalArithmeticV2Error, RationalDomain, RationalV2Error};
use crate::reservation::Reservation;
use ix_trace_rs::implements;

/// A quantity value: a magnitude in exactly one unit.
#[derive(Debug, Eq)]
pub struct Quantity {
    magnitude: Rational,
    unit: UnitId,
}

/// An exact inclusive result interval for one quantity unit.
///
/// This is the typed target retained by a bounded conversion refusal. The
/// caller has already converted the result into `unit` and charged the unit
/// conversion work before checking membership here.
#[derive(Debug, Eq, PartialEq)]
pub struct QuantityResultInterval {
    unit: UnitId,
    min: Rational,
    max: Rational,
}

impl Clone for QuantityResultInterval {
    #[implements("FR-418-AC-9")]
    fn clone(&self) -> Self {
        crate::value_funding::permitting(|funding| self.copy_funded(funding))
    }
}

impl QuantityResultInterval {
    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    fn copy_funded<E>(
        &self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Self, crate::ValueFundingError<E>> {
        Ok(Self {
            unit: funding.copy_unit(&self.unit)?,
            min: funding.copy_rational(&self.min)?,
            max: funding.copy_rational(&self.max)?,
        })
    }

    /// Construct an inclusive target in one unit. Reversed bounds form an empty target.
    pub fn new(unit: UnitId, min: Rational, max: Rational) -> Self {
        Self { unit, min, max }
    }

    /// The unit of the result and both endpoints.
    pub fn unit(&self) -> &UnitId {
        &self.unit
    }

    /// The inclusive exact minimum magnitude.
    pub fn min(&self) -> &Rational {
        &self.min
    }

    /// The inclusive exact maximum magnitude.
    pub fn max(&self) -> &Rational {
        &self.max
    }
}

/// Check an already converted quantity against its bounded result target.
///
/// The caller owns the diagnostic locus. Both exact comparisons are charged
/// before cross multiplication. A quantity in another unit is ill-typed. A
/// refusal carries the target, never the converted magnitude.
#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
pub fn admit_quantity_result(
    result: Quantity,
    target: &QuantityResultInterval,
    meter: &mut Meter,
) -> Result<Outcome<Quantity>, IllTyped> {
    crate::value_funding::permitting(|funding| admit_result_funded(result, target, meter, funding))
}

/// Admit a converted result through the original Meter and caller funding.
/// Ill-typed unit mismatch retains its separate original result channel.
#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
pub fn admit_quantity_result_with_funding<E>(
    result: Quantity,
    target: &QuantityResultInterval,
    meter: &mut Meter,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Result<Outcome<Quantity>, IllTyped>, crate::ValueFundingError<E>> {
    admit_result_funded(
        result,
        target,
        meter,
        &mut crate::value_funding::Funding::new(before),
    )
}

#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
fn admit_result_funded<E>(
    result: Quantity,
    target: &QuantityResultInterval,
    meter: &mut Meter,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<Result<Outcome<Quantity>, IllTyped>, crate::ValueFundingError<E>> {
    if !result.unit.equal_funded(&target.unit, funding)? {
        return Ok(Err(IllTyped {
            cause: IllTypedCause::DistinctUnits,
        }));
    }
    let admission = (|| -> Result<Quantity, crate::scalar_funding::Failure<E>> {
        let below = order_rationals_funded(&result.magnitude, &target.min, meter, funding)?.is_lt();
        let above = order_rationals_funded(&result.magnitude, &target.max, meter, funding)?.is_gt();
        if below || above {
            let target = target.copy_funded(funding)?;
            let target = funding.boxed(target)?;
            return Err(Stop::Refused(Refusal::BoundedQuantityOutOfDomain { target }).into());
        }
        Ok(result)
    })();
    crate::scalar_funding::finish(admission).map(Ok)
}

/// The bounded scalar representation carried by a quantity type.
///
/// The integer carrier stores its rounding mode separately because the
/// integer domain itself has no scale or rounding metadata. Decimal and
/// rational carriers retain their complete declared types, including bounds,
/// scale range and rounding mode where applicable.
#[derive(Clone, Debug, Eq)]
pub enum QuantityCarrier {
    /// A bounded `Decimal[lo, hi; smin, smax; mode]` carrier.
    Decimal(DecimalType),
    /// A bounded `Int[lo, hi]` carrier with its placement mode.
    Integer {
        /// The inclusive integer range.
        domain: IntegerInterval,
        /// The rounding mode used at scale zero.
        rounding: RoundingMode,
    },
    /// A bounded `Rational[nmin, nmax; dmin, dmax]` carrier, with exact mode.
    Rational(RationalDomain),
}

/// The structural type identity of `Quantity<unit, carrier>`.
///
/// Identity includes the unit, every carrier bound and scale, and the
/// rounding mode. This is a type descriptor; the caller performs conversion
/// and carrier membership when producing a carried quantity value.
#[derive(Clone, Debug, Eq)]
pub struct CarriedQuantityType {
    unit: UnitId,
    carrier: QuantityCarrier,
}

impl CarriedQuantityType {
    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn equal_funded<E>(
        &self,
        other: &Self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<bool, crate::ValueFundingError<E>> {
        Ok(self.unit.equal_funded(&other.unit, funding)?
            && self.carrier.equal_funded(&other.carrier, funding)?)
    }
}

impl CarriedQuantityType {
    /// `Quantity<unit, carrier>` with already-checked carrier components.
    pub fn new(unit: UnitId, carrier: QuantityCarrier) -> Self {
        Self { unit, carrier }
    }

    /// The quantity unit.
    pub fn unit(&self) -> &UnitId {
        &self.unit
    }

    /// The bounded scalar carrier and its rounding mode.
    pub fn carrier(&self) -> &QuantityCarrier {
        &self.carrier
    }
}

impl Quantity {
    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn equal_funded<E>(
        &self,
        other: &Self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<bool, crate::ValueFundingError<E>> {
        Ok(self.magnitude.equal_funded(&other.magnitude, funding)?
            && self.unit.equal_funded(&other.unit, funding)?)
    }
}

impl Quantity {
    #[implements("FR-379-AC-8")]
    pub(crate) fn retained_bytes(&self) -> usize {
        self.magnitude
            .retained_bytes()
            .saturating_add(self.unit.retained_bytes())
    }

    /// A quantity of `magnitude` in `unit`.
    pub fn new(magnitude: Rational, unit: UnitId) -> Self {
        Self { magnitude, unit }
    }

    /// Copy the original magnitude and unit identity through a caller budget.
    #[implements("FR-390-AC-10")]
    pub fn try_clone_with_budget(
        &self,
        budget: &mut (impl IntegerDecimalBudget + ?Sized),
    ) -> Result<Self, IntegerReserveError> {
        budget.work(1).map_err(|_| IntegerReserveError::Denied)?;
        Ok(Self {
            magnitude: self.magnitude.try_clone_with_budget(budget)?,
            unit: self.unit.try_clone_with_budget(budget)?,
        })
    }

    /// The magnitude.
    pub fn magnitude(&self) -> &Rational {
        &self.magnitude
    }

    /// The unit.
    pub fn unit(&self) -> &UnitId {
        &self.unit
    }
}

/// A bounded quantity type `Quantity<U>[min, max]`, or the unbounded
/// `Quantity<U>` spelled as a bounded type with no bounds.
///
/// The bounds are the caller's folded effective bounds, each an exact
/// inclusive `Quantity` in `U`. Inverted bounds (`min > max`) are a valid
/// empty type that admits nothing; the kernel does not normalise empty
/// types, so `[5, 3]` and `[4, 2]` are different types. Type identity is
/// the unit plus both bounds, and bound presence is part of it.
#[derive(Clone, Debug, Eq)]
pub struct BoundedQuantityType {
    unit: UnitId,
    min: Option<Quantity>,
    max: Option<Quantity>,
}

impl BoundedQuantityType {
    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn equal_funded<E>(
        &self,
        other: &Self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<bool, crate::ValueFundingError<E>> {
        if !self.unit.equal_funded(&other.unit, funding)? {
            return Ok(false);
        }
        for (left, right) in [(&self.min, &other.min), (&self.max, &other.max)] {
            funding.work(1)?;
            match (left, right) {
                (Some(left), Some(right)) => {
                    if !left.equal_funded(right, funding)? {
                        return Ok(false);
                    }
                }
                (None, None) => {}
                (Some(_), None) | (None, Some(_)) => return Ok(false),
            }
        }
        Ok(true)
    }
}

impl BoundedQuantityType {
    /// `Quantity<unit>[min, max]`. Refused with
    /// [`IllTypedCause::MalformedBoundedQuantityType`] only when a present
    /// bound is a quantity in a unit other than `unit`.
    pub fn new(
        unit: UnitId,
        min: Option<Quantity>,
        max: Option<Quantity>,
    ) -> Result<Self, IllTyped> {
        let in_unit = |bound: &Option<Quantity>| bound.as_ref().is_none_or(|b| b.unit == unit);
        if in_unit(&min) && in_unit(&max) {
            Ok(Self { unit, min, max })
        } else {
            Err(IllTyped {
                cause: IllTypedCause::MalformedBoundedQuantityType,
            })
        }
    }

    /// The unit.
    pub fn unit(&self) -> &UnitId {
        &self.unit
    }

    /// The inclusive lower bound, if any.
    pub fn min(&self) -> Option<&Quantity> {
        self.min.as_ref()
    }

    /// The inclusive upper bound, if any.
    pub fn max(&self) -> Option<&Quantity> {
        self.max.as_ref()
    }

    /// Whether `quantity` is in this type's unit with a magnitude inside
    /// the bounds. An empty type admits nothing.
    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn admits_funded<E>(
        &self,
        quantity: &Quantity,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<bool, crate::ValueFundingError<E>> {
        if !quantity.unit().equal_funded(&self.unit, funding)? {
            return Ok(false);
        }
        if let Some(min) = &self.min {
            if min
                .magnitude
                .compare_funded(&quantity.magnitude, funding)?
                .is_gt()
            {
                return Ok(false);
            }
        }
        if let Some(max) = &self.max {
            if quantity
                .magnitude
                .compare_funded(&max.magnitude, funding)?
                .is_gt()
            {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

fn same_unit(left: &Quantity, right: &Quantity) -> Result<(), IllTyped> {
    if left.unit == right.unit {
        Ok(())
    } else {
        Err(IllTyped {
            cause: IllTypedCause::DistinctUnits,
        })
    }
}

/// Add or subtract two quantities in the same unit. Operands in different
/// units are ill-typed and consume nothing.
pub fn evaluate_quantity_arithmetic(
    operation: QuantityArithmetic<'_>,
    meter: &mut Meter,
) -> Result<Outcome<Quantity>, IllTyped> {
    let (left, right, add) = match operation {
        QuantityArithmetic::Add(left, right) => (left, right, true),
        QuantityArithmetic::Subtract(left, right) => (left, right, false),
    };
    same_unit(left, right)?;
    let arithmetic = if add {
        RationalArithmetic::Add(&left.magnitude, &right.magnitude)
    } else {
        RationalArithmetic::Subtract(&left.magnitude, &right.magnitude)
    };
    let outcome = evaluate_rational_arithmetic(arithmetic, None, meter);
    Ok(match outcome {
        Outcome::Completed(magnitude) => {
            match meter.charge(Charge::new(ChargePoint::UnitResultRetain).results(1)) {
                Ok(()) => Outcome::Completed(Quantity::new(magnitude, left.unit.clone())),
                Err(incomplete) => Outcome::Incomplete(incomplete),
            }
        }
        Outcome::Undefined(reason) => Outcome::Undefined(reason),
        Outcome::Refused(reason) => Outcome::Refused(reason),
        Outcome::Incomplete(record) => Outcome::Incomplete(record),
    })
}

/// One quantity arithmetic operation.
#[derive(Clone, Copy, Debug)]
pub enum QuantityArithmetic<'a> {
    /// `a + b`.
    Add(&'a Quantity, &'a Quantity),
    /// `a - b`.
    Subtract(&'a Quantity, &'a Quantity),
}

/// Compare two quantities in the same unit: `ordering.operands`,
/// `ordering.arithmetic`, then `ordering.result-retain` (the
/// same metered shape as `crate::numeric::order_numbers`'s `Rationals` arm,
/// over the same magnitude comparison -- comparing two quantities is
/// otherwise an unmetered `Rational::cmp`, whose cross-multiplication cost
/// grows with caller-supplied operand size). Operands in different units are
/// ill-typed and consume nothing.
pub fn compare_quantity(
    operator: ComparisonOperator,
    left: &Quantity,
    right: &Quantity,
    meter: &mut Meter,
) -> Result<Outcome<bool>, IllTyped> {
    same_unit(left, right)?;
    Ok(Outcome::from_stop(compare(operator, left, right, meter)))
}

fn compare(
    operator: ComparisonOperator,
    left: &Quantity,
    right: &Quantity,
    meter: &mut Meter,
) -> Result<bool, Stop> {
    let ordering = order_rationals(&left.magnitude, &right.magnitude, meter)?;
    Ok(operator.holds(ordering))
}

#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
fn order_rationals(
    left: &Rational,
    right: &Rational,
    meter: &mut Meter,
) -> Result<core::cmp::Ordering, Stop> {
    crate::value_funding::permitting(|funding| {
        crate::scalar_funding::split(order_rationals_funded(left, right, meter, funding))
    })
}

#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9", "FR-418-AC-11")]
fn order_rationals_funded<E>(
    left: &Rational,
    right: &Rational,
    meter: &mut Meter,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<core::cmp::Ordering, crate::scalar_funding::Failure<E>> {
    let bits = left.max_part_bits().max(right.max_part_bits());
    Meter::charge_funded(
        meter,
        Charge::new(ChargePoint::OrderingOperands)
            .push_units_funded(LimitKind::IntegerBits, bits, funding)?
            .push_units_funded(LimitKind::ValueOccurrences, 2, funding)?,
        funding,
    )?;
    Meter::charge_funded(
        meter,
        Charge::new(ChargePoint::OrderingArithmetic).exact_size_funded(
            LimitKind::IntegerBits,
            rational_ordering_bits_funded(left, right, funding)?,
            funding,
        )?,
        funding,
    )?;
    let ordering = left.compare_funded(right, funding)?;
    Meter::charge_funded(
        meter,
        Charge::new(ChargePoint::OrderingResultRetain).results(1),
        funding,
    )?;
    Ok(ordering)
}

/// A cursor-based quantity operation stopped before producing a value.
#[doc(hidden)]
#[derive(Clone, Debug, Eq, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum QuantityV2Error {
    /// The operands are in different units; nothing was granted.
    IllTyped(IllTyped),
    /// The rational ordering schedule, its grants or its kernel stopped.
    Order(RationalV2Error),
    /// The rational arithmetic schedule, its grants or its kernel stopped.
    Arithmetic(RationalArithmeticV2Error),
}

impl From<RationalV2Error> for QuantityV2Error {
    fn from(error: RationalV2Error) -> Self {
        Self::Order(error)
    }
}

impl From<RationalArithmeticV2Error> for QuantityV2Error {
    fn from(error: RationalArithmeticV2Error) -> Self {
        Self::Arithmetic(error)
    }
}

/// The cursor schedule of comparing two quantity magnitudes.
///
/// The cursor is pending at its [`first_event`](crate::RationalOrderV2Schedule::first_event)
/// before [`compare_quantity_v2`].
#[doc(hidden)]
#[allow(clippy::result_large_err)]
pub fn compare_quantity_v2_schedule(
    left: &Quantity,
    right: &Quantity,
) -> Result<crate::RationalOrderV2Schedule, QuantityV2Error> {
    same_unit(left, right).map_err(QuantityV2Error::IllTyped)?;
    Ok(left.magnitude.order_v2_schedule(&right.magnitude)?)
}

/// Compare two quantities in the same unit through the caller's cursor.
///
/// Operands in different units are ill-typed before any grant. The magnitude
/// ordering is the rational cross-product schedule of
/// [`Rational::compare_v2`], with no per-operation work debit; the result
/// retention commits last. `pending_for(n)` names the slot `n` after it.
#[doc(hidden)]
#[implements("FR-418-AC-2", "FR-418-AC-4")]
#[allow(clippy::result_large_err)]
pub fn compare_quantity_v2(
    operator: ComparisonOperator,
    left: &Quantity,
    right: &Quantity,
    cursor: &mut Cursor<'_>,
    pending_for: impl FnOnce(u64) -> EventDescriptor,
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<bool, QuantityV2Error> {
    same_unit(left, right).map_err(QuantityV2Error::IllTyped)?;
    let ordering = left
        .magnitude
        .compare_v2(&right.magnitude, cursor, pending_for, reservation)?;
    Ok(operator.holds(ordering))
}

/// Add or subtract two quantities in the same unit through the caller's cursor.
///
/// Operands in different units are ill-typed before any grant. The magnitude
/// runs [`evaluate_rational_arithmetic_v2`](crate::evaluate_rational_arithmetic_v2)
/// with its result retention, then the quantity's own result retention
/// commits, so the two result units of the original charges are kept.
/// `pending_for(n)` names the slot `n` after the second retention.
#[doc(hidden)]
#[implements("FR-418-AC-2")]
#[allow(clippy::result_large_err)]
pub fn evaluate_quantity_arithmetic_v2(
    operation: QuantityArithmetic<'_>,
    cursor: &mut Cursor<'_>,
    pending_for: impl FnOnce(u64) -> EventDescriptor,
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<Outcome<Quantity>, QuantityV2Error> {
    let (left, right, add) = match operation {
        QuantityArithmetic::Add(left, right) => (left, right, true),
        QuantityArithmetic::Subtract(left, right) => (left, right, false),
    };
    same_unit(left, right).map_err(QuantityV2Error::IllTyped)?;
    let arithmetic = if add {
        RationalArithmetic::Add(&left.magnitude, &right.magnitude)
    } else {
        RationalArithmetic::Subtract(&left.magnitude, &right.magnitude)
    };
    let overflow = || QuantityV2Error::Order(RationalV2Error::SizeOverflow);
    let bits = crate::numeric::rational_arithmetic_bits(arithmetic)
        .to_u64()
        .ok_or_else(overflow)?;
    let grants = Rational::v2_gcd_capacity_bytes(bits)
        .map(|bytes| bytes.div_ceil(512))
        .zip(Rational::v2_gcd_work_units(bits))
        .and_then(|(capacity, work)| capacity.checked_add(work))
        .ok_or_else(overflow)?;
    let rational_retention = cursor
        .pending()
        .stream_ordinal
        .checked_add(grants)
        .and_then(|ordinal| ordinal.checked_add(1))
        .ok_or_else(overflow)?;
    let unit_retention = EventDescriptor {
        kind: EventKind::ResultRetention,
        stream_ordinal: rational_retention,
        phase_block: None,
        locus: cursor.pending().locus.clone(),
    };
    let outcome = crate::rational::evaluate_rational_arithmetic_v2(
        arithmetic,
        None,
        cursor,
        unit_retention,
        reservation,
    )?;
    Ok(match outcome {
        Outcome::Completed(magnitude) => {
            let next_pending = pending_for(rational_retention.checked_add(1).ok_or_else(overflow)?);
            crate::rational::commit_rational_result_retention(cursor, next_pending)?;
            Outcome::Completed(Quantity::new(magnitude, left.unit.clone()))
        }
        Outcome::Undefined(reason) => Outcome::Undefined(reason),
        Outcome::Refused(reason) => Outcome::Refused(reason),
        Outcome::Incomplete(record) => Outcome::Incomplete(record),
    })
}

/// The cursor schedule of admitting `result` against `target`.
///
/// The cursor is pending at its first event before [`admit_quantity_result_v2`].
/// A result in another unit is ill-typed.
#[doc(hidden)]
#[allow(clippy::result_large_err)]
pub fn admit_quantity_result_v2_schedule(
    result: &Quantity,
    target: &QuantityResultInterval,
) -> Result<crate::RationalOrderV2Schedule, QuantityV2Error> {
    if result.unit != target.unit {
        return Err(QuantityV2Error::IllTyped(IllTyped {
            cause: IllTypedCause::DistinctUnits,
        }));
    }
    Ok(crate::RationalOrderV2Schedule::for_pairs(&[
        (&result.magnitude, &target.min),
        (&result.magnitude, &target.max),
    ])?)
}

/// Check an already converted quantity against its result target through the
/// caller's cursor.
///
/// A quantity in another unit is ill-typed before any grant. Both magnitude
/// orderings are admitted as one cross-product schedule before either is
/// computed. A result outside the target is refused with the target before
/// result retention; an admitted result retains last, as two result units (one
/// per ordering, as the original charges did). `pending_for(n)` names
/// the slot `n` after that retention.
#[doc(hidden)]
#[implements("FR-418-AC-2", "FR-418-AC-4")]
#[allow(clippy::result_large_err)]
pub fn admit_quantity_result_v2(
    result: Quantity,
    target: &QuantityResultInterval,
    cursor: &mut Cursor<'_>,
    pending_for: impl FnOnce(u64) -> EventDescriptor,
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<Outcome<Quantity>, QuantityV2Error> {
    if result.unit != target.unit {
        return Err(QuantityV2Error::IllTyped(IllTyped {
            cause: IllTypedCause::DistinctUnits,
        }));
    }
    let run = crate::rational::order_pairs_v2(
        &[
            (&result.magnitude, &target.min),
            (&result.magnitude, &target.max),
        ],
        cursor,
        pending_for,
        reservation,
        2,
    )?;
    if run.orderings[0].is_lt() || run.orderings[1].is_gt() {
        return Ok(Outcome::Refused(Refusal::BoundedQuantityOutOfDomain {
            target: alloc::boxed::Box::new(target.clone()),
        }));
    }
    run.retain(cursor)?;
    Ok(Outcome::Completed(result))
}

impl QuantityCarrier {
    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn equal_funded<E>(
        &self,
        other: &Self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<bool, crate::ValueFundingError<E>> {
        funding.work(1)?;
        match (self, other) {
            (Self::Decimal(left), Self::Decimal(right)) => left.equal_funded(right, funding),
            (
                Self::Integer {
                    domain: left,
                    rounding: a,
                },
                Self::Integer {
                    domain: right,
                    rounding: b,
                },
            ) => Ok(left.equal_funded(right, funding)? && a == b),
            (Self::Rational(left), Self::Rational(right)) => left.equal_funded(right, funding),
            (Self::Decimal(_), Self::Integer { .. } | Self::Rational(_))
            | (Self::Integer { .. }, Self::Decimal(_) | Self::Rational(_))
            | (Self::Rational(_), Self::Decimal(_) | Self::Integer { .. }) => Ok(false),
        }
    }
}

impl PartialEq for Quantity {
    #[implements("FR-418-AC-1")]
    fn eq(&self, other: &Self) -> bool {
        crate::value_funding::permitting(|funding| self.equal_funded(other, funding))
    }
}

impl PartialEq for QuantityCarrier {
    #[implements("FR-418-AC-1")]
    fn eq(&self, other: &Self) -> bool {
        crate::value_funding::permitting(|funding| self.equal_funded(other, funding))
    }
}

impl PartialEq for CarriedQuantityType {
    #[implements("FR-418-AC-1")]
    fn eq(&self, other: &Self) -> bool {
        crate::value_funding::permitting(|funding| self.equal_funded(other, funding))
    }
}

impl PartialEq for BoundedQuantityType {
    #[implements("FR-418-AC-1")]
    fn eq(&self, other: &Self) -> bool {
        crate::value_funding::permitting(|funding| self.equal_funded(other, funding))
    }
}

impl core::hash::Hash for Quantity {
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        core::hash::Hash::hash(&self.magnitude, state);
        core::hash::Hash::hash(&self.unit, state);
    }
}

impl core::hash::Hash for CarriedQuantityType {
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        core::hash::Hash::hash(&self.unit, state);
        core::hash::Hash::hash(&self.carrier, state);
    }
}

impl core::hash::Hash for BoundedQuantityType {
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        core::hash::Hash::hash(&self.unit, state);
        core::hash::Hash::hash(&self.min, state);
        core::hash::Hash::hash(&self.max, state);
    }
}

impl core::hash::Hash for QuantityCarrier {
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        core::hash::Hash::hash(&core::mem::discriminant(self), state);
        match self {
            Self::Decimal(domain) => core::hash::Hash::hash(domain, state),
            Self::Integer { domain, rounding } => {
                core::hash::Hash::hash(domain, state);
                core::hash::Hash::hash(rounding, state);
            }
            Self::Rational(domain) => core::hash::Hash::hash(domain, state),
        }
    }
}

impl Clone for Quantity {
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn clone(&self) -> Self {
        crate::value_funding::permitting(|funding| funding.copy_quantity(self))
    }
}

#[cfg(test)]
mod tests {
    use ix_trace_rs::trace;

    use super::*;
    use crate::accounting::ScalarLimits;
    use crate::integer::Integer;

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

    fn unit(byte: u8) -> UnitId {
        UnitId::declared(crate::node::NodeKey::fixture(byte))
    }

    /// The bounded target admits exact endpoints and retains its typed
    /// unit and endpoints when an outside result is refused.
    #[trace("TC-942", "FR-395-AC-1", "FR-395-AC-2", "QSpec-FR-322-AC-384")]
    #[test]
    fn bounded_result_checks_inclusive_endpoints_and_refusal_target() {
        let metres = unit(1);
        let min = Rational::from_integer(Integer::from(-1_i64));
        let max = Rational::from_integer(Integer::one());
        let target = QuantityResultInterval::new(metres.clone(), min.clone(), max.clone());

        for boundary in [min.clone(), max.clone()] {
            let result = admit_quantity_result(
                Quantity::new(boundary.clone(), metres.clone()),
                &target,
                &mut generous_meter(),
            )
            .expect("same unit");
            assert_eq!(
                result,
                Outcome::Completed(Quantity::new(boundary, metres.clone()))
            );
        }

        let outside = Quantity::new(Rational::from_integer(Integer::from(2_u64)), metres.clone());
        let refusal =
            admit_quantity_result(outside, &target, &mut generous_meter()).expect("same unit");
        let Outcome::Refused(reason) = &refusal else {
            panic!("outside result must refuse without a value");
        };
        assert_eq!(reason.code(), Some("rational_out_of_domain"));
        assert_eq!(reason.cause(), Some("outside-domain"));
        let Outcome::Refused(Refusal::BoundedQuantityOutOfDomain { target: retained }) = refusal
        else {
            panic!("outside result must refuse without a value");
        };
        assert_eq!(retained.unit(), &metres);
        assert_eq!(retained.min(), &min);
        assert_eq!(retained.max(), &max);

        let lower = Quantity::new(Rational::from_integer(Integer::from(-2_i64)), metres);
        let refusal =
            admit_quantity_result(lower, &target, &mut generous_meter()).expect("same unit");
        let Outcome::Refused(Refusal::BoundedQuantityOutOfDomain { target: retained }) = refusal
        else {
            panic!("lower outside result must refuse");
        };
        assert_eq!(*retained, target);
    }

    /// Reversed bounds remain a distinct empty target and every value refuses.
    #[trace("TC-942", "FR-395-AC-4")]
    #[test]
    fn reversed_result_target_refuses_with_original_endpoints() {
        let metres = unit(1);
        let min = Rational::from_integer(Integer::from(5_u64));
        let max = Rational::from_integer(Integer::from(3_u64));
        let target = QuantityResultInterval::new(metres.clone(), min.clone(), max.clone());
        assert_eq!(target.min(), &min);
        assert_eq!(target.max(), &max);
        for value in [
            Integer::from(2_u64),
            Integer::from(4_u64),
            Integer::from(6_u64),
        ] {
            let result = Quantity::new(Rational::from_integer(value), metres.clone());
            let outcome =
                admit_quantity_result(result, &target, &mut generous_meter()).expect("same unit");
            let Outcome::Refused(Refusal::BoundedQuantityOutOfDomain { target: retained }) =
                outcome
            else {
                panic!("empty target must refuse every value");
            };
            assert_eq!(*retained, target);
        }
    }

    /// An unavailable comparison charge stops before exact multiplication.
    #[trace("TC-942", "FR-395-AC-5")]
    #[test]
    fn bounded_result_comparisons_are_metered() {
        let metres = unit(1);
        let target = QuantityResultInterval::new(
            metres.clone(),
            Rational::from_integer(Integer::from(-1_i64)),
            Rational::from_integer(Integer::one()),
        );
        let mut meter = Meter::new(ScalarLimits {
            integer_bits: 0,
            ..*generous_meter().limits()
        });
        let result = Quantity::new(Rational::from_integer(Integer::one()), metres);
        assert!(matches!(
            admit_quantity_result(result, &target, &mut meter),
            Ok(Outcome::Incomplete(_))
        ));
    }

    /// adding two quantities in the same unit completes with the
    /// summed magnitude in that unit.
    #[test]
    fn same_unit_addition_completes() {
        let metres = unit(1);
        let left = Quantity::new(Rational::from_integer(Integer::one()), metres.clone());
        let right = Quantity::new(Rational::from_integer(Integer::one()), metres.clone());
        let mut meter = generous_meter();
        let outcome =
            evaluate_quantity_arithmetic(QuantityArithmetic::Add(&left, &right), &mut meter)
                .expect("same unit");
        let sum = outcome.completed().expect("charges available");
        assert_eq!(sum.unit(), &metres);
        assert_eq!(
            sum.magnitude(),
            &Rational::from_integer(Integer::from(2_u64))
        );
    }

    /// comparing or adding quantities of different units is
    /// ill-typed with `DistinctUnits`, before any charge.
    #[trace("QSpec-TC-187", "QSpec-FR-142-AC-9")]
    #[test]
    fn distinct_units_are_ill_typed() {
        let metres = Quantity::new(Rational::from_integer(Integer::one()), unit(1));
        let seconds = Quantity::new(Rational::from_integer(Integer::one()), unit(2));
        let mut meter = generous_meter();
        let err =
            compare_quantity(ComparisonOperator::Equal, &metres, &seconds, &mut meter).unwrap_err();
        assert_eq!(err.cause, IllTypedCause::DistinctUnits);
    }

    /// same-unit quantities compare under a generous meter, and a
    /// meter with no `integer_bits` left cannot admit `ordering.operands`,
    /// so the same comparison returns `Outcome::Incomplete` instead
    /// (the metering, proved end to end).
    #[trace("QSpec-TC-187", "QSpec-FR-142-AC-7")]
    #[test]
    fn compare_quantity_charges_and_a_tight_meter_is_incomplete() {
        let metres = unit(1);
        let left = Quantity::new(Rational::from_integer(Integer::one()), metres.clone());
        let right = Quantity::new(Rational::from_integer(Integer::from(2_u64)), metres);

        let mut generous = generous_meter();
        let outcome = compare_quantity(ComparisonOperator::Less, &left, &right, &mut generous)
            .expect("same unit");
        assert!(outcome.completed().expect("charges available"));

        let mut tight = Meter::new(ScalarLimits {
            integer_bits: 0,
            ..*generous.limits()
        });
        let outcome = compare_quantity(ComparisonOperator::Less, &left, &right, &mut tight)
            .expect("same unit");
        assert!(matches!(outcome, Outcome::Incomplete(_)));
    }
}
