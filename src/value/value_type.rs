//! `ValueType`'s structural traits, walked without native recursion.
//!
//! A `ValueType` nests through exactly three variants, `Option`,
//! `Collection` and `Map`, and each holds one nested type behind an `Arc`, so a type
//! is a chain whose links are shared: `Clone` is one `Arc` increment and a
//! value of any depth keeps one node per level, not one copy of the chain
//! below it. `PartialEq` and `Hash` follow the chain with a cursor and need
//! no stack at all: each step handles one link's own data
//! (`ValueType::shallow_eq`, `ValueType::shallow_hash`) and moves to
//! `ValueType::child`. `Drop` detaches the links this handle owns one at a
//! time. `Debug` must close each link after its child, so it runs on
//! `Value`'s `Debug` worklist, which holds a constant number of steps per
//! link.
//!
//! Collection and map descriptors own their outer-link comparisons. This
//! cursor then follows their child types without re-entering full descriptor
//! equality, keeping the native call stack bounded.

use crate::ValueFundingError;
use crate::value_funding::{Funding, permitting};
use alloc::{sync::Arc, vec::Vec};
use core::fmt;
use core::hash::{Hash, Hasher};
use ix_trace_rs::implements;

use super::{
    Bracket, CollectionType, DebugWriter, MapType, Step, ValueType, schedule, tuple_steps,
};

impl ValueType {
    /// The one type nested directly in this type, if any.
    fn child(&self) -> Option<&ValueType> {
        match self {
            Self::Option(payload) => Some(payload),
            Self::Collection(collection) => Some(collection.element()),
            Self::Map(map) => Some(map.values()),
            Self::Boolean
            | Self::Integer
            | Self::Uuid
            | Self::String
            | Self::Timestamp
            | Self::Bytes
            | Self::JsonObject
            | Self::ClockReference
            | Self::Int(_)
            | Self::Rational(_)
            | Self::Decimal(_)
            | Self::Float(_)
            | Self::Quantity(_)
            | Self::CarriedQuantity(_)
            | Self::BoundedQuantity(_)
            | Self::Text(_)
            | Self::Enum(_)
            | Self::Composite(_)
            | Self::Reference(_)
            | Self::Population(_) => None,
        }
    }

    /// Whether this type nests no other type.
    pub(crate) fn is_leaf(&self) -> bool {
        self.child().is_none()
    }

    /// The one type nested directly in this type, taken out if this handle
    /// is the only owner of the link that holds it, leaving the leaf
    /// `Boolean` behind without allocating. A link another handle still
    /// shares keeps its nested type: the last handle to drop it detaches it
    /// in turn.
    fn take_unshared_child(&mut self) -> Option<ValueType> {
        match self {
            Self::Option(payload) => Arc::get_mut(payload).map(take_type),
            Self::Collection(collection) => {
                Arc::get_mut(collection).map(|owned| take_type(owned.element_mut()))
            }
            Self::Map(map) => Arc::get_mut(map).map(|owned| take_type(owned.values_mut())),
            Self::Boolean
            | Self::Integer
            | Self::Uuid
            | Self::String
            | Self::Timestamp
            | Self::Bytes
            | Self::JsonObject
            | Self::ClockReference
            | Self::Int(_)
            | Self::Rational(_)
            | Self::Decimal(_)
            | Self::Float(_)
            | Self::Quantity(_)
            | Self::CarriedQuantity(_)
            | Self::BoundedQuantity(_)
            | Self::Text(_)
            | Self::Enum(_)
            | Self::Composite(_)
            | Self::Reference(_)
            | Self::Population(_) => None,
        }
    }

    /// Whether this link and `other`'s agree on variant and on everything
    /// but their nested types.
    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    fn shallow_eq<E>(
        &self,
        other: &Self,
        funding: &mut Funding<'_, E>,
    ) -> Result<bool, ValueFundingError<E>> {
        funding.work(1)?;
        Ok(match (self, other) {
            (Self::Boolean, Self::Boolean)
            | (Self::Integer, Self::Integer)
            | (Self::Uuid, Self::Uuid)
            | (Self::String, Self::String)
            | (Self::Timestamp, Self::Timestamp)
            | (Self::Bytes, Self::Bytes)
            | (Self::JsonObject, Self::JsonObject)
            | (Self::ClockReference, Self::ClockReference)
            | (Self::Option(_), Self::Option(_)) => true,
            (Self::Int(left), Self::Int(right)) => left.equal_funded(right, funding)?,
            (Self::Rational(left), Self::Rational(right)) => left.equal_funded(right, funding)?,
            (Self::Decimal(left), Self::Decimal(right)) => left.equal_funded(right, funding)?,
            (Self::Float(left), Self::Float(right)) => left == right,
            (Self::Quantity(left), Self::Quantity(right)) => left.equal_funded(right, funding)?,
            (Self::CarriedQuantity(left), Self::CarriedQuantity(right)) => {
                left.equal_funded(right, funding)?
            }
            (Self::BoundedQuantity(left), Self::BoundedQuantity(right)) => {
                left.equal_funded(right, funding)?
            }
            (Self::Text(left), Self::Text(right)) => left == right,
            (Self::Enum(left), Self::Enum(right)) => left.equal_funded(right, funding)?,
            (Self::Composite(left), Self::Composite(right)) => {
                left.compare_funded(right, funding)?.is_eq()
            }
            (Self::Collection(left), Self::Collection(right)) => {
                left.same_outer_funded(right, funding)?
            }
            (Self::Map(left), Self::Map(right)) => left.same_outer_funded(right, funding)?,
            (Self::Reference(left), Self::Reference(right)) => {
                left.compare_funded(right, funding)?.is_eq()
            }
            (Self::Population(left), Self::Population(right)) => left == right,
            (
                Self::Boolean
                | Self::Integer
                | Self::Uuid
                | Self::Timestamp
                | Self::Int(_)
                | Self::Rational(_)
                | Self::Decimal(_)
                | Self::Float(_)
                | Self::Quantity(_)
                | Self::CarriedQuantity(_)
                | Self::BoundedQuantity(_)
                | Self::Text(_)
                | Self::String
                | Self::Enum(_)
                | Self::Bytes
                | Self::JsonObject
                | Self::ClockReference
                | Self::Option(_)
                | Self::Composite(_)
                | Self::Collection(_)
                | Self::Map(_)
                | Self::Reference(_)
                | Self::Population(_),
                _,
            ) => false,
        })
    }

    /// Hash this link's variant and everything but its nested type: exactly
    /// what `ValueType::shallow_eq` compares.
    fn shallow_hash<H: Hasher>(&self, state: &mut H) {
        core::mem::discriminant(self).hash(state);
        match self {
            Self::Boolean
            | Self::Integer
            | Self::Uuid
            | Self::String
            | Self::Timestamp
            | Self::Bytes
            | Self::JsonObject
            | Self::ClockReference
            | Self::Option(_) => {}
            Self::Int(interval) => interval.hash(state),
            Self::Rational(domain) => domain.hash(state),
            Self::Decimal(declared) => declared.hash(state),
            Self::Float(declared) => declared.hash(state),
            Self::Quantity(unit) => unit.hash(state),
            Self::CarriedQuantity(carried) => carried.hash(state),
            Self::BoundedQuantity(bounded) => bounded.hash(state),
            Self::Text(declared) => declared.hash(state),
            Self::Enum(shape) => shape.hash(state),
            Self::Composite(declaration) => declaration.hash(state),
            Self::Collection(collection) => {
                collection.kind().hash(state);
                collection.bound().hash(state);
            }
            Self::Map(map) => {
                map.key().hash(state);
                map.bound().hash(state);
            }
            Self::Reference(object_type) => object_type.hash(state),
            Self::Population(maximum) => maximum.hash(state),
        }
    }
}

impl Clone for ValueType {
    /// Copies this link: a nested type is shared, not copied, so the clone
    /// costs one `Arc` increment however deep the chain below it runs.
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    fn clone(&self) -> Self {
        permitting(|funding| self.copy_funded(funding))
    }
}

impl ValueType {
    /// Copy this retained type through the caller's mechanical admission policy.
    ///
    /// This shares the native owner used by `Clone`: separately owned numeric,
    /// enum and identity payloads are copied, while existing shared descriptors
    /// remain shared. Work, initialized lengths and native storage blocks are
    /// requested before their associated actions, using only `before`.
    ///
    /// Returns the original caller error as `ValueFundingError::Policy` on the
    /// first refusal, without later requests; impossible count/layout and native
    /// allocator failures remain `Capacity` and `Allocation`, respectively.
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    pub fn try_clone_with_funding<E>(
        &self,
        before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<Self, ValueFundingError<E>> {
        self.copy_funded(&mut Funding::new(before))
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    pub(crate) fn copy_funded<E>(
        &self,
        funding: &mut Funding<'_, E>,
    ) -> Result<Self, ValueFundingError<E>> {
        funding.work(1)?;
        Ok(match self {
            Self::Boolean => Self::Boolean,
            Self::Integer => Self::Integer,
            Self::Uuid => Self::Uuid,
            Self::String => Self::String,
            Self::Timestamp => Self::Timestamp,
            Self::Bytes => Self::Bytes,
            Self::JsonObject => Self::JsonObject,
            Self::ClockReference => Self::ClockReference,
            Self::Int(interval) => Self::Int(interval.copy_funded(funding)?),
            Self::Rational(domain) => Self::Rational(domain.copy_funded(funding)?),
            Self::Decimal(declared) => Self::Decimal(declared.copy_funded(funding)?),
            Self::Float(declared) => Self::Float(*declared),
            Self::Quantity(unit) => Self::Quantity(funding.copy_unit(unit)?),
            Self::CarriedQuantity(carried) => Self::CarriedQuantity(Arc::clone(carried)),
            Self::BoundedQuantity(bounded) => Self::BoundedQuantity(Arc::clone(bounded)),
            Self::Text(declared) => Self::Text(*declared),
            Self::Enum(shape) => Self::Enum(shape.copy_funded(funding)?),
            Self::Option(payload) => Self::Option(Arc::clone(payload)),
            Self::Composite(declaration) => Self::Composite(declaration.clone()),
            Self::Collection(collection) => Self::Collection(Arc::clone(collection)),
            Self::Map(map) => Self::Map(Arc::clone(map)),
            Self::Reference(object_type) => Self::Reference(object_type.copy_controlled(funding)?),
            Self::Population(maximum) => Self::Population(*maximum),
        })
    }
}

impl ValueType {
    /// Compare retained declared types using exact type identity, admitting
    /// each link and numeric or structural component through the supplied
    /// caller callback. This is the same primitive used by `PartialEq` and
    /// funded membership, and preserves the original typed caller refusal.
    #[implements("FR-418-AC-1", "FR-418-AC-2", "FR-418-AC-3", "FR-418-AC-5")]
    pub fn same_with_funding<E>(
        &self,
        other: &Self,
        funding: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<bool, ValueFundingError<E>> {
        self.equal_funded(other, &mut Funding::new(funding))
    }

    /// Compares the two chains link by link.
    #[implements("FR-418-AC-1", "FR-418-AC-2", "FR-418-AC-5")]
    pub(crate) fn equal_funded<E>(
        &self,
        other: &Self,
        funding: &mut Funding<'_, E>,
    ) -> Result<bool, ValueFundingError<E>> {
        self.equal_funded_with_visit(other, funding, &mut |_, _| Ok(()))
    }

    /// Compare a map's nested value-type chain while admitting each reached
    /// structural type node through `visit` before its funded comparison.
    #[implements("FR-418-AC-1", "FR-418-AC-2", "FR-418-AC-5")]
    pub(crate) fn equal_funded_with_visit<E>(
        &self,
        other: &Self,
        funding: &mut Funding<'_, E>,
        visit: &mut impl FnMut(&ValueType, &ValueType) -> Result<(), ValueFundingError<E>>,
    ) -> Result<bool, ValueFundingError<E>> {
        let (mut left, mut right) = (self, other);
        loop {
            visit(left, right)?;
            if !left.shallow_eq(right, funding)? {
                return Ok(false);
            }
            // `shallow_eq` matched the variants, so both have a child or
            // neither has.
            match (left.child(), right.child()) {
                (Some(next_left), Some(next_right)) => (left, right) = (next_left, next_right),
                _ => return Ok(true),
            }
        }
    }

    /// A conservative funded-work bound for this link's descriptor payload.
    /// Integer endpoints use their stored magnitude widths, so planning does
    /// not materialize or compare arbitrary-size values.
    #[implements("FR-418-AC-2")]
    pub(crate) fn shallow_comparison_work_bound(&self) -> Option<(usize, u64)> {
        fn integer_bound(value: &crate::Integer) -> Option<(usize, u64)> {
            let bits = value.magnitude_bits();
            Some((
                1_usize.checked_add(usize::try_from(bits.div_ceil(32)).ok()?)?,
                bits,
            ))
        }
        fn interval_bound(interval: &crate::IntegerInterval) -> Option<(usize, u64)> {
            let (lower_work, lower_bits) = integer_bound(interval.lower())?;
            let (upper_work, upper_bits) = integer_bound(interval.upper())?;
            (
                lower_work.checked_add(upper_work)?,
                lower_bits.max(upper_bits),
            )
                .into()
        }
        fn rational_bound(value: &crate::Rational) -> Option<(usize, u64)> {
            let numerator = integer_bound(value.numerator())?;
            let denominator = integer_bound(value.denominator())?;
            Some((
                numerator.0.checked_add(denominator.0)?,
                numerator.1.max(denominator.1),
            ))
        }
        fn rational_domain_bound(domain: &crate::RationalDomain) -> Option<(usize, u64)> {
            let numerator = interval_bound(domain.numerator())?;
            let denominator = interval_bound(domain.denominator())?;
            Some((
                numerator.0.checked_add(denominator.0)?,
                numerator.1.max(denominator.1),
            ))
        }
        fn decimal_bound(domain: &crate::DecimalType) -> Option<(usize, u64)> {
            let lower = integer_bound(domain.lower())?;
            let upper = integer_bound(domain.upper())?;
            Some((lower.0.checked_add(upper.0)?, lower.1.max(upper.1)))
        }
        fn unit_bound(unit: &crate::UnitId) -> Option<(usize, u64)> {
            unit.comparison_work_bound()
        }
        fn quantity_bound(value: &crate::Quantity) -> Option<(usize, u64)> {
            let magnitude = rational_bound(value.magnitude())?;
            let unit = unit_bound(value.unit())?;
            Some((magnitude.0.checked_add(unit.0)?, magnitude.1.max(unit.1)))
        }
        fn carrier_bound(carrier: &crate::QuantityCarrier) -> Option<(usize, u64)> {
            let (work, bits) = match carrier {
                crate::QuantityCarrier::Decimal(domain) => decimal_bound(domain)?,
                crate::QuantityCarrier::Integer { domain, .. } => interval_bound(domain)?,
                crate::QuantityCarrier::Rational(domain) => rational_domain_bound(domain)?,
            };
            Some((work.checked_add(1)?, bits))
        }

        let (payload, bits) = match self {
            Self::Int(interval) => interval_bound(interval)?,
            Self::Rational(domain) => rational_domain_bound(domain)?,
            Self::Decimal(declared) => decimal_bound(declared)?,
            Self::Quantity(unit) => unit_bound(unit)?,
            Self::CarriedQuantity(carried) => {
                let unit = unit_bound(carried.unit())?;
                let carrier = carrier_bound(carried.carrier())?;
                (unit.0.checked_add(carrier.0)?, unit.1.max(carrier.1))
            }
            Self::BoundedQuantity(bounded) => {
                let unit = unit_bound(bounded.unit())?;
                let mut work = unit.0;
                let mut bits = unit.1;
                for bound in [bounded.min(), bounded.max()].into_iter().flatten() {
                    let quantity = quantity_bound(bound)?;
                    work = work.checked_add(1)?.checked_add(quantity.0)?;
                    bits = bits.max(quantity.1);
                }
                (work, bits)
            }
            Self::Composite(node) => (node.comparison_work_bound()?, 0),
            Self::Reference(identity) => (identity.comparison_work_bound()?, 0),
            Self::Enum(shape) => (shape.comparison_work_bound()?, 0),
            Self::Boolean
            | Self::Integer
            | Self::Float(_)
            | Self::Text(_)
            | Self::String
            | Self::Bytes
            | Self::JsonObject
            | Self::ClockReference
            | Self::Uuid
            | Self::Timestamp
            | Self::Option(_)
            | Self::Collection(_)
            | Self::Map(_)
            | Self::Population(_) => (0, 0),
        };
        Some((1_usize.checked_add(payload)?, bits))
    }

    #[implements("FR-418-AC-2")]
    pub(crate) fn comparison_census_counts(&self) -> Option<(u64, u64)> {
        let mut occurrences = 0_u64;
        let mut unit_edges = 0_u64;
        let mut add_unit = |unit: &crate::UnitId| -> Option<()> {
            let count = u64::try_from(unit.comparison_census_count()).ok()?;
            unit_edges = unit_edges.checked_add(count)?;
            Some(())
        };
        match self {
            Self::Enum(shape) => {
                occurrences = u64::try_from(shape.comparison_census_count()).ok()?;
            }
            Self::Quantity(unit) => add_unit(unit)?,
            Self::CarriedQuantity(carried) => add_unit(carried.unit())?,
            Self::BoundedQuantity(bounded) => {
                add_unit(bounded.unit())?;
                for quantity in [bounded.min(), bounded.max()].into_iter().flatten() {
                    add_unit(quantity.unit())?;
                }
            }
            _ => {}
        }
        Some((occurrences, unit_edges))
    }
}

impl PartialEq for ValueType {
    #[implements("FR-418-AC-1")]
    fn eq(&self, other: &Self) -> bool {
        permitting(|funding| self.equal_funded(other, funding))
    }
}

impl Hash for ValueType {
    /// Hashes the chain link by link, so equal types hash equal.
    fn hash<H: Hasher>(&self, state: &mut H) {
        let mut link = Some(self);
        while let Some(current) = link {
            current.shallow_hash(state);
            link = current.child();
        }
    }
}

impl Drop for ValueType {
    /// Detaches the links this handle owns one at a time, so each drops with
    /// only a leaf below it and a chain of any depth needs no recursion. A
    /// link another handle shares is only released here, and its last
    /// holder detaches the rest. `Arc::get_mut` refuses a link that has a
    /// `Weak` (this crate makes none), and a concurrent drop of the other
    /// holder between the check and the release makes this handle the last
    /// one: that link then drops through `Arc`'s own release, one nested
    /// call for it, and runs this impl again for what is below.
    fn drop(&mut self) {
        let mut next = self.take_unshared_child();
        while let Some(mut link) = next {
            next = link.take_unshared_child();
        }
    }
}

/// Move the type out of `slot`, leaving the leaf `Boolean`.
fn take_type(slot: &mut ValueType) -> ValueType {
    core::mem::replace(slot, ValueType::Boolean)
}

impl fmt::Debug for ValueType {
    /// Prints what `#[derive(Debug)]` printed, in compact and alternate
    /// mode, from `Value`'s `Debug` worklist instead of recursion. Leaves
    /// print through their own `Debug`. In alternate mode a leaf gets plain
    /// `{:#?}`, so the width, fill, precision and hex flags of the caller's
    /// format spec reach compact-mode leaves only.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        DebugWriter::new(formatter)
            .write(Step::Type(self))
            .map(|_peak| ())
    }
}

/// Push the steps that print one type, outermost name first. A leaf
/// variant's payload prints through its own `Debug`; a nesting variant
/// leaves its closing steps on the worklist while its child prints.
pub(super) fn schedule_type<'a>(stack: &mut Vec<Step<'a>>, value_type: &'a ValueType) {
    let (name, leaf): (&'static str, &'a dyn fmt::Debug) = match value_type {
        ValueType::Boolean => return stack.push(Step::Text("Boolean")),
        ValueType::Integer => return stack.push(Step::Text("Integer")),
        ValueType::Uuid => return stack.push(Step::Text("Uuid")),
        ValueType::String => return stack.push(Step::Text("String")),
        ValueType::Timestamp => return stack.push(Step::Text("Timestamp")),
        ValueType::Bytes => return stack.push(Step::Text("Bytes")),
        ValueType::JsonObject => return stack.push(Step::Text("JsonObject")),
        ValueType::ClockReference => return stack.push(Step::Text("ClockReference")),
        ValueType::Option(payload) => {
            return schedule(stack, tuple_steps("Option", Step::Type(payload)));
        }
        ValueType::Collection(collection) => {
            return schedule(
                stack,
                tuple_steps("Collection", Step::CollectionType(collection)),
            );
        }
        ValueType::Map(map) => {
            return schedule(stack, tuple_steps("Map", Step::MapType(map)));
        }
        ValueType::Int(leaf) => ("Int", leaf),
        ValueType::Rational(leaf) => ("Rational", leaf),
        ValueType::Decimal(leaf) => ("Decimal", leaf),
        ValueType::Float(leaf) => ("Float", leaf),
        ValueType::Quantity(leaf) => ("Quantity", leaf),
        ValueType::CarriedQuantity(leaf) => ("CarriedQuantity", leaf),
        ValueType::BoundedQuantity(leaf) => ("BoundedQuantity", leaf),
        ValueType::Text(leaf) => ("Text", leaf),
        ValueType::Enum(leaf) => ("Enum", leaf),
        ValueType::Composite(leaf) => ("Composite", leaf),
        ValueType::Reference(leaf) => ("Reference", leaf),
        ValueType::Population(leaf) => ("Population", leaf),
    };
    schedule(stack, tuple_steps(name, Step::Leaf(leaf)));
}

/// Push `CollectionType { kind: .., element: .., bound: .. }`, the derived
/// layout, with the element as a `Step::Type`.
pub(super) fn schedule_collection_type<'a>(
    stack: &mut Vec<Step<'a>>,
    collection_type: &'a CollectionType,
) {
    let (kind, element, bound) = collection_type.debug_fields();
    schedule(
        stack,
        [
            Step::Text("CollectionType"),
            Step::Open(Bracket::Brace),
            Step::Text("kind: "),
            Step::Leaf(kind),
            Step::Next,
            Step::Text("element: "),
            Step::Type(element),
            Step::Next,
            Step::Text("bound: "),
            Step::Leaf(bound),
            Step::Close(Bracket::Brace),
        ],
    );
}

/// Push `MapType { key: .., values: .., bound: .. }`, the derived layout,
/// with the key and value types as `Step::Type`.
pub(super) fn schedule_map_type<'a>(stack: &mut Vec<Step<'a>>, map_type: &'a MapType) {
    let (key, values, bound) = map_type.debug_fields();
    schedule(
        stack,
        [
            Step::Text("MapType"),
            Step::Open(Bracket::Brace),
            Step::Text("key: "),
            Step::Type(key),
            Step::Next,
            Step::Text("values: "),
            Step::Type(values),
            Step::Next,
            Step::Text("bound: "),
            Step::Leaf(bound),
            Step::Close(Bracket::Brace),
        ],
    );
}

#[cfg(test)]
mod tests {
    use super::super::{
        CarriedQuantityType, DebugWriter, EffectiveId, EnumShape, FloatType, Integer,
        IntegerInterval, NodeKey, RationalDomain, Step, TextType, UnitId, ValueType, VariantId,
    };
    use crate::collection::{CardinalityBound, CollectionKind, CollectionType};
    use crate::decimal::{DecimalType, RoundingMode};
    use crate::ieee::IeeeWidth;
    use crate::quantity::QuantityCarrier;
    use crate::text::TextProfile;
    use alloc::vec::Vec;
    use core::cell::Cell;
    use core::fmt;
    use core::hash::{Hash, Hasher};
    use ix_trace_rs::trace;
    use std::collections::hash_map::DefaultHasher;

    /// Levels of nesting in the deep types. A recursive walk spends at
    /// least one stack frame per level, so this many levels overflows the
    /// 512 KiB stack [`on_small_stack`] gives each walk.
    const DEEP: usize = 100_000;

    /// Run `walk` on a thread with a 512 KiB stack (TC-735).
    fn on_small_stack(walk: impl FnOnce() + Send + 'static) {
        std::thread::Builder::new()
            .stack_size(512 * 1024)
            .spawn(walk)
            .expect("spawn the walk thread")
            .join()
            .expect("the walk completes without overflowing the stack");
    }

    fn interval(lower: i64, upper: i64) -> IntegerInterval {
        IntegerInterval::new(Integer::from(lower), Integer::from(upper)).expect("ordered")
    }

    fn hash_of(value_type: &ValueType) -> u64 {
        let mut hasher = DefaultHasher::new();
        value_type.hash(&mut hasher);
        hasher.finish()
    }

    /// `DEEP` `Option`s around `Boolean`, built bottom-up by a loop.
    fn deep_option() -> ValueType {
        (0..DEEP).fold(ValueType::Boolean, |inner, _| ValueType::option(inner))
    }

    /// `DEEP` links alternating `Option` and unbounded `Sequence` around
    /// `Boolean`, so both nesting variants are walked deep.
    fn deep_mixed() -> ValueType {
        (0..DEEP).fold(ValueType::Boolean, |inner, level| {
            if level % 2 == 0 {
                ValueType::option(inner)
            } else {
                ValueType::collection(CollectionType::new(CollectionKind::Sequence, inner, None))
            }
        })
    }

    /// One type per variant, plus a bounded collection nested in options.
    fn samples() -> Vec<ValueType> {
        let key = NodeKey::fixture(9);
        let nested = ValueType::option(ValueType::collection(CollectionType::new(
            CollectionKind::Set,
            ValueType::option(ValueType::Int(interval(0, 9))),
            Some(CardinalityBound::new(1, 3).expect("ordered")),
        )));
        vec![
            ValueType::Boolean,
            ValueType::Integer,
            ValueType::Int(interval(-2, 7)),
            ValueType::Rational(
                RationalDomain::new(interval(0, 4), interval(1, 8)).expect("positive"),
            ),
            ValueType::Decimal(
                DecimalType::new(
                    Integer::zero(),
                    Integer::from(100_i64),
                    0,
                    2,
                    RoundingMode::Exact,
                )
                .expect("well formed"),
            ),
            ValueType::Float(FloatType::exact(IeeeWidth::Binary64)),
            ValueType::Quantity(UnitId::declared(key.clone())),
            ValueType::Text(TextType::new(0, 10, TextProfile::UnicodeScalars).expect("bounds")),
            ValueType::String,
            ValueType::Enum(EnumShape::new(false, [VariantId::fixture(3)])),
            ValueType::Composite(key),
            ValueType::Reference(EffectiveId::fixture(6)),
            ValueType::Population(Some(5)),
            ValueType::Population(None),
            ValueType::carried_quantity(CarriedQuantityType::new(
                UnitId::declared(NodeKey::fixture(11)),
                QuantityCarrier::Integer {
                    domain: interval(-2, 2),
                    rounding: RoundingMode::Exact,
                },
            )),
            ValueType::carried_quantity(CarriedQuantityType::new(
                UnitId::declared(NodeKey::fixture(12)),
                QuantityCarrier::Rational(
                    RationalDomain::new(interval(-2, 2), interval(1, 4))
                        .expect("well formed rational carrier"),
                ),
            )),
            ValueType::collection(CollectionType::new(
                CollectionKind::Sequence,
                ValueType::Boolean,
                None,
            )),
            nested,
        ]
    }

    /// A `fmt::Write` sink that counts opening and closing parentheses, so
    /// formatting a deep type needs no buffer the size of its output.
    #[derive(Default)]
    struct ParenCount {
        open: usize,
        close: usize,
    }

    impl fmt::Write for ParenCount {
        fn write_str(&mut self, text: &str) -> fmt::Result {
            for byte in text.bytes() {
                match byte {
                    b'(' => self.open += 1,
                    b')' => self.close += 1,
                    _ => {}
                }
            }
            Ok(())
        }
    }

    /// A 100,000-deep `Option` type clones, compares equal to its clone,
    /// hashes equal to its clone, formats for debug and drops, with its
    /// clone, on a 512 KiB stack.
    #[test]
    #[trace("TC-735", "FR-262-AC-2")]
    fn tc_735_a_deep_option_type_clones_compares_hashes_formats_and_drops() {
        on_small_stack(|| {
            let value_type = deep_option();
            let copy = value_type.clone();
            assert!(value_type == copy);
            assert_eq!(hash_of(&value_type), hash_of(&copy));
            let wrapped = ValueType::option(copy.clone());
            assert!(value_type != wrapped);
            assert_ne!(hash_of(&value_type), hash_of(&wrapped));
            drop(wrapped);

            let mut sink = ParenCount::default();
            fmt::write(&mut sink, format_args!("{value_type:?}")).expect("format");
            assert_eq!(sink.open, DEEP);
            assert_eq!(sink.close, DEEP);

            drop(value_type);
            drop(copy);
        });
    }

    /// `Debug` exposes the value-bearing fields and nested structure without
    /// depending on any particular identity bytes.
    #[test]
    fn value_type_debug_preserves_structure_and_fields() {
        let samples = samples();
        assert_eq!(format!("{:?}", samples[0]), "Boolean");
        assert_eq!(format!("{:?}", samples[1]), "Integer");
        let int = format!("{:?}", samples[2]);
        assert!(int.starts_with("Int(IntegerInterval {"));
        assert!(int.contains("lower: Integer(-2), upper: Integer(7)"));
        let rational = format!("{:?}", samples[3]);
        assert!(rational.starts_with("Rational(RationalDomain {"));
        assert!(
            rational
                .contains("numerator: IntegerInterval { lower: Integer(0), upper: Integer(4) }")
        );
        assert!(
            rational
                .contains("denominator: IntegerInterval { lower: Integer(1), upper: Integer(8) }")
        );
        let decimal = format!("{:?}", samples[4]);
        assert!(decimal.starts_with("Decimal(DecimalType {"));
        assert!(decimal.contains("lower: Integer(0), upper: Integer(100)"));
        assert!(decimal.contains("min_scale: 0, max_scale: 2, rounding: Exact"));
        assert_eq!(
            format!("{:?}", samples[5]),
            "Float(FloatType { width: Binary64, rounding: Exact })"
        );
        assert!(format!("{:?}", samples[6]).starts_with("Quantity(UnitId("));
        assert_eq!(
            format!("{:?}", samples[7]),
            "Text(TextType { min: 0, max: 10, profile: UnicodeScalars })"
        );
        assert_eq!(format!("{:?}", samples[8]), "String");
        assert!(format!("{:?}", samples[9]).contains("ordered: false, variants: [VariantId("));
        assert!(format!("{:?}", samples[10]).starts_with("Composite(NodeKey("));
        assert!(format!("{:?}", samples[11]).starts_with("Reference(EffectiveId("));
        assert_eq!(format!("{:?}", samples[12]), "Population(Some(5))");
        assert_eq!(format!("{:?}", samples[13]), "Population(None)");
        let integer_carried = format!("{:?}", samples[14]);
        assert!(integer_carried.starts_with("CarriedQuantity(CarriedQuantityType {"));
        assert!(integer_carried.contains("carrier: Integer {"));
        let rational_carried = format!("{:?}", samples[15]);
        assert!(rational_carried.starts_with("CarriedQuantity(CarriedQuantityType {"));
        assert!(rational_carried.contains("carrier: Rational("));
        assert_eq!(
            format!("{:?}", samples[16]),
            "Collection(CollectionType { kind: Sequence, element: Boolean, bound: None })"
        );

        let nested = samples.last().expect("samples");
        let compact = format!("{nested:?}");
        assert!(
            compact
                .starts_with("Option(Collection(CollectionType { kind: Set, element: Option(Int(")
        );
        assert!(compact.contains("lower: Integer(0), upper: Integer(9)"));
        assert!(compact.ends_with("bound: Some(CardinalityBound { minimum: 1, maximum: 3 }) }))"));

        let alternate = format!("{nested:#?}");
        assert!(alternate.starts_with("Option(\n    Collection(\n        CollectionType {"));
        assert!(alternate.contains("            element: Option(\n                Int("));
        assert!(
            alternate.contains("                    minimum: 1,\n                    maximum: 3,")
        );
        assert!(alternate.ends_with("        },\n    ),\n)"));
    }

    /// Every sample compares equal to and hashes equal to its clone, and
    /// compares unequal to and hashes differently from every other sample.
    #[test]
    #[trace("TC-735", "FR-262-AC-2")]
    fn tc_735_value_types_equal_and_hash_equal_their_clones_only() {
        let samples = samples();
        for (index, value_type) in samples.iter().enumerate() {
            let copy = value_type.clone();
            assert!(*value_type == copy);
            assert_eq!(hash_of(value_type), hash_of(&copy));
            for (other_index, other) in samples.iter().enumerate() {
                assert_eq!(value_type == other, index == other_index);
                assert_eq!(hash_of(value_type) == hash_of(other), index == other_index);
            }
        }
        let bounded = |maximum| {
            ValueType::collection(CollectionType::new(
                CollectionKind::Set,
                ValueType::Boolean,
                Some(CardinalityBound::new(0, maximum).expect("ordered")),
            ))
        };
        assert!(bounded(3) != bounded(4));
        assert_ne!(hash_of(&bounded(3)), hash_of(&bounded(4)));
    }

    /// A carried quantity's structural type identity includes its unit,
    /// carrier kind and bounds, decimal scale range, and rounding mode.
    #[test]
    #[trace("FR-497-AC-1", "TC-1287")]
    fn carried_quantity_type_identity_includes_its_complete_carrier() {
        let unit = UnitId::declared(NodeKey::fixture(21));
        let other_unit = UnitId::declared(NodeKey::fixture(22));
        let decimal = |lower: i64, upper: i64, min_scale, max_scale, rounding| {
            QuantityCarrier::Decimal(
                DecimalType::new(
                    Integer::from(lower),
                    Integer::from(upper),
                    min_scale,
                    max_scale,
                    rounding,
                )
                .expect("well formed decimal carrier"),
            )
        };
        let integer = |lower, upper, rounding| QuantityCarrier::Integer {
            domain: interval(lower, upper),
            rounding,
        };
        let rational = |numerator_lower, numerator_upper, denominator_lower, denominator_upper| {
            QuantityCarrier::Rational(
                RationalDomain::new(
                    interval(numerator_lower, numerator_upper),
                    interval(denominator_lower, denominator_upper),
                )
                .expect("well formed rational carrier"),
            )
        };
        let carried =
            |unit, carrier| ValueType::carried_quantity(CarriedQuantityType::new(unit, carrier));

        let exact_decimal = carried(unit.clone(), decimal(-100, 100, 2, 4, RoundingMode::Exact));
        let differing = [
            carried(unit.clone(), decimal(-99, 100, 2, 4, RoundingMode::Exact)),
            carried(unit.clone(), decimal(-100, 99, 2, 4, RoundingMode::Exact)),
            carried(unit.clone(), decimal(-100, 100, 1, 4, RoundingMode::Exact)),
            carried(unit.clone(), decimal(-100, 100, 2, 3, RoundingMode::Exact)),
            carried(
                unit.clone(),
                decimal(-100, 100, 2, 4, RoundingMode::NearestEven),
            ),
            carried(unit.clone(), integer(-2, 2, RoundingMode::Exact)),
            carried(
                other_unit.clone(),
                decimal(-100, 100, 2, 4, RoundingMode::Exact),
            ),
        ];

        let clone = exact_decimal.clone();
        assert_eq!(exact_decimal, clone);
        assert_eq!(hash_of(&exact_decimal), hash_of(&clone));
        for other in differing {
            assert_ne!(exact_decimal, other);
        }

        let exact_integer = carried(unit.clone(), integer(-2, 2, RoundingMode::Exact));
        let equal_integer = carried(unit.clone(), integer(-2, 2, RoundingMode::Exact));
        let differing_integer_bounds = carried(unit.clone(), integer(-3, 2, RoundingMode::Exact));
        let differing_integer_rounding =
            carried(unit.clone(), integer(-2, 2, RoundingMode::NearestEven));

        assert_eq!(exact_integer, equal_integer);
        assert_eq!(hash_of(&exact_integer), hash_of(&equal_integer));
        assert_ne!(exact_integer, differing_integer_bounds);
        assert_ne!(exact_integer, differing_integer_rounding);

        let exact_rational = carried(unit.clone(), rational(-3, 7, 1, 12));
        let equal_rational = carried(unit.clone(), rational(-3, 7, 1, 12));
        assert_eq!(exact_rational, equal_rational);
        assert_eq!(hash_of(&exact_rational), hash_of(&equal_rational));
        for differing in [
            carried(unit.clone(), rational(-2, 7, 1, 12)),
            carried(unit.clone(), rational(-3, 6, 1, 12)),
            carried(unit.clone(), rational(-3, 7, 2, 12)),
            carried(unit.clone(), rational(-3, 7, 1, 11)),
            carried(other_unit, rational(-3, 7, 1, 12)),
        ] {
            assert_ne!(exact_rational, differing);
        }
    }

    /// The `Debug` worklist is the one heap stack these walks keep, and it
    /// holds at most a constant number of steps per node of the type being
    /// printed, so the nodes the type was charged for when it was built
    /// bound it. Each `Option` link is one node; each `Collection` link is
    /// two, the `ValueType` and its `CollectionType`.
    #[test]
    #[trace("TC-735", "FR-262-AC-2")]
    fn tc_735_the_debug_worklist_grows_by_a_constant_per_type_node() {
        /// Formats a type through the worklist and records its peak.
        struct Peak<'a>(&'a ValueType, &'a Cell<usize>);

        impl fmt::Debug for Peak<'_> {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.1
                    .set(DebugWriter::new(formatter).write(Step::Type(self.0))?);
                Ok(())
            }
        }

        /// Steps one node leaves on the worklist while its child prints.
        const STEPS_PER_NODE: usize = 3;
        /// Steps of the innermost leaf's own expansion.
        const LEAF_STEPS: usize = 4;

        on_small_stack(|| {
            for (value_type, nodes) in [
                (deep_option(), DEEP + 1),
                // Half the links are collections, of two nodes each.
                (deep_mixed(), DEEP + DEEP / 2 + 1),
            ] {
                let peak = Cell::new(0);
                let mut sink = ParenCount::default();
                fmt::write(&mut sink, format_args!("{:?}", Peak(&value_type, &peak)))
                    .expect("format");
                assert_eq!(sink.open, sink.close);
                assert!(peak.get() >= DEEP, "the worklist holds every open link");
                assert!(peak.get() <= STEPS_PER_NODE * nodes + LEAF_STEPS);
            }
        });
    }
}
