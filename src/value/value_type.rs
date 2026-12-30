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

use crate::value_traversal::{permitting, Traversal};
use crate::OperationError;
use alloc::vec::Vec;
use core::fmt;
use core::hash::{Hash, Hasher};
use ix_trace_rs::implements;

use super::{
    schedule, tuple_steps, Bracket, CollectionType, DebugWriter, MapType, Step, ValueType,
};

impl ValueType {
    /// Copy an admitted descriptor under the caller's current value limits,
    /// live storage owner and cancellation, retaining owners of shared nodes.
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-15", "FR-418-AC-23")]
    pub fn checked_copy(
        &self,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        crate::value_traversal::bounded(bounds, storage, |context| {
            crate::operation_result::split((|| {
                self.admit_descriptor(bounds, context)?;
                Ok(self.copy_with_traversal(context)?)
            })())
        })
    }

    /// Compare borrowed descriptors for exact type identity under the caller's
    /// limits, cancellation and temporary storage owner.
    #[implements("FR-418-AC-1", "FR-418-AC-2", "FR-418-AC-5", "FR-418-AC-34")]
    pub fn try_eq_bounded(
        &self,
        other: &Self,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<bool, crate::Stop> {
        crate::value_traversal::bounded(bounds, storage, |context| {
            crate::operation_result::split((|| {
                self.admit_descriptor(bounds, context)?;
                other.admit_descriptor(bounds, context)?;
                let equal = self.equal_with_traversal(other, context)?;
                Ok(equal)
            })())
        })
    }

    fn admit_descriptor<E>(
        &self,
        bounds: &crate::Bounds,
        traversal: &mut Traversal<'_, E>,
    ) -> Result<(), crate::operation_result::Failure<E>> {
        // Only a map has two children, and its key is necessarily a leaf.
        let mut next = Some(self);
        let mut visited = 0_usize;
        while let Some(node) = next {
            traversal.checkpoint(visited)?;
            visited = visited.saturating_add(1);
            node.admit_node(bounds, traversal)?;
            if let Self::Map(map) = node {
                map.key().admit_node(bounds, traversal)?;
            }
            next = node.child();
        }
        Ok(())
    }

    /// Check the scalar components of one descriptor; callers walk its child links.
    #[implements("FR-418-AC-23", "FR-418-AC-34")]
    pub(super) fn admit_node<E>(
        &self,
        bounds: &crate::Bounds,
        traversal: &mut Traversal<'_, E>,
    ) -> Result<(), crate::operation_result::Failure<E>> {
        // The bit width is known before decimal digit sizing uses scratch.
        let coefficient_bits = |domain: &crate::DecimalType| {
            domain
                .lower()
                .magnitude_bits()
                .max(domain.upper().magnitude_bits())
        };
        let decimal_bits = match self {
            Self::Decimal(domain) => Some(coefficient_bits(domain)),
            Self::CarriedQuantity(quantity) => match quantity.carrier() {
                crate::QuantityCarrier::Decimal(domain) => {
                    Some(coefficient_bits(domain).max(quantity.unit().bound_amounts().1))
                }
                _ => None,
            },
            _ => None,
        };
        if let Some(bits) = decimal_bits {
            bounds.check(crate::LimitKind::IntegerBits, bits)?;
        }
        self.node_measure(traversal)?.check(bounds)?;
        Ok(())
    }
}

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
            Self::Option(payload) => {
                crate::StorageBox::get_mut(payload).map(|owned| take_type(owned.payload_mut()))
            }
            Self::Collection(collection) => {
                crate::StorageBox::get_mut(collection).map(|owned| take_type(owned.element_mut()))
            }
            Self::Map(map) => {
                crate::StorageBox::get_mut(map).map(|owned| take_type(owned.values_mut()))
            }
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
        traversal: &mut Traversal<'_, E>,
    ) -> Result<bool, OperationError<E>> {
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
            (Self::Int(left), Self::Int(right)) => left.equal_with_traversal(right, traversal)?,
            (Self::Rational(left), Self::Rational(right)) => {
                left.equal_with_traversal(right, traversal)?
            }
            (Self::Decimal(left), Self::Decimal(right)) => {
                left.equal_with_traversal(right, traversal)?
            }
            (Self::Float(left), Self::Float(right)) => left == right,
            (Self::Quantity(left), Self::Quantity(right)) => {
                left.equal_with_traversal(right, traversal)?
            }
            (Self::CarriedQuantity(left), Self::CarriedQuantity(right)) => {
                left.equal_with_traversal(right, traversal)?
            }
            (Self::BoundedQuantity(left), Self::BoundedQuantity(right)) => {
                left.equal_with_traversal(right, traversal)?
            }
            (Self::Text(left), Self::Text(right)) => left == right,
            (Self::Enum(left), Self::Enum(right)) => left.equal_with_traversal(right, traversal)?,
            (Self::Composite(left), Self::Composite(right)) => {
                left.compare_with_traversal(right, traversal)?.is_eq()
            }
            (Self::Collection(left), Self::Collection(right)) => {
                left.same_outer_with_traversal(right, traversal)?
            }
            (Self::Map(left), Self::Map(right)) => {
                left.same_outer_with_traversal(right, traversal)?
            }
            (Self::Reference(left), Self::Reference(right)) => {
                left.compare_with_traversal(right, traversal)?.is_eq()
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

impl ValueType {
    /// Copies this link: a nested type is shared, not copied, so the clone
    /// costs one `Arc` increment however deep the chain below it runs.
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub(crate) fn clone(&self) -> Self {
        permitting(|traversal| self.copy_with_traversal(traversal))
    }
}

#[cfg(any(test, kani))]
impl Clone for ValueType {
    fn clone(&self) -> Self {
        ValueType::clone(self)
    }
}

impl ValueType {
    /// Copy independent descriptor fields under the explicit owner and share existing links.
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub(crate) fn copy_with_traversal<E>(
        &self,
        traversal: &mut Traversal<'_, E>,
    ) -> Result<Self, OperationError<E>> {
        Ok(match self {
            Self::Boolean => Self::Boolean,
            Self::Integer => Self::Integer,
            Self::Uuid => Self::Uuid,
            Self::String => Self::String,
            Self::Timestamp => Self::Timestamp,
            Self::Bytes => Self::Bytes,
            Self::JsonObject => Self::JsonObject,
            Self::ClockReference => Self::ClockReference,
            Self::Int(interval) => Self::Int(interval.copy_with_traversal(traversal)?),
            Self::Rational(domain) => Self::Rational(domain.copy_with_traversal(traversal)?),
            Self::Decimal(declared) => Self::Decimal(declared.copy_with_traversal(traversal)?),
            Self::Float(declared) => Self::Float(*declared),
            Self::Quantity(unit) => Self::Quantity(traversal.copy_unit(unit)?),
            Self::CarriedQuantity(carried) => Self::CarriedQuantity(carried.clone()),
            Self::BoundedQuantity(bounded) => Self::BoundedQuantity(bounded.clone()),
            Self::Text(declared) => Self::Text(*declared),
            Self::Enum(shape) => Self::Enum(shape.copy_with_traversal(traversal)?),
            Self::Option(payload) => Self::Option(payload.clone()),
            Self::Composite(declaration) => Self::Composite(declaration.clone()),
            Self::Collection(collection) => Self::Collection(collection.clone()),
            Self::Map(map) => Self::Map(map.clone()),
            Self::Reference(object_type) => Self::Reference(object_type.clone()),
            Self::Population(maximum) => Self::Population(*maximum),
        })
    }
}

impl ValueType {
    /// Compare retained declared types using exact type identity, admitting
    /// each link and numeric or structural component through the supplied
    /// caller callback. This is the same primitive used by `PartialEq` and
    /// builder membership, and preserves the original typed caller refusal.

    /// Compares the two chains link by link.
    #[implements("FR-418-AC-1", "FR-418-AC-2", "FR-418-AC-5")]
    pub(crate) fn equal_with_traversal<E>(
        &self,
        other: &Self,
        traversal: &mut Traversal<'_, E>,
    ) -> Result<bool, OperationError<E>> {
        let (mut left, mut right) = (self, other);
        let mut visited = 0_usize;
        loop {
            traversal.checkpoint(visited)?;
            visited = visited.saturating_add(1);
            if !left.shallow_eq(right, traversal)? {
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
}

impl PartialEq for ValueType {
    #[implements("FR-418-AC-1")]
    fn eq(&self, other: &Self) -> bool {
        let (mut left, mut right) = (self, other);
        loop {
            let same = match (left, right) {
                (Self::Boolean, Self::Boolean)
                | (Self::Integer, Self::Integer)
                | (Self::Uuid, Self::Uuid)
                | (Self::String, Self::String)
                | (Self::Timestamp, Self::Timestamp)
                | (Self::Bytes, Self::Bytes)
                | (Self::JsonObject, Self::JsonObject)
                | (Self::ClockReference, Self::ClockReference)
                | (Self::Option(_), Self::Option(_)) => true,
                (Self::Int(a), Self::Int(b)) => a == b,
                (Self::Rational(a), Self::Rational(b)) => a == b,
                (Self::Decimal(a), Self::Decimal(b)) => a == b,
                (Self::Float(a), Self::Float(b)) => a == b,
                (Self::Quantity(a), Self::Quantity(b)) => a == b,
                (Self::CarriedQuantity(a), Self::CarriedQuantity(b)) => a == b,
                (Self::BoundedQuantity(a), Self::BoundedQuantity(b)) => a == b,
                (Self::Text(a), Self::Text(b)) => a == b,
                (Self::Enum(a), Self::Enum(b)) => a == b,
                (Self::Composite(a), Self::Composite(b)) => a == b,
                (Self::Reference(a), Self::Reference(b)) => a == b,
                (Self::Population(a), Self::Population(b)) => a == b,
                (Self::Collection(a), Self::Collection(b)) => {
                    a.kind() == b.kind() && a.bound() == b.bound()
                }
                (Self::Map(a), Self::Map(b)) => a.key() == b.key() && a.bound() == b.bound(),
                _ => false,
            };
            if !same {
                return false;
            }
            match (left.child(), right.child()) {
                (Some(a), Some(b)) => {
                    left = a;
                    right = b;
                }
                _ => return true,
            }
        }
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
    /// Format the descriptor kind without traversing its shared type graph.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        #[cfg(any(test, kani))]
        {
            return DebugWriter::new(formatter)
                .write(Step::Type(self))
                .map(|_peak| ());
        }
        #[cfg(not(any(test, kani)))]
        {
            let kind = match self {
                Self::Boolean => "Boolean",
                Self::Integer => "Integer",
                Self::Int(_) => "Int",
                Self::Rational(_) => "Rational",
                Self::Decimal(_) => "Decimal",
                Self::Float(_) => "Float",
                Self::Quantity(_) => "Quantity",
                Self::CarriedQuantity(_) => "CarriedQuantity",
                Self::Text(_) => "Text",
                Self::String => "String",
                Self::Bytes => "Bytes",
                Self::JsonObject => "JsonObject",
                Self::ClockReference => "ClockReference",
                Self::Uuid => "Uuid",
                Self::Timestamp => "Timestamp",
                Self::Enum(_) => "Enum",
                Self::Option(_) => "Option",
                Self::Composite(_) => "Composite",
                Self::Collection(_) => "Collection",
                Self::Map(_) => "Map",
                Self::BoundedQuantity(_) => "BoundedQuantity",
                Self::Reference(_) => "Reference",
                Self::Population(_) => "Population",
            };
            formatter.debug_tuple("ValueType").field(&kind).finish()
        }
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
    use crate::collection::{CardinalityBound, CollectionKind, CollectionType, MapType};
    use crate::decimal::{DecimalType, RoundingMode};
    use crate::ieee::IeeeWidth;
    use crate::quantity::{BoundedQuantityType, Quantity, QuantityCarrier};
    use crate::text::TextProfile;
    use crate::{
        Bounds, Cancel, CancelCause, LimitKind, Needed, PhysicalStop, Rational, Stop,
        StorageBudget, StorageClass, ValueLimits,
    };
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

    fn descriptor_limits(integer_bits: u64) -> Bounds {
        Bounds::new(
            ValueLimits {
                integer_bits,
                decimal_digits: 100,
                scale_expansion: 100,
                text_input_bytes: 100,
                text_scalars: 100,
                normalized_scalars: 100,
                unit_edges: 4,
                value_occurrences: 1,
            },
            Cancel::new(),
        )
    }

    #[test]
    #[trace("FR-418-AC-34")]
    fn bounded_descriptor_equality_preserves_nested_quantity_shape() {
        let bounds = descriptor_limits(3);
        let storage = StorageBudget::new(StorageClass::Workspace, 4096);
        let carried = |unit, maximum, rounding| {
            ValueType::option_fixture(ValueType::carried_quantity_fixture(
                CarriedQuantityType::new(
                    UnitId::declared(NodeKey::fixture(unit)),
                    QuantityCarrier::Integer {
                        domain: interval(-2, maximum),
                        rounding,
                    },
                ),
            ))
        };
        let original = carried(1, 7, RoundingMode::Exact);
        for (other, expected) in [
            (carried(1, 7, RoundingMode::Exact), true),
            (carried(2, 7, RoundingMode::Exact), false),
            (carried(1, 6, RoundingMode::Exact), false),
            (carried(1, 7, RoundingMode::NearestEven), false),
        ] {
            assert_eq!(
                original.try_eq_bounded(&other, &bounds, &storage),
                Ok(expected)
            );
        }
        let bounded = |numerator| {
            let unit = UnitId::declared(NodeKey::fixture(1));
            let magnitude =
                Rational::from_parts(&Integer::from(numerator), &Integer::from(3_i64), &bounds)
                    .unwrap();
            ValueType::option_fixture(ValueType::bounded_quantity_fixture(
                BoundedQuantityType::construct(
                    unit.clone(),
                    Some(Quantity::new(magnitude, unit)),
                    None,
                    &bounds,
                    &storage,
                )
                .unwrap(),
            ))
        };
        let first = bounded(-2_i64);
        assert_eq!(
            first.try_eq_bounded(&bounded(-2), &bounds, &storage),
            Ok(true)
        );
        assert_eq!(
            first.try_eq_bounded(&bounded(-1), &bounds, &storage),
            Ok(false)
        );
    }

    #[test]
    #[trace("FR-418-AC-34")]
    fn bounded_descriptor_equality_propagates_limits_storage_and_cancellation() {
        let bounds = descriptor_limits(3);
        let storage = StorageBudget::new(StorageClass::Workspace, 0);
        let narrow = ValueType::option_fixture(ValueType::Int(interval(0, 7)));
        let wide = ValueType::option_fixture(ValueType::Int(interval(0, 8)));
        for (left, right) in [(&narrow, &wide), (&wide, &narrow)] {
            assert!(matches!(
                left.try_eq_bounded(right, &bounds, &storage),
                Err(Stop::ValueLimit {
                    limit: LimitKind::IntegerBits,
                    bound: 3,
                    ..
                })
            ));
        }
        let decimal = |upper| {
            ValueType::Decimal(
                DecimalType::new(Integer::zero(), upper, 0, 1, RoundingMode::Exact).unwrap(),
            )
        };
        let inline = decimal(Integer::from(7_i64));
        assert_eq!(inline.try_eq_bounded(&inline, &bounds, &storage), Ok(true));

        let definition_bounds = descriptor_limits(129);
        let definition_storage = StorageBudget::new(StorageClass::Workspace, 4096);
        let coefficient = Integer::parse_canonical(
            "340282366920938463463374607431768211456",
            &definition_bounds,
        )
        .unwrap();
        let wide_coefficient = decimal(coefficient);
        for (descriptor, bit_ceiling, needed_bits) in [
            (decimal(Integer::from(8_i64)), 3, 4),
            (wide_coefficient.clone(), 128, 129),
        ] {
            let narrow_bounds = descriptor_limits(bit_ceiling);
            let expected = Stop::ValueLimit {
                limit: LimitKind::IntegerBits,
                bound: bit_ceiling,
                needed: Needed::Exact(needed_bits),
            };
            assert_eq!(
                descriptor.try_eq_bounded(&descriptor, &narrow_bounds, &storage),
                Err(expected.clone())
            );
            assert_eq!(
                descriptor.checked_copy(&narrow_bounds, &storage),
                Err(expected)
            );
            assert_eq!(storage.live(), 0);
        }
        assert_eq!(
            wide_coefficient.try_eq_bounded(&wide_coefficient, &definition_bounds, &storage),
            Err(Stop::Physical(PhysicalStop::WorkspaceLimit {
                class: StorageClass::Workspace,
                bound: 0,
                requested: Needed::Exact(4),
            }))
        );
        assert_eq!(storage.live(), 0);

        // Five radix chunks hold 2^128. At the last growth the four old
        // chunks remain live alongside the new five.
        let fit = StorageBudget::new(StorageClass::Workspace, 36);
        assert_eq!(
            wide_coefficient.try_eq_bounded(&wide_coefficient, &definition_bounds, &fit),
            Ok(true)
        );
        assert_eq!(fit.live(), 0);
        let short = StorageBudget::new(StorageClass::Workspace, 35);
        assert_eq!(
            wide_coefficient.try_eq_bounded(&wide_coefficient, &definition_bounds, &short),
            Err(Stop::Physical(PhysicalStop::WorkspaceLimit {
                class: StorageClass::Workspace,
                bound: 35,
                requested: Needed::Exact(36),
            }))
        );
        assert_eq!(short.live(), 0);

        bounds.cancel().cancel(CancelCause::Requested);
        assert_eq!(
            narrow.try_eq_bounded(&narrow, &bounds, &storage),
            Err(Stop::Cancelled {
                cause: CancelCause::Requested
            })
        );
    }

    #[test]
    #[trace("FR-418-AC-1", "FR-418-AC-2", "FR-418-AC-34")]
    fn small_map_descriptor_copy_and_equality_need_no_poll_or_workspace() {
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
        let map_type = MapType::new(ValueType::Integer, ValueType::Boolean, None).unwrap();
        let map = ValueType::map(map_type, &bounds, &storage).unwrap();
        assert_eq!(map.checked_copy(&bounds, &storage).unwrap(), map);
        assert_eq!(map.try_eq_bounded(&map, &bounds, &storage), Ok(true));
        assert_eq!(storage.live(), 0);
    }

    #[test]
    #[trace("FR-418-AC-1", "FR-418-AC-5")]
    fn deep_descriptor_equality_keeps_coarse_cancellation_checkpoints() {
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
        let mut left = ValueType::Integer;
        let mut right = ValueType::Integer;
        for _ in 0..300 {
            left = ValueType::option_fixture(left);
            right = ValueType::option_fixture(right);
        }
        let mut traversal = crate::value_traversal::owned_traversal(&bounds, &storage);
        assert!(matches!(
            left.equal_with_traversal(&right, &mut traversal),
            Err(crate::IdentityCopyError::Cancelled(crate::CancelCause::Requested))
        ));
    }

    #[test]
    #[trace("FR-418-AC-34")]
    fn bounded_descriptor_equality_checks_both_map_keys() {
        let bounds = descriptor_limits(3);
        let zero = StorageBudget::new(StorageClass::Workspace, 0);
        let map = |maximum| {
            ValueType::map_fixture(
                MapType::new(
                    ValueType::Int(interval(0, maximum)),
                    ValueType::Boolean,
                    None,
                )
                .unwrap(),
            )
        };
        assert_eq!(map(7).try_eq_bounded(&map(7), &bounds, &zero), Ok(true));
        let expected = Stop::ValueLimit {
            limit: LimitKind::IntegerBits,
            bound: 3,
            needed: Needed::Exact(4),
        };
        for (left, right) in [(8, 8), (7, 8), (8, 7)] {
            assert_eq!(
                map(left).try_eq_bounded(&map(right), &bounds, &zero),
                Err(expected.clone())
            );
        }
        assert_eq!(zero.live(), 0);
    }

    #[test]
    #[trace("FR-418-AC-34")]
    fn bounded_descriptor_equality_walks_deep_links_on_a_small_stack() {
        on_small_stack(|| {
            let first = deep_mixed();
            let other = first.clone();
            let storage = StorageBudget::new(StorageClass::Workspace, 0);
            assert_eq!(
                first.try_eq_bounded(&other, &descriptor_limits(3), &storage),
                Ok(true)
            );
            assert_eq!(storage.live(), 0);
        });
    }

    fn hash_of(value_type: &ValueType) -> u64 {
        let mut hasher = DefaultHasher::new();
        value_type.hash(&mut hasher);
        hasher.finish()
    }

    /// `DEEP` `Option`s around `Boolean`, built bottom-up by a loop.
    fn deep_option() -> ValueType {
        (0..DEEP).fold(ValueType::Boolean, |inner, _| {
            ValueType::option_fixture(inner)
        })
    }

    /// `DEEP` links alternating `Option` and unbounded `Sequence` around
    /// `Boolean`, so both nesting variants are walked deep.
    fn deep_mixed() -> ValueType {
        (0..DEEP).fold(ValueType::Boolean, |inner, level| {
            if level % 2 == 0 {
                ValueType::option_fixture(inner)
            } else {
                ValueType::collection_fixture(CollectionType::new(
                    CollectionKind::Sequence,
                    inner,
                    None,
                ))
            }
        })
    }

    /// One type per variant, plus a bounded collection nested in options.
    fn samples() -> Vec<ValueType> {
        let key = NodeKey::fixture(9);
        let nested = ValueType::option_fixture(ValueType::collection_fixture(CollectionType::new(
            CollectionKind::Set,
            ValueType::option_fixture(ValueType::Int(interval(0, 9))),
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
            ValueType::carried_quantity_fixture(CarriedQuantityType::new(
                UnitId::declared(NodeKey::fixture(11)),
                QuantityCarrier::Integer {
                    domain: interval(-2, 2),
                    rounding: RoundingMode::Exact,
                },
            )),
            ValueType::carried_quantity_fixture(CarriedQuantityType::new(
                UnitId::declared(NodeKey::fixture(12)),
                QuantityCarrier::Rational(
                    RationalDomain::new(interval(-2, 2), interval(1, 4))
                        .expect("well formed rational carrier"),
                ),
            )),
            ValueType::collection_fixture(CollectionType::new(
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
            let wrapped = ValueType::option_fixture(copy.clone());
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
        assert!(rational
            .contains("numerator: IntegerInterval { lower: Integer(0), upper: Integer(4) }"));
        assert!(rational
            .contains("denominator: IntegerInterval { lower: Integer(1), upper: Integer(8) }"));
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
        assert!(compact
            .starts_with("Option(Collection(CollectionType { kind: Set, element: Option(Int("));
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
            ValueType::collection_fixture(CollectionType::new(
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
        let carried = |unit, carrier| {
            ValueType::carried_quantity_fixture(CarriedQuantityType::new(unit, carrier))
        };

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
