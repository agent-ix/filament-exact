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

use crate::bounds::{Bounds, LimitKind, SizeChecks};
use crate::comparison::{ComparisonOperator, IllTyped, IllTypedCause};
use crate::decimal::{DecimalType, RoundingMode};
use crate::identity::UnitId;
use crate::integer::{IntegerDecimalBudget, IntegerError, IntegerInterval};
use crate::numeric::{
    evaluate_rational_arithmetic, rational_ordering_bits_with_traversal, RationalArithmetic,
};
use crate::outcome::{Outcome, Refusal, Stop};
use crate::rational::{Rational, RationalDomain};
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

impl QuantityResultInterval {
    /// Copy the admitted payload under the caller's live owner and cancellation.
    pub fn checked_copy(
        &self,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        crate::value_traversal::bounded(bounds, storage, |context| {
            crate::operation_result::split((|| {
                bounds.check(
                    crate::LimitKind::IntegerBits,
                    self.min().max_part_bits().max(self.max().max_part_bits()),
                )?;
                self.unit().admit_bounds(bounds)?;
                Ok(Self {
                    unit: context.copy_unit(&self.unit)?,
                    min: context.copy_rational(&self.min)?,
                    max: context.copy_rational(&self.max)?,
                })
            })())
        })
    }
}

impl QuantityResultInterval {
    #[implements("FR-418-AC-9")]
    pub(crate) fn clone(&self) -> Self {
        crate::value_traversal::permitting(|traversal| self.copy_with_traversal(traversal))
    }
}

#[cfg(any(test, kani))]
impl Clone for QuantityResultInterval {
    fn clone(&self) -> Self {
        QuantityResultInterval::clone(self)
    }
}

impl QuantityResultInterval {
    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    fn copy_with_traversal<E>(
        &self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Self, crate::OperationError<E>> {
        Ok(Self {
            unit: traversal.copy_unit(&self.unit)?,
            min: traversal.copy_rational(&self.min)?,
            max: traversal.copy_rational(&self.max)?,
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
/// The caller owns the diagnostic locus. Both exact comparisons admit the numeric operands
/// before cross multiplication. A quantity in another unit is ill-typed. A
/// refusal carries the target, never the converted magnitude.
#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
pub fn admit_quantity_result(
    result: Quantity,
    target: &QuantityResultInterval,
    bounds: &Bounds,
) -> Result<Outcome<Quantity>, IllTyped> {
    crate::value_traversal::scalar(bounds, |traversal| {
        admit_result_with_traversal(result, target, bounds, traversal)
    })
}

#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
fn admit_result_with_traversal<E>(
    result: Quantity,
    target: &QuantityResultInterval,
    bounds: &Bounds,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<Result<Outcome<Quantity>, IllTyped>, crate::OperationError<E>> {
    let admission =
        (|| -> Result<Result<Quantity, IllTyped>, crate::operation_result::Failure<E>> {
            result.unit.admit_bounds(bounds)?;
            target.unit.admit_bounds(bounds)?;
            if !result.unit.equal_with_traversal(&target.unit, traversal)? {
                return Ok(Err(IllTyped {
                    cause: IllTypedCause::DistinctUnits,
                }));
            }
            let below =
                order_rationals_with_traversal(&result.magnitude, &target.min, bounds, traversal)?
                    .is_lt();
            let above =
                order_rationals_with_traversal(&result.magnitude, &target.max, bounds, traversal)?
                    .is_gt();
            if below || above {
                let target = target.copy_with_traversal(traversal)?;
                let target = traversal.boxed(target)?;
                return Err(Stop::Semantic(crate::SemanticStop::Refused(
                    Refusal::BoundedQuantityOutOfDomain { target },
                ))
                .into());
            }
            Ok(Ok(result))
        })();
    match crate::operation_result::finish(admission)? {
        Outcome::Completed(value) => Ok(value.map(Outcome::Completed)),
        Outcome::Stopped(stop) => Ok(Ok(Outcome::Stopped(stop))),
    }
}

/// The bounded scalar representation carried by a quantity type.
///
/// The integer carrier stores its rounding mode separately because the
/// integer domain itself has no scale or rounding metadata. Decimal and
/// rational carriers retain their complete declared types, including bounds,
/// scale range and rounding mode where applicable.
#[cfg_attr(any(test, kani), derive(Clone))]
#[derive(Debug, Eq)]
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
#[cfg_attr(any(test, kani), derive(Clone))]
#[derive(Debug, Eq)]
pub struct CarriedQuantityType {
    unit: UnitId,
    carrier: QuantityCarrier,
}

impl CarriedQuantityType {
    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn equal_with_traversal<E>(
        &self,
        other: &Self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<bool, crate::OperationError<E>> {
        Ok(self.unit.equal_with_traversal(&other.unit, traversal)?
            && self
                .carrier
                .equal_with_traversal(&other.carrier, traversal)?)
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
    /// Copy the admitted payload under the caller's live owner and cancellation.
    pub fn checked_copy(
        &self,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        crate::value_traversal::bounded(bounds, storage, |context| {
            crate::operation_result::split((|| {
                bounds.check(
                    crate::LimitKind::IntegerBits,
                    self.magnitude().max_part_bits(),
                )?;
                self.unit().admit_bounds(bounds)?;
                bounds.check(crate::LimitKind::ValueOccurrences, 1)?;
                Ok(context.copy_quantity(self)?)
            })())
        })
    }
}

impl Quantity {
    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn equal_with_traversal<E>(
        &self,
        other: &Self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<bool, crate::OperationError<E>> {
        Ok(self
            .magnitude
            .equal_with_traversal(&other.magnitude, traversal)?
            && self.unit.equal_with_traversal(&other.unit, traversal)?)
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

    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub(crate) fn copy_with_traversal<E>(
        &self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Self, crate::OperationError<E>> {
        Ok(Self {
            magnitude: traversal.copy_rational(&self.magnitude)?,
            unit: traversal.copy_unit(&self.unit)?,
        })
    }

    /// Copy the original magnitude and unit identity through a caller budget.
    #[implements("FR-390-AC-10")]
    pub(crate) fn try_clone_with_budget(
        &self,
        budget: &mut (impl IntegerDecimalBudget + ?Sized),
    ) -> Result<Self, IntegerError> {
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
#[cfg_attr(any(test, kani), derive(Clone))]
#[derive(Debug, Eq)]
pub struct BoundedQuantityType {
    unit: UnitId,
    min: Option<Quantity>,
    max: Option<Quantity>,
}

impl BoundedQuantityType {
    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn equal_with_traversal<E>(
        &self,
        other: &Self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<bool, crate::OperationError<E>> {
        if !self.unit.equal_with_traversal(&other.unit, traversal)? {
            return Ok(false);
        }
        for (left, right) in [(&self.min, &other.min), (&self.max, &other.max)] {
            match (left, right) {
                (Some(left), Some(right)) => {
                    if !left.equal_with_traversal(right, traversal)? {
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
    pub(crate) fn new(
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

    /// Retain endpoints whose units agree with the bounded descriptor.
    pub fn construct(
        unit: UnitId,
        min: Option<Quantity>,
        max: Option<Quantity>,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        crate::value_traversal::bounded(bounds, storage, |context| {
            crate::operation_result::split((|| {
                unit.admit_bounds(bounds)?;
                for endpoint in [&min, &max].into_iter().flatten() {
                    endpoint.unit().admit_bounds(bounds)?;
                    bounds.check(
                        crate::LimitKind::IntegerBits,
                        endpoint.magnitude().max_part_bits(),
                    )?;
                    if !endpoint.unit().equal_with_traversal(&unit, context)? {
                        return Err(crate::Stop::Semantic(
                            crate::SemanticStop::MalformedBoundedQuantityType,
                        )
                        .into());
                    }
                }
                Ok(Self { unit, min, max })
            })())
        })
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
    pub(crate) fn admits_with_traversal<E>(
        &self,
        quantity: &Quantity,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<bool, crate::OperationError<E>> {
        if !quantity
            .unit()
            .equal_with_traversal(&self.unit, traversal)?
        {
            return Ok(false);
        }
        if let Some(min) = &self.min {
            if min
                .magnitude
                .compare_with_traversal(&quantity.magnitude, traversal)?
                .is_gt()
            {
                return Ok(false);
            }
        }
        if let Some(max) = &self.max {
            if quantity
                .magnitude
                .compare_with_traversal(&max.magnitude, traversal)?
                .is_gt()
            {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

/// Add or subtract two quantities in the same unit. Operands in different
/// units are ill-typed. Unit comparison observes the shared cancellation and bounds.
pub fn evaluate_quantity_arithmetic(
    operation: QuantityArithmetic<'_>,
    bounds: &Bounds,
) -> Result<Outcome<Quantity>, IllTyped> {
    let (left, right, add) = match operation {
        QuantityArithmetic::Add(left, right) => (left, right, true),
        QuantityArithmetic::Subtract(left, right) => (left, right, false),
    };
    let same = crate::value_traversal::scalar(bounds, |traversal| {
        crate::operation_result::split((|| {
            left.unit.admit_bounds(bounds)?;
            right.unit.admit_bounds(bounds)?;
            Ok(left.unit.equal_with_traversal(&right.unit, traversal)?)
        })())
    });
    match same {
        Ok(true) => {}
        Ok(false) => {
            return Err(IllTyped {
                cause: IllTypedCause::DistinctUnits,
            })
        }
        Err(stop) => return Ok(Outcome::Stopped(stop)),
    }
    let arithmetic = if add {
        RationalArithmetic::Add(&left.magnitude, &right.magnitude)
    } else {
        RationalArithmetic::Subtract(&left.magnitude, &right.magnitude)
    };
    let outcome = evaluate_rational_arithmetic(arithmetic, None, bounds);
    Ok(match outcome {
        Outcome::Completed(magnitude) => match bounds.admit(SizeChecks::new()) {
            Ok(()) => Outcome::Completed(Quantity::new(magnitude, left.unit.clone())),
            Err(incomplete) => Outcome::Stopped(incomplete),
        },
        Outcome::Stopped(Stop::Semantic(crate::SemanticStop::Undefined(reason))) => {
            Outcome::Stopped(Stop::Semantic(crate::SemanticStop::Undefined(reason)))
        }
        Outcome::Stopped(Stop::Semantic(crate::SemanticStop::Refused(reason))) => {
            Outcome::Stopped(Stop::Semantic(crate::SemanticStop::Refused(reason)))
        }
        Outcome::Stopped(record) => Outcome::Stopped(record),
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

/// Compare same-unit magnitudes under numeric operand and workspace admission.
pub fn compare_quantity(
    operator: ComparisonOperator,
    left: &Quantity,
    right: &Quantity,
    bounds: &Bounds,
) -> Result<Outcome<bool>, IllTyped> {
    crate::value_traversal::scalar(bounds, |traversal| {
        let result = (|| {
            left.unit.admit_bounds(bounds)?;
            right.unit.admit_bounds(bounds)?;
            if !left.unit.equal_with_traversal(&right.unit, traversal)? {
                return Ok(Err(IllTyped {
                    cause: IllTypedCause::DistinctUnits,
                }));
            }
            Ok(Ok(operator.holds(order_rationals_with_traversal(
                &left.magnitude,
                &right.magnitude,
                bounds,
                traversal,
            )?)))
        })();
        match crate::operation_result::finish(result)? {
            Outcome::Completed(result) => Ok(result.map(Outcome::Completed)),
            Outcome::Stopped(stop) => Ok(Ok(Outcome::Stopped(stop))),
        }
    })
}

#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
fn order_rationals_with_traversal<E>(
    left: &Rational,
    right: &Rational,
    bounds: &Bounds,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<core::cmp::Ordering, crate::operation_result::Failure<E>> {
    let bits = left.max_part_bits().max(right.max_part_bits());
    Bounds::admit(
        bounds,
        SizeChecks::new()
            .size(LimitKind::IntegerBits, bits)
            .size(LimitKind::ValueOccurrences, 1),
    )?;

    let ordering = left.compare_with_traversal(right, traversal)?;
    Bounds::admit(bounds, SizeChecks::new())?;
    Ok(ordering)
}

impl QuantityCarrier {
    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn equal_with_traversal<E>(
        &self,
        other: &Self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<bool, crate::OperationError<E>> {
        match (self, other) {
            (Self::Decimal(left), Self::Decimal(right)) => {
                left.equal_with_traversal(right, traversal)
            }
            (
                Self::Integer {
                    domain: left,
                    rounding: a,
                },
                Self::Integer {
                    domain: right,
                    rounding: b,
                },
            ) => Ok(left.equal_with_traversal(right, traversal)? && a == b),
            (Self::Rational(left), Self::Rational(right)) => {
                left.equal_with_traversal(right, traversal)
            }
            (Self::Decimal(_), Self::Integer { .. } | Self::Rational(_))
            | (Self::Integer { .. }, Self::Decimal(_) | Self::Rational(_))
            | (Self::Rational(_), Self::Decimal(_) | Self::Integer { .. }) => Ok(false),
        }
    }
}

impl PartialEq for Quantity {
    #[implements("FR-418-AC-1")]
    fn eq(&self, other: &Self) -> bool {
        self.magnitude == other.magnitude && self.unit == other.unit
    }
}

impl PartialEq for QuantityCarrier {
    #[implements("FR-418-AC-1")]
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Decimal(a), Self::Decimal(b)) => a == b,
            (
                Self::Integer {
                    domain: a,
                    rounding: x,
                },
                Self::Integer {
                    domain: b,
                    rounding: y,
                },
            ) => a == b && x == y,
            (Self::Rational(a), Self::Rational(b)) => a == b,
            _ => false,
        }
    }
}

impl PartialEq for CarriedQuantityType {
    #[implements("FR-418-AC-1")]
    fn eq(&self, other: &Self) -> bool {
        self.unit == other.unit && self.carrier == other.carrier
    }
}

impl PartialEq for BoundedQuantityType {
    #[implements("FR-418-AC-1")]
    fn eq(&self, other: &Self) -> bool {
        self.unit == other.unit && self.min == other.min && self.max == other.max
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

impl Quantity {
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub(crate) fn clone(&self) -> Self {
        crate::value_traversal::permitting(|traversal| traversal.copy_quantity(self))
    }
}

#[cfg(any(test, kani))]
impl Clone for Quantity {
    fn clone(&self) -> Self {
        Quantity::clone(self)
    }
}

#[cfg(test)]
mod tests {
    use ix_trace_rs::trace;

    use super::*;
    use crate::integer::Integer;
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

    fn unit(byte: u8) -> UnitId {
        UnitId::declared(crate::node::NodeKey::fixture(byte))
    }

    #[trace("FR-418-AC-9", "FR-421-AC-1")]
    #[test]
    fn inline_refusals_preserve_their_domains_without_entry_polls() {
        let bounds = Bounds::new(
            *generous_meter().limits(),
            crate::Cancel::observing(|| panic!("inline refusal polled cancellation")),
        );
        let one = Integer::one();
        let interval = IntegerInterval::construct(Integer::zero(), one.clone(), &bounds).unwrap();
        let denominator = IntegerInterval::construct(one.clone(), one.clone(), &bounds).unwrap();
        let domain = RationalDomain::construct(interval, denominator, &bounds).unwrap();
        let value = Rational::from_integer(one);
        let sum = evaluate_rational_arithmetic(
            RationalArithmetic::Add(&value, &value),
            Some(&domain),
            &bounds,
        );
        assert!(matches!(
            sum, Outcome::Stopped(Stop::Semantic(crate::SemanticStop::Refused(
                Refusal::RationalOutOfDomain { target }
            ))) if *target == domain
        ));

        // Use separately constructed identities to exercise comparison of
        // their components as well as copying the refusal metadata.
        let interval =
            QuantityResultInterval::new(unit(1), Rational::from_integer(Integer::zero()), value);
        let outside = Quantity::new(Rational::from_integer(Integer::from(2_i64)), unit(1));
        assert!(matches!(
            admit_quantity_result(outside, &interval, &bounds).unwrap(),
            Outcome::Stopped(Stop::Semantic(crate::SemanticStop::Refused(
                Refusal::BoundedQuantityOutOfDomain { target }
            ))) if *target == interval
        ));
    }

    #[trace("FR-418-AC-9", "FR-419-AC-1")]
    #[test]
    fn retained_quantity_interval_copies_keep_endpoint_leases() {
        use crate::{PhysicalStop, StorageBudget, StorageClass};

        let bounds = generous_meter();
        let wide = Integer::one().shifted_left(192);
        let wider = wide.add(&Integer::one());
        let bytes = (wide.copy_footprint().bytes + wider.copy_footprint().bytes) as u64;
        let interval = QuantityResultInterval::new(
            unit(1),
            Rational::from_integer(wide),
            Rational::from_integer(wider),
        );
        let empty = StorageBudget::new(StorageClass::Retained, 0);
        assert!(matches!(
            interval.checked_copy(&bounds, &empty),
            Err(Stop::Physical(PhysicalStop::WorkspaceLimit { .. }))
        ));
        assert_eq!(empty.live(), 0);
        let owner = StorageBudget::new(StorageClass::Retained, bytes);
        let copy = interval.checked_copy(&bounds, &owner).unwrap();
        assert_eq!(copy, interval);
        assert_eq!(owner.live(), bytes);
        drop(copy);
        assert_eq!(owner.live(), 0);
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
        let Outcome::Stopped(crate::Stop::Semantic(crate::SemanticStop::Refused(reason))) =
            &refusal
        else {
            panic!("outside result must refuse without a value");
        };
        assert_eq!(reason.code(), Some("rational_out_of_domain"));
        assert_eq!(reason.cause(), Some("outside-domain"));
        let Outcome::Stopped(crate::Stop::Semantic(crate::SemanticStop::Refused(
            Refusal::BoundedQuantityOutOfDomain { target: retained },
        ))) = refusal
        else {
            panic!("outside result must refuse without a value");
        };
        assert_eq!(retained.unit(), &metres);
        assert_eq!(retained.min(), &min);
        assert_eq!(retained.max(), &max);

        let lower = Quantity::new(Rational::from_integer(Integer::from(-2_i64)), metres);
        let refusal =
            admit_quantity_result(lower, &target, &mut generous_meter()).expect("same unit");
        let Outcome::Stopped(crate::Stop::Semantic(crate::SemanticStop::Refused(
            Refusal::BoundedQuantityOutOfDomain { target: retained },
        ))) = refusal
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
            let Outcome::Stopped(crate::Stop::Semantic(crate::SemanticStop::Refused(
                Refusal::BoundedQuantityOutOfDomain { target: retained },
            ))) = outcome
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
        let mut meter = Bounds::new(
            ValueLimits {
                integer_bits: 0,
                ..*generous_meter().limits()
            },
            crate::Cancel::new(),
        );
        let result = Quantity::new(Rational::from_integer(Integer::one()), metres);
        assert!(matches!(
            admit_quantity_result(result, &target, &mut meter),
            Ok(Outcome::Stopped(_))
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
    /// so the same comparison returns `Outcome::Stopped` instead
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

        let mut tight = Bounds::new(
            ValueLimits {
                integer_bits: 0,
                ..*generous.limits()
            },
            crate::Cancel::new(),
        );
        let outcome = compare_quantity(ComparisonOperator::Less, &left, &right, &mut tight)
            .expect("same unit");
        assert!(matches!(outcome, Outcome::Stopped(_)));
    }
}
