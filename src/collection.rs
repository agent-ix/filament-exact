// SPDX-License-Identifier: AGPL-3.0-or-later
//! Bounded collection construction, membership and canonical order.
//!
//! Collection cardinality is the declared bound, independent of per-value
//! limits and live storage admission. Each source is admitted before grouping;
//! canonical grouping uses admitted index and sorting workspace. Sets and bags
//! retain canonical-key order, while sequences and ordered sets retain their
//! specified supply order. The original cancellation handle reaches nested
//! membership and construction loops.

use alloc::{boxed::Box, vec::Vec};
use core::cmp::Ordering;
use ix_trace_rs::implements;

use crate::bounds::{length_amount, Bounds, LimitKind, SizeChecks};
use crate::equality::{plan_pairs_with_traversal, LeafRelation};
use crate::integer::Integer;
use crate::key::compare_membership_keys_with_traversal;
use crate::operation_result::Failure;
use crate::outcome::{BoundViolation, CheckedInvariantCause, Outcome, Refusal, Stop};
use crate::value::{
    enqueue_children, value_arc_with_traversal, Component, ConstructionCause, ConstructionRefusal,
    Deferred, FramedValue, Value, ValueChildren, ValueType,
};
use crate::value_traversal::{permitting, Traversal};

#[cfg(kani)]
mod sequence_proofs;
#[cfg(kani)]
mod unordered_proofs;

/// A collection kind.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum CollectionKind {
    /// Ordered, duplicates retained.
    Sequence,
    /// Unordered, unique members.
    Set,
    /// Unordered, duplicates retained as multiplicity.
    Bag,
    /// Unique members in first-occurrence order.
    OrderedSet,
}

impl CollectionKind {
    /// Every kind.
    pub const ALL: [Self; 4] = [Self::Sequence, Self::Set, Self::Bag, Self::OrderedSet];

    /// Whether equal occurrences coalesce into one member.
    pub fn is_unique(self) -> bool {
        matches!(self, Self::Set | Self::OrderedSet)
    }

    /// Whether occurrence order is semantic.
    pub fn is_ordered(self) -> bool {
        matches!(self, Self::Sequence | Self::OrderedSet)
    }
}

/// An inclusive declared cardinality bound `[minimum, maximum]`. It counts
/// occurrences for sequences and bags and members for sets and ordered sets.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct CardinalityBound {
    minimum: u64,
    maximum: u64,
}

/// A cardinality bound with `minimum > maximum`.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, thiserror::Error)]
#[error("empty cardinality bound [{minimum}, {maximum}]")]
pub struct EmptyCardinalityBound {
    /// The declared minimum.
    pub minimum: u64,
    /// The declared maximum.
    pub maximum: u64,
}

impl CardinalityBound {
    /// The inclusive bound `[minimum, maximum]`.
    pub fn new(minimum: u64, maximum: u64) -> Result<Self, EmptyCardinalityBound> {
        if minimum > maximum {
            return Err(EmptyCardinalityBound { minimum, maximum });
        }
        Ok(Self { minimum, maximum })
    }

    /// The bound `[0, maximum]`, which is never empty, so this cannot fail.
    pub const fn at_most(maximum: u64) -> Self {
        Self {
            minimum: 0,
            maximum,
        }
    }

    /// The inclusive minimum.
    pub fn minimum(self) -> u64 {
        self.minimum
    }

    /// The inclusive maximum.
    pub fn maximum(self) -> u64 {
        self.maximum
    }

    /// Reports whether `count` falls outside this inclusive bound without charging a bounds.
    pub fn violation(self, count: u64) -> Option<BoundViolation> {
        if count < self.minimum {
            Some(BoundViolation::BelowMinimum)
        } else if count > self.maximum {
            Some(BoundViolation::AboveMaximum)
        } else {
            None
        }
    }
}

/// A collection type `K<T>[min, max]`, or `K<T>` when `bound` is `None`.
/// Two collection types are the same type exactly when kind, element type
/// and bound are all equal, so bound presence is part of type identity
/// (QSpec FR-144-AC-13).
///
/// An absent bound means unbounded, never "unspecified".
#[derive(Eq)]
pub struct CollectionType {
    kind: CollectionKind,
    element: ValueType,
    bound: Option<CardinalityBound>,
    /// The measure of `element`, recorded when a `ValueType` constructor
    /// forms the shared link; a hand-built link leaves it unset and is
    /// measured by walking the descriptor.
    measure: Option<crate::value::Measure>,
}

impl core::fmt::Debug for CollectionType {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("CollectionType")
            .field("kind", &self.kind)
            .field("element", &self.element)
            .field("bound", &self.bound)
            .finish()
    }
}

impl CollectionType {
    /// Copy the admitted payload under the caller's live owner and cancellation.
    pub fn checked_copy(
        &self,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        crate::value_traversal::bounded(bounds, storage, |context| {
            crate::operation_result::split((|| Ok(self.copy_with_traversal(context)?))())
        })
    }
}

impl CollectionType {
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub(crate) fn clone(&self) -> Self {
        crate::value_traversal::permitting(|traversal| self.copy_with_traversal(traversal))
    }
}

#[cfg(any(test, kani))]
impl Clone for CollectionType {
    fn clone(&self) -> Self {
        CollectionType::clone(self)
    }
}

impl CollectionType {
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn copy_with_traversal<E>(
        &self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Self, crate::OperationError<E>> {
        Ok(Self {
            kind: self.kind,
            element: self.element.copy_with_traversal(traversal)?,
            bound: self.bound,
            measure: self.measure,
        })
    }

    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn same_outer_with_traversal<E>(
        &self,
        other: &Self,
        _traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<bool, crate::OperationError<E>> {
        Ok(self.kind == other.kind && self.bound == other.bound)
    }

    #[implements("FR-418-AC-1", "FR-418-AC-2", "FR-418-AC-5")]
    pub(crate) fn equal_with_traversal<E>(
        &self,
        other: &Self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<bool, crate::OperationError<E>> {
        Ok(self.same_outer_with_traversal(other, traversal)?
            && self
                .element
                .equal_with_traversal(&other.element, traversal)?)
    }

    /// `kind<element>[bound]`, or the unbounded `kind<element>` for `None`.
    /// Whether a set, bag or ordered-set element type admits `=` is a check
    /// made above the kernel, against the declaration registry that knows
    /// which types are comparable.
    pub fn new(kind: CollectionKind, element: ValueType, bound: Option<CardinalityBound>) -> Self {
        Self {
            kind,
            element,
            bound,
            measure: None,
        }
    }

    /// Record the measure of the element descriptor for the shared link.
    pub(crate) fn with_measure(mut self, measure: crate::value::Measure) -> Self {
        self.measure = Some(measure);
        self
    }

    /// The recorded measure of the element descriptor, if a constructor set it.
    pub(crate) fn recorded_measure(&self) -> Option<&crate::value::Measure> {
        self.measure.as_ref()
    }

    /// The kind.
    pub fn kind(&self) -> CollectionKind {
        self.kind
    }

    /// The element type.
    pub fn element(&self) -> &ValueType {
        &self.element
    }

    /// The element type, for `ValueType`'s iterative walks to take or
    /// replace in place.
    pub(crate) fn element_mut(&mut self) -> &mut ValueType {
        &mut self.element
    }

    /// Every field, for `ValueType`'s `Debug` to print in the derived
    /// layout. Destructured whole, so a new field is a compile error until
    /// `Debug` prints it.
    pub(crate) fn debug_fields(&self) -> (&CollectionKind, &ValueType, &Option<CardinalityBound>) {
        let Self {
            kind,
            element,
            bound,
            measure: _,
        } = self;
        (kind, element, bound)
    }

    /// The declared bound; `None` for an unbounded collection type.
    pub fn bound(&self) -> Option<CardinalityBound> {
        self.bound
    }
}

/// Whether an occurrence is valid in this collection's declared element slot.
#[implements("FSpec-FR-144-AC-29")]
fn admits_element(collection_type: &CollectionType, value: &Value) -> bool {
    match value {
        Value::UnavailableSequenceOccurrence => collection_type.kind == CollectionKind::Sequence,
        _ => collection_type.element.admits_fixture(value),
    }
}

/// A map type `Map<K, V>[min, max]`, or the unbounded `Map<K, V>`.
///
/// The type carries its key type, its value type and an optional bound. The
/// key type is a type that nests no other type (a leaf such as `Text`, an
/// `Int` or a `Composite`), so the type chain `ValueType` walks without
/// recursion stays a chain. Whether a key type is eligible as a map key is
/// the caller's rule; the kernel keeps the key as declared. A map is not a
/// [`CollectionKind`]: a kind's element is the member, while a map's declared
/// element is the value. Two map types are the same type exactly when the
/// key type, the value type and the bound are equal, and bound presence is
/// part of that identity, as for [`CollectionType`].
#[cfg_attr(any(test, kani), derive(Clone))]
#[derive(Eq)]
pub struct MapType {
    key: ValueType,
    values: ValueType,
    bound: Option<CardinalityBound>,
    /// The measure of `key` and `values`; see [`CollectionType`].
    measure: Option<crate::value::Measure>,
}

impl core::fmt::Debug for MapType {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("MapType")
            .field("key", &self.key)
            .field("values", &self.values)
            .field("bound", &self.bound)
            .finish()
    }
}

/// A completed map value with its admitted entries retained in input order.
pub struct MapValue {
    map_type: MapType,
    entries: Vec<(Value, Value)>,
    occ: Integer,
    measure: crate::value::Measure,
    _storage: Option<crate::StorageLease>,
    drop_frame: Option<Box<crate::drop_queue::DropFrame<ValueChildren>>>,
}

impl MapValue {
    /// The declared map type.
    pub fn map_type(&self) -> &MapType {
        &self.map_type
    }

    /// The map entries in their retained order.
    pub fn entries(&self) -> &[(Value, Value)] {
        &self.entries
    }

    pub(crate) fn measure(&self) -> &crate::value::Measure {
        &self.measure
    }

    /// `occ` of the map.
    pub(crate) fn occ(&self) -> &Integer {
        &self.occ
    }

    /// Every field, for `Value`'s iterative `Debug` implementation.
    #[implements("FR-262-AC-2")]
    pub(crate) fn debug_fields(&self) -> (&MapType, &[(Value, Value)], &Integer) {
        let Self {
            map_type,
            entries,
            occ,
            measure: _,
            _storage: _,
            drop_frame: _,
        } = self;
        (map_type, entries, occ)
    }

    /// Move all keys and values out so a uniquely owned map can be taken
    /// apart without recursive drop glue.
    #[implements("FR-418-AC-4", "FR-418-AC-5")]
    pub(crate) fn take_entries(&mut self) -> Vec<(Value, Value)> {
        core::mem::take(&mut self.entries)
    }
}

impl FramedValue for MapValue {
    #[implements("FR-418-AC-4", "FR-418-AC-5")]
    fn frame(&mut self) -> &mut Option<Box<crate::drop_queue::DropFrame<ValueChildren>>> {
        &mut self.drop_frame
    }
}
impl Drop for MapValue {
    #[implements("FR-418-AC-4", "FR-418-AC-5")]
    fn drop(&mut self) {
        let children = ValueChildren::Entries(self.take_entries(), None, self._storage.take());
        enqueue_children(&mut self.drop_frame, children);
    }
}

/// A map key type that nests another type (`Option`, a collection or a map).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, thiserror::Error)]
#[error("a map key type must not nest another type")]
pub struct NestedMapKey;

impl MapType {
    /// Copy the two admitted descriptor components under a live owner.
    pub fn checked_copy(
        &self,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, Stop> {
        Ok(Self {
            key: self.key.checked_copy(bounds, storage)?,
            values: self.values.checked_copy(bounds, storage)?,
            bound: self.bound,
            measure: None,
        })
    }
}
impl MapType {
    pub(crate) fn clone(&self) -> Self {
        Self {
            key: self.key.clone(),
            values: self.values.clone(),
            bound: self.bound,
            measure: self.measure,
        }
    }
}
impl MapType {
    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn same_outer_with_traversal<E>(
        &self,
        other: &Self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<bool, crate::OperationError<E>> {
        Ok(self.key.equal_with_traversal(&other.key, traversal)? && self.bound == other.bound)
    }

    #[implements("FR-418-AC-1", "FR-418-AC-2", "FR-418-AC-5")]
    pub(crate) fn equal_with_traversal<E>(
        &self,
        other: &Self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<bool, crate::OperationError<E>> {
        Ok(self.same_outer_with_traversal(other, traversal)?
            && self.values.equal_with_traversal(&other.values, traversal)?)
    }

    /// `Map<key, values>[bound]`, or the unbounded `Map<key, values>` for
    /// `None`. Refuses a `key` that nests another type.
    pub fn new(
        key: ValueType,
        values: ValueType,
        bound: Option<CardinalityBound>,
    ) -> Result<Self, NestedMapKey> {
        if !key.is_leaf() {
            return Err(NestedMapKey);
        }
        Ok(Self {
            key,
            values,
            bound,
            measure: None,
        })
    }

    /// Record the measure of the key and value descriptors for the shared link.
    pub(crate) fn with_measure(mut self, measure: crate::value::Measure) -> Self {
        self.measure = Some(measure);
        self
    }

    /// The recorded measure of the key and value descriptors, if set.
    pub(crate) fn recorded_measure(&self) -> Option<&crate::value::Measure> {
        self.measure.as_ref()
    }

    /// The key type.
    pub fn key(&self) -> &ValueType {
        &self.key
    }

    /// The value type.
    pub fn values(&self) -> &ValueType {
        &self.values
    }

    /// The value type, for `ValueType`'s iterative walks to take or
    /// replace in place.
    pub(crate) fn values_mut(&mut self) -> &mut ValueType {
        &mut self.values
    }

    /// Every field, for `ValueType`'s `Debug` to print in the derived
    /// layout. Destructured whole, so a new field is a compile error until
    /// `Debug` prints it.
    pub(crate) fn debug_fields(&self) -> (&ValueType, &ValueType, &Option<CardinalityBound>) {
        let Self {
            key,
            values,
            bound,
            measure: _,
        } = self;
        (key, values, bound)
    }

    /// The declared bound; `None` for an unbounded map type.
    pub fn bound(&self) -> Option<CardinalityBound> {
        self.bound
    }
}

/// Materialize a map from entries whose count and key/value types the caller
/// has already checked. Refuses duplicate keys under the canonical key
/// relation and retains the supplied entry order.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub fn from_admitted_map(
    map_type: MapType,
    entries: Vec<(Value, Value)>,
    bounds: &Bounds,
    storage: &crate::StorageBudget,
) -> Result<Value, Stop> {
    crate::value_traversal::bounded(bounds, storage, |traversal| {
        crate::operation_result::split(from_admitted_map_with_traversal(
            map_type, entries, bounds, traversal,
        ))
    })
}

#[implements("FR-418-AC-20", "FR-421-AC-2")]
fn from_admitted_map_with_traversal<E>(
    map_type: MapType,
    entries: Vec<(Value, Value)>,
    bounds: &Bounds,
    traversal: &mut Traversal<'_, E>,
) -> Result<Value, Failure<E>> {
    let lease = retained_collection_storage::<(Value, Value), E>(traversal, entries.capacity())?;
    for (index, (key, value)) in entries.iter().enumerate() {
        traversal.checkpoint(index)?;
        preflight_value(key, bounds, traversal)?;
        preflight_value(value, bounds, traversal)?;
        if !map_type.key().admits_with_traversal(key, traversal)? {
            return Err(
                Stop::Semantic(crate::SemanticStop::Construction(ConstructionRefusal {
                    component: Component::Element(index),
                    cause: ConstructionCause::TypeMismatch,
                }))
                .into(),
            );
        }
    }
    let mut incomparable = false;
    let ordered = sorted_collection_indices::<Failure<E>, E>(
        entries.len(),
        traversal,
        |left, right, traversal| {
            let order = match compare_membership_keys_with_traversal(
                &entries[left].0,
                &entries[right].0,
                traversal,
            )? {
                Some(order) => order,
                None => {
                    incomparable = true;
                    Ordering::Equal
                }
            };
            Ok(order.then_with(|| left.cmp(&right)))
        },
    )?;
    if incomparable {
        return Err(
            Stop::Semantic(crate::SemanticStop::Construction(ConstructionRefusal {
                component: Component::Element(0),
                cause: ConstructionCause::TypeMismatch,
            }))
            .into(),
        );
    }
    let mut duplicate_index = None;
    let mut start = 0;
    while start < ordered.len() {
        traversal.checkpoint(start)?;
        let mut end = start + 1;
        while end < ordered.len() {
            traversal.checkpoint(end - start)?;
            if compare_membership_keys_with_traversal(
                &entries[ordered[start]].0,
                &entries[ordered[end]].0,
                traversal,
            )? != Some(Ordering::Equal)
            {
                break;
            }
            end += 1;
        }
        if end - start > 1 {
            // Equal keys are ordered by source position above.
            let index = ordered[start + 1];
            duplicate_index =
                Some(duplicate_index.map_or(index, |current: usize| current.min(index)));
        }
        start = end;
    }
    if let Some(index) = duplicate_index {
        return Err(
            Stop::Semantic(crate::SemanticStop::Construction(ConstructionRefusal {
                component: Component::Element(index),
                cause: ConstructionCause::DuplicateMember,
            }))
            .into(),
        );
    }
    bounds.check(LimitKind::ValueOccurrences, length_amount(entries.len()))?;
    let mut occ = traversal.integer_units(1)?;
    for (index, (key, value)) in entries.iter().enumerate() {
        traversal.checkpoint(index)?;
        let key_occ = key.occ_with_traversal(traversal)?;
        let value_occ = value.occ_with_traversal(traversal)?;
        occ = traversal.add(&occ, &key_occ)?;
        occ = traversal.add(&occ, &value_occ)?;
        bounds.check_needed(
            LimitKind::ValueOccurrences,
            occ.to_u64()
                .map_or(crate::Needed::Unrepresentable, crate::Needed::Exact),
        )?;
    }
    bounds.check_needed(
        LimitKind::ValueOccurrences,
        occ.to_u64()
            .map_or(crate::Needed::Unrepresentable, crate::Needed::Exact),
    )?;

    let measure = MapValue::measure_of(&map_type, &entries, entries.capacity(), &occ, traversal)?;
    Ok(Value::Map(value_arc_with_traversal(
        MapValue {
            map_type,
            entries,
            occ,
            measure,
            _storage: lease,
            drop_frame: None,
        },
        traversal,
    )?))
}

/// A completed collection value.
pub struct CollectionValue {
    collection_type: CollectionType,
    elements: Vec<Value>,
    occ: Integer,
    measure: crate::value::Measure,
    _storage: Option<crate::StorageLease>,
    drop_frame: Option<Box<crate::drop_queue::DropFrame<ValueChildren>>>,
}

impl CollectionValue {
    /// The declared collection type.
    pub fn collection_type(&self) -> &CollectionType {
        &self.collection_type
    }

    /// The canonical representation: occurrence order for a sequence,
    /// first-occurrence member order for an ordered set, ascending
    /// canonical key for a set, and ascending key listing each occurrence
    /// for a bag. A sequence's `UnavailableSequenceOccurrence` entries retain
    /// their position and do not carry an element value.
    pub fn elements(&self) -> &[Value] {
        &self.elements
    }

    pub(crate) fn measure(&self) -> &crate::value::Measure {
        &self.measure
    }

    #[implements("FR-379-AC-8")]
    pub(crate) fn elements_capacity(&self) -> usize {
        self.elements.capacity()
    }

    /// `occ` of the collection.
    pub(crate) fn occ(&self) -> &Integer {
        &self.occ
    }

    /// Every field, in declaration order, for `Value`'s hand-written
    /// `Debug`. Destructured whole, so a new field is a compile error here
    /// until `Debug` prints it too.
    #[implements("FR-262-AC-2")]
    pub(crate) fn debug_fields(&self) -> (&CollectionType, &[Value], &Integer) {
        let Self {
            collection_type,
            elements,
            occ,
            measure: _,
            _storage: _,
            drop_frame: _,
        } = self;
        (collection_type, elements, occ)
    }

    /// Move the elements out, leaving none, so a uniquely owned collection
    /// can be taken apart without recursion (`value::drop_nested`).
    #[implements("FR-418-AC-4", "FR-418-AC-5")]
    pub(crate) fn take_elements(&mut self) -> Vec<Value> {
        core::mem::take(&mut self.elements)
    }
}

impl FramedValue for CollectionValue {
    #[implements("FR-418-AC-4", "FR-418-AC-5")]
    fn frame(&mut self) -> &mut Option<Box<crate::drop_queue::DropFrame<ValueChildren>>> {
        &mut self.drop_frame
    }
}
impl Drop for CollectionValue {
    #[implements("FR-418-AC-4", "FR-418-AC-5")]
    fn drop(&mut self) {
        let children = ValueChildren::Values(self.take_elements(), self._storage.take());
        enqueue_children(&mut self.drop_frame, children);
    }
}

/// Crate-private fixture primitive for already-admitted members.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub(crate) fn from_admitted(collection_type: CollectionType, elements: Vec<Value>) -> Value {
    crate::value_traversal::permitting(|traversal| {
        from_admitted_with_traversal(collection_type, elements, traversal)
    })
}

/// Construct a checked collection from an admitted-width slice of integers.
///
/// This is a specialized, checked counterpart to [`form_collection`] for a
/// homogeneous integer slice. It validates the declared element type before
/// charging the original scalar bounds, then applies the same membership,
/// bound and result-retention schedule as `form`. Set and ordered-set
/// duplicates are coalesced; bags retain multiplicity. Unordered results are
/// stored in ascending integer order. The returned collection uses the same
/// `ValueArc` and deferred-drop owner as ordinary construction.
#[implements("FR-418-AC-14")]
pub fn from_admitted_small_ints(
    collection_type: CollectionType,
    raw: &[i64],
    bounds: &Bounds,
    storage: &crate::StorageBudget,
) -> Outcome<Value> {
    Outcome::from_stop(crate::value_traversal::bounded(
        bounds,
        storage,
        |traversal| {
            crate::operation_result::split((|| {
                let mut lease = collection_storage_lease::<Value, _>(traversal, raw.len())?;
                let mut values = traversal.vector(crate::ValueRetention::Temporary, raw.len())?;
                ensure_collection_capacity::<Value, _>(traversal, &mut lease, values.capacity())?;
                for (index, &item) in raw.iter().enumerate() {
                    traversal.checkpoint(index)?;
                    let value = Value::Integer(Integer::from(item));
                    preflight_value(&value, bounds, traversal)?;
                    check_element(&collection_type, &value, index, traversal)?;
                    values.push(value);
                }
                form_admitted_with_traversal(&collection_type, values, bounds, lease, traversal)
            })())
        },
    ))
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn elements_occ_with_traversal<E>(
    elements: &[Value],
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<Integer, crate::OperationError<E>> {
    let mut occ = traversal.integer_units(1)?;
    for (index, element) in elements.iter().enumerate() {
        traversal.checkpoint(index)?;
        let child = element.occ_with_traversal(traversal)?;
        occ = traversal.add(&occ, &child)?;
    }
    Ok(occ)
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn from_admitted_with_traversal<E>(
    collection_type: CollectionType,
    elements: Vec<Value>,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<Value, crate::OperationError<E>> {
    let occ = elements_occ_with_traversal(&elements, traversal)?;
    let measure = CollectionValue::measure_of(
        &collection_type,
        &elements,
        elements.capacity(),
        &occ,
        traversal,
    )?;
    value_arc_with_traversal(
        CollectionValue {
            collection_type,
            elements,
            occ,
            measure,
            _storage: None,
            drop_frame: None,
        },
        traversal,
    )
    .map(Value::Collection)
}

/// Construct a collection from source occurrences, with operand, grouping and cardinality admission.
pub fn construct_collection(
    collection_type: &CollectionType,
    elements: Vec<Deferred<'_>>,
    bounds: &Bounds,
    storage: &crate::StorageBudget,
) -> Outcome<Value> {
    Outcome::from_stop(construct(collection_type, elements, bounds, storage))
}

fn construct(
    collection_type: &CollectionType,
    elements: Vec<Deferred<'_>>,
    bounds: &Bounds,
    storage: &crate::StorageBudget,
) -> Result<Value, Stop> {
    crate::value_traversal::bounded(bounds, storage, |traversal| {
        crate::operation_result::split((|| {
            let _deferred_lease =
                retained_collection_storage::<Deferred<'_>, _>(traversal, elements.capacity())?;
            let mut source_lease = collection_storage_lease::<Value, _>(traversal, elements.len())?;
            let mut occurrences = traversal.vector(crate::ValueRetention::Kept, elements.len())?;
            ensure_collection_capacity::<Value, _>(
                traversal,
                &mut source_lease,
                occurrences.capacity(),
            )?;
            for (index, element) in elements.into_iter().enumerate() {
                traversal.checkpoint(index)?;
                let value = element(bounds).into_stop()?;
                preflight_value(&value, bounds, traversal)?;
                if let Err(error) = check_element(collection_type, &value, index, traversal) {
                    return Err(match error {
                        Failure::Semantic(Stop::Semantic(crate::SemanticStop::Construction(_))) => {
                            Stop::Semantic(crate::SemanticStop::Refused(
                                Refusal::CheckedInvariant {
                                    cause: CheckedInvariantCause::CollectionElementNotAdmitted,
                                },
                            ))
                            .into()
                        }
                        other => other,
                    });
                }
                occurrences.push(value);
            }
            form_admitted_with_traversal(
                collection_type,
                occurrences,
                bounds,
                source_lease,
                traversal,
            )
        })())
    })
}

/// Form a collection while preserving declared membership, cardinality and canonical order.
pub fn form_collection(
    collection_type: &CollectionType,
    occurrences: Vec<Value>,
    bounds: &Bounds,
    storage: &crate::StorageBudget,
) -> Outcome<Value> {
    Outcome::from_stop(crate::value_traversal::bounded(
        bounds,
        storage,
        |traversal| {
            crate::operation_result::split((|| {
                let lease =
                    retained_collection_storage::<Value, _>(traversal, occurrences.capacity())?;
                for (index, value) in occurrences.iter().enumerate() {
                    traversal.checkpoint(index)?;
                    preflight_value(value, bounds, traversal)?;
                    check_element(collection_type, value, index, traversal)?;
                }
                form_admitted_with_traversal(collection_type, occurrences, bounds, lease, traversal)
            })())
        },
    ))
}

fn construction(component: Component, cause: ConstructionCause) -> Stop {
    Stop::Semantic(crate::SemanticStop::Construction(ConstructionRefusal {
        component,
        cause,
    }))
}

fn check_element<E>(
    collection_type: &CollectionType,
    value: &Value,
    index: usize,
    traversal: &mut Traversal<'_, E>,
) -> Result<(), Failure<E>> {
    let admitted = match value {
        Value::UnavailableSequenceOccurrence => collection_type.kind == CollectionKind::Sequence,
        _ => collection_type
            .element
            .admits_with_traversal(value, traversal)?,
    };
    if !admitted {
        return Err(
            construction(Component::Element(index), ConstructionCause::TypeMismatch).into(),
        );
    }
    Ok(())
}

const UNMETERED_COLLECTION_ENTRIES: usize = 8;

enum CollectionIndices {
    Small(Vec<usize>),
    Large(crate::value_traversal::SortedIndices),
}

impl core::ops::Deref for CollectionIndices {
    type Target = [usize];

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Small(indices) => indices,
            Self::Large(indices) => indices,
        }
    }
}

fn retained_collection_storage<T, E>(
    traversal: &crate::value_traversal::Traversal<'_, E>,
    capacity: usize,
) -> Result<Option<crate::StorageLease>, crate::OperationError<E>> {
    collection_storage_lease::<T, E>(traversal, capacity)
}

fn collection_storage_lease<T, E>(
    traversal: &crate::value_traversal::Traversal<'_, E>,
    capacity: usize,
) -> Result<Option<crate::StorageLease>, crate::OperationError<E>> {
    if capacity <= UNMETERED_COLLECTION_ENTRIES {
        return Ok(None);
    }
    traversal.workspace(capacity, core::mem::size_of::<T>())
}

fn ensure_collection_capacity<T, E>(
    traversal: &crate::value_traversal::Traversal<'_, E>,
    lease: &mut Option<crate::StorageLease>,
    capacity: usize,
) -> Result<(), crate::OperationError<E>> {
    if capacity <= UNMETERED_COLLECTION_ENTRIES {
        return Ok(());
    }
    let requested = capacity
        .checked_mul(core::mem::size_of::<T>())
        .ok_or(crate::IdentityCopyError::Capacity {
            requested: usize::MAX,
        })?;
    if let Some(current_lease) = lease.as_ref() {
        let current = usize::try_from(current_lease.bytes()).unwrap_or(usize::MAX);
        if requested > current {
            traversal.grow_workspace(lease, requested - current)?;
        }
    } else {
        *lease = traversal.workspace(capacity, core::mem::size_of::<T>())?;
    }
    Ok(())
}

/// Collections of at most eight entries use a local stable insertion sort so
/// their temporary index buffers do not acquire storage leases. Larger sorts
/// use the shared traversal sorter, which admits both index buffers and
/// checkpoints work.
fn sorted_collection_indices<F, E>(
    count: usize,
    traversal: &mut Traversal<'_, E>,
    mut compare: impl FnMut(usize, usize, &mut Traversal<'_, E>) -> Result<Ordering, F>,
) -> Result<CollectionIndices, F>
where
    F: From<crate::OperationError<E>>,
{
    if count > UNMETERED_COLLECTION_ENTRIES {
        return traversal
            .sorted_indices(count, compare)
            .map(CollectionIndices::Large);
    }

    let bytes = count
        .checked_mul(core::mem::size_of::<usize>())
        .filter(|bytes| *bytes <= isize::MAX as usize)
        .ok_or_else(|| crate::IdentityCopyError::Capacity {
            requested: usize::MAX,
        })?;
    traversal.block(bytes).map_err(F::from)?;
    let mut indices = Vec::new();
    indices
        .try_reserve_exact(count)
        .map_err(|_| crate::IdentityCopyError::Allocation { requested: bytes })?;
    for index in 0..count {
        indices.push(index);
    }

    let mut visited = 0_usize;
    for index in 1..indices.len() {
        let mut at = index;
        while at > 0 {
            traversal.checkpoint(visited).map_err(F::from)?;
            visited = visited.saturating_add(1);
            if compare(indices[at - 1], indices[at], traversal)? != Ordering::Greater {
                break;
            }
            indices.swap(at - 1, at);
            at -= 1;
        }
    }
    Ok(CollectionIndices::Small(indices))
}

fn preflight_value<E>(
    value: &Value,
    bounds: &Bounds,
    traversal: &mut Traversal<'_, E>,
) -> Result<(), Failure<E>> {
    let occ = value.occ_with_traversal(traversal)?;
    bounds.check_needed(
        LimitKind::ValueOccurrences,
        occ.to_u64()
            .map_or(crate::Needed::Unrepresentable, crate::Needed::Exact),
    )?;
    let (_, _payload) = value.retained_bytes_with_traversal(Some(bounds), traversal)?;
    Ok(())
}

/// A caller-owned schema admission check for one collection element.
pub type ElementAdmission<'a> = dyn FnMut(&ValueType, &Value) -> Result<(), ConstructionCause> + 'a;

fn check_authorized_elements<E>(
    collection_type: &CollectionType,
    elements: &[Value],
    bounds: &Bounds,
    authority: &mut ElementAdmission<'_>,
    traversal: &mut Traversal<'_, E>,
) -> Result<(), Failure<E>> {
    for (index, value) in elements.iter().enumerate() {
        traversal.checkpoint(index)?;
        preflight_value(value, bounds, traversal)?;
        check_element(collection_type, value, index, traversal)?;
        if !matches!(value, Value::UnavailableSequenceOccurrence) {
            authority(&collection_type.element, value)
                .map_err(|cause| construction(Component::Element(index), cause))?;
        }
    }
    Ok(())
}

/// Build a typed prestate from completed occurrences in authored order.
pub fn build_typed_prestate(
    collection_type: &CollectionType,
    occurrences: Vec<Value>,
    bounds: &Bounds,
    storage: &crate::StorageBudget,
    authority: Option<&mut ElementAdmission<'_>>,
) -> Outcome<Value> {
    Outcome::from_stop(crate::value_traversal::bounded(
        bounds,
        storage,
        |traversal| {
            crate::operation_result::split((|| {
                let lease =
                    retained_collection_storage::<Value, _>(traversal, occurrences.capacity())?;
                let authority = authority.ok_or_else(|| {
                    construction(
                        Component::Value,
                        ConstructionCause::MissingAdmissionAuthority,
                    )
                })?;
                check_authorized_elements(
                    collection_type,
                    &occurrences,
                    bounds,
                    authority,
                    traversal,
                )?;
                form_admitted_with_traversal(collection_type, occurrences, bounds, lease, traversal)
            })())
        },
    ))
}

/// Inspect a produced collection without replacing or normalizing its value.
pub fn inspect_typed_poststate<'a>(
    collection_type: &CollectionType,
    value: &'a Value,
    bounds: &Bounds,
    storage: &crate::StorageBudget,
    authority: Option<&mut ElementAdmission<'_>>,
) -> Outcome<&'a CollectionValue> {
    Outcome::from_stop(crate::value_traversal::bounded(
        bounds,
        storage,
        |traversal| {
            crate::operation_result::split((|| {
                let Value::Collection(collection) = value else {
                    return Err(
                        construction(Component::Value, ConstructionCause::TypeMismatch).into(),
                    );
                };
                let elements = collection.elements();
                let _source_lease =
                    retained_collection_storage::<Value, _>(traversal, collection.elements_capacity())?;
                if !collection
                    .collection_type()
                    .equal_with_traversal(collection_type, traversal)?
                {
                    return Err(
                        construction(Component::Value, ConstructionCause::TypeMismatch).into(),
                    );
                }
                let authority = authority.ok_or_else(|| {
                    construction(
                        Component::Value,
                        ConstructionCause::MissingAdmissionAuthority,
                    )
                })?;
                check_authorized_elements(collection_type, elements, bounds, authority, traversal)?;
                if collection_type.kind == CollectionKind::OrderedSet {
                    let order = traversal.sorted_indices::<Failure<_>>(
                        elements.len(),
                        |left, right, traversal| {
                            compare_membership_keys_with_traversal(
                                &elements[left],
                                &elements[right],
                                traversal,
                            )?
                            .ok_or_else(|| {
                                Stop::Semantic(crate::SemanticStop::Refused(
                                    Refusal::CheckedInvariant {
                                        cause: CheckedInvariantCause::CanonicalKeyUnavailable,
                                    },
                                ))
                                .into()
                            })
                        },
                    )?;
                    let mut duplicate = None;
                    for (index, pair) in order.windows(2).enumerate() {
                        traversal.checkpoint(index)?;
                        if compare_membership_keys_with_traversal(
                            &elements[pair[0]],
                            &elements[pair[1]],
                            traversal,
                        )? == Some(Ordering::Equal)
                        {
                            let index = pair[0].max(pair[1]);
                            duplicate = Some(duplicate.map_or(index, |old: usize| old.min(index)));
                        }
                    }
                    if let Some(index) = duplicate {
                        return Err(construction(
                            Component::Element(index),
                            ConstructionCause::DuplicateMember,
                        )
                        .into());
                    }
                }
                let count = length_amount(elements.len());
                bounds.check(LimitKind::ValueOccurrences, count)?;
                if let Some(bound) = collection_type.bound {
                    if let Some(violation) = bound.violation(count) {
                        return Err(Stop::Semantic(crate::SemanticStop::Refused(
                            Refusal::CardinalityOutOfBound {
                                violation,
                                kind: collection_type.kind,
                                bound,
                                count,
                            },
                        ))
                        .into());
                    }
                }
                preflight_value(value, bounds, traversal)?;
                Ok(&**collection)
            })())
        },
    ))
}

/// Group caller-typed occurrences using bounded source and workspace admission.
#[implements("FR-418-AC-9")]
pub fn form(
    collection_type: &CollectionType,
    occurrences: Vec<Value>,
    bounds: &Bounds,
    storage: &crate::StorageBudget,
) -> Outcome<Value> {
    Outcome::from_stop(form_stop(
        collection_type,
        occurrences,
        bounds,
        storage,
        None,
    ))
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn form_stop(
    collection_type: &CollectionType,
    occurrences: Vec<Value>,
    bounds: &Bounds,
    storage: &crate::StorageBudget,
    source_lease: Option<crate::StorageLease>,
) -> Result<Value, Stop> {
    crate::value_traversal::bounded(bounds, storage, |traversal| {
        crate::operation_result::split(form_with_traversal(
            collection_type,
            occurrences,
            bounds,
            source_lease,
            traversal,
        ))
    })
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-20")]
fn form_with_traversal<E>(
    collection_type: &CollectionType,
    occurrences: Vec<Value>,
    bounds: &Bounds,
    source_lease: Option<crate::StorageLease>,
    traversal: &mut Traversal<'_, E>,
) -> Result<Value, Failure<E>> {
    let source_lease = match source_lease {
        Some(lease) => Some(lease),
        None => retained_collection_storage::<Value, _>(traversal, occurrences.capacity())?,
    };
    for (index, value) in occurrences.iter().enumerate() {
        traversal.checkpoint(index)?;
        preflight_value(value, bounds, traversal)?;
    }
    form_admitted_with_traversal(
        collection_type,
        occurrences,
        bounds,
        source_lease,
        traversal,
    )
}

fn form_admitted_with_traversal<E>(
    collection_type: &CollectionType,
    occurrences: Vec<Value>,
    bounds: &Bounds,
    source_lease: Option<crate::StorageLease>,
    traversal: &mut Traversal<'_, E>,
) -> Result<Value, Failure<E>> {
    let kind = collection_type.kind;
    let occurrence_count = length_amount(occurrences.len());
    if !kind.is_unique() {
        bounds.check(LimitKind::ValueOccurrences, occurrence_count)?;
    }
    let (elements, lease) = if kind == CollectionKind::Sequence {
        (occurrences, source_lease)
    } else {
        let formed = coalesce_with_traversal(kind, occurrences, bounds, traversal)?;
        drop(source_lease);
        formed
    };
    let count = if kind.is_unique() {
        length_amount(elements.len())
    } else {
        occurrence_count
    };
    bound_and_retain_with_traversal(collection_type, elements, count, lease, bounds, traversal)
}

/// Form caller-grouped occurrences under the bounded cardinality and retention contract.
#[implements("FR-418-AC-9")]
pub fn form_grouped(
    collection_type: &CollectionType,
    elements: Vec<Value>,
    bounds: &Bounds,
    storage: &crate::StorageBudget,
) -> Outcome<Value> {
    Outcome::from_stop(form_grouped_stop(
        collection_type,
        elements,
        bounds,
        storage,
    ))
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn form_grouped_stop(
    collection_type: &CollectionType,
    elements: Vec<Value>,
    bounds: &Bounds,
    storage: &crate::StorageBudget,
) -> Result<Value, Stop> {
    crate::value_traversal::bounded(bounds, storage, |traversal| {
        crate::operation_result::split(form_grouped_with_traversal(
            collection_type,
            elements,
            bounds,
            traversal,
        ))
    })
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn form_grouped_with_traversal<E>(
    collection_type: &CollectionType,
    elements: Vec<Value>,
    bounds: &Bounds,
    traversal: &mut Traversal<'_, E>,
) -> Result<Value, Failure<E>> {
    let lease = retained_collection_storage::<Value, _>(traversal, elements.capacity())?;
    for (index, value) in elements.iter().enumerate() {
        traversal.checkpoint(index)?;
        preflight_value(value, bounds, traversal)?;
    }
    let count = length_amount(elements.len());
    bound_and_retain_with_traversal(collection_type, elements, count, lease, bounds, traversal)
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn bound_and_retain_with_traversal<E>(
    collection_type: &CollectionType,
    mut elements: Vec<Value>,
    count: u64,
    lease: Option<crate::StorageLease>,
    bounds: &Bounds,
    traversal: &mut Traversal<'_, E>,
) -> Result<Value, Failure<E>> {
    let kind = collection_type.kind;
    Bounds::admit(
        bounds,
        SizeChecks::new().size(LimitKind::ValueOccurrences, count),
    )?;
    if let Some(bound) = collection_type.bound {
        if let Some(violation) = bound.violation(count) {
            return Err(Stop::Semantic(crate::SemanticStop::Refused(
                Refusal::CardinalityOutOfBound {
                    violation,
                    kind,
                    bound,
                    count,
                },
            ))
            .into());
        }
    }
    if !kind.is_ordered() {
        sort_by_key_with_traversal(&mut elements, traversal)?;
    }
    let occ = elements_occ_with_traversal(&elements, traversal)?;
    let size = traversal.copy_integer(&occ)?;
    Bounds::admit(
        bounds,
        SizeChecks::new().exact_size(LimitKind::ValueOccurrences, size),
    )?;
    let collection_type = collection_type.copy_with_traversal(traversal)?;
    let measure = CollectionValue::measure_of(
        &collection_type,
        &elements,
        elements.capacity(),
        &occ,
        traversal,
    )?;
    Ok(Value::Collection(value_arc_with_traversal(
        CollectionValue {
            collection_type,
            elements,
            occ,
            measure,
            _storage: lease,
            drop_frame: None,
        },
        traversal,
    )?))
}

/// Retention-order membership and multiplicity use one shared engine.
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-20")]
fn coalesce_with_traversal<E>(
    kind: CollectionKind,
    occurrences: Vec<Value>,
    bounds: &Bounds,
    traversal: &mut Traversal<'_, E>,
) -> Result<(Vec<Value>, Option<crate::StorageLease>), Failure<E>> {
    // Key equality determines contiguous candidate groups. The merge sort is
    // stable, so the first source occurrence owns each group's retained value.
    let order = sorted_collection_indices::<Failure<E>, E>(
        occurrences.len(),
        traversal,
        |left, right, traversal| {
            compare_membership_keys_with_traversal(
                &occurrences[left],
                &occurrences[right],
                traversal,
            )?
            .ok_or_else(|| {
                Stop::Semantic(crate::SemanticStop::Refused(Refusal::CheckedInvariant {
                    cause: CheckedInvariantCause::CanonicalKeyUnavailable,
                }))
                .into()
            })
        },
    )?;
    let mut counts_lease = collection_storage_lease::<usize, E>(traversal, occurrences.len())?;
    let mut counts = traversal.vector(crate::ValueRetention::Temporary, occurrences.len())?;
    ensure_collection_capacity::<usize, E>(traversal, &mut counts_lease, counts.capacity())?;
    for index in 0..occurrences.len() {
        traversal.checkpoint(index)?;
        counts.push(0_usize);
    }
    let mut start = 0;
    let mut distinct = 0_u64;
    while start < order.len() {
        let representative = order[start];
        let mut end = start + 1;
        while end < order.len() {
            traversal.checkpoint(end - start)?;
            if !member_equal_with_traversal(
                &occurrences[order[end]],
                &occurrences[representative],
                bounds,
                traversal,
            )? {
                break;
            }
            end += 1;
        }
        distinct = distinct.checked_add(1).ok_or(Stop::ValueLimit {
            limit: LimitKind::ValueOccurrences,
            bound: bounds.limits().value_occurrences,
            needed: crate::Needed::Unrepresentable,
        })?;
        if kind.is_unique() {
            bounds.check(LimitKind::ValueOccurrences, distinct)?;
        }
        counts[representative] = if kind == CollectionKind::Bag {
            end - start
        } else {
            1
        };
        start = end;
    }
    let retained = if kind == CollectionKind::Bag {
        occurrences.len()
    } else {
        usize::try_from(distinct).map_err(|_| crate::IdentityCopyError::Capacity {
            requested: usize::MAX,
        })?
    };
    let mut output_lease = collection_storage_lease::<Value, E>(traversal, retained)?;
    let mut elements = traversal.vector(crate::ValueRetention::Kept, retained)?;
    ensure_collection_capacity::<Value, E>(traversal, &mut output_lease, elements.capacity())?;
    for (index, member) in occurrences.into_iter().enumerate() {
        traversal.checkpoint(index)?;
        let multiplicity = counts[index];
        if multiplicity == 0 {
            continue;
        }
        for duplicate in 1..multiplicity {
            traversal.checkpoint(duplicate)?;
            // A duplicate carries the new leaf's own lease or shares its retained node.
            let copy = member.copy_with_traversal(traversal)?;
            elements.push(copy);
        }
        elements.push(member);
    }
    Ok((elements, output_lease))
}

/// Compare two admitted collection members using the membership relation.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub fn member_equal(
    candidate: &Value,
    member: &Value,
    bounds: &Bounds,
    storage: &crate::StorageBudget,
) -> Outcome<bool> {
    crate::value_traversal::bounded(bounds, storage, |traversal| {
        crate::operation_result::finish(member_equal_with_traversal(
            candidate, member, bounds, traversal,
        ))
    })
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn member_equal_stop(
    candidate: &Value,
    member: &Value,
    bounds: &Bounds,
    storage: &crate::StorageBudget,
) -> Result<bool, Stop> {
    crate::value_traversal::bounded(bounds, storage, |traversal| {
        crate::operation_result::split(member_equal_with_traversal(
            candidate, member, bounds, traversal,
        ))
    })
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn member_equal_with_traversal<E>(
    candidate: &Value,
    member: &Value,
    bounds: &Bounds,
    traversal: &mut Traversal<'_, E>,
) -> Result<bool, Failure<E>> {
    let candidate_occ = candidate.occ_with_traversal(traversal)?;
    let member_occ = member.occ_with_traversal(traversal)?;
    let maximum = if candidate_occ
        .compare_with_traversal(&member_occ, traversal)?
        .is_lt()
    {
        &member_occ
    } else {
        &candidate_occ
    };
    let size = traversal.copy_integer(maximum)?;
    Bounds::admit(
        bounds,
        SizeChecks::new().exact_size(LimitKind::ValueOccurrences, size),
    )?;
    // The retained member owns the required universe, as in the legacy relation.
    let plan = plan_pairs_with_traversal(
        member,
        candidate,
        LeafRelation::Membership,
        Some(bounds),
        traversal,
    )?;
    Ok(plan)
}

/// Stable ascending canonical order; all index storage is admitted natively.
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-13")]
fn sort_by_key_with_traversal<E>(
    elements: &mut [Value],
    traversal: &mut Traversal<'_, E>,
) -> Result<(), Failure<E>> {
    let order = sorted_collection_indices::<Failure<E>, E>(
        elements.len(),
        traversal,
        |left, right, traversal| {
            compare_membership_keys_with_traversal(&elements[left], &elements[right], traversal)?
                .ok_or_else(|| {
                    Stop::Semantic(crate::SemanticStop::Refused(Refusal::CheckedInvariant {
                        cause: CheckedInvariantCause::CanonicalKeyUnavailable,
                    }))
                    .into()
                })
        },
    )?;
    let mut inverse_lease = collection_storage_lease::<usize, E>(traversal, order.len())?;
    let mut inverse = traversal.vector::<usize>(crate::ValueRetention::Temporary, order.len())?;
    ensure_collection_capacity::<usize, E>(traversal, &mut inverse_lease, inverse.capacity())?;
    for index in 0..order.len() {
        traversal.checkpoint(index)?;
        inverse.push(0);
    }
    for (destination, source) in order.iter().copied().enumerate() {
        traversal.checkpoint(destination)?;
        inverse[source] = destination;
    }
    let mut visited = 0_usize;
    for index in 0..inverse.len() {
        while inverse[index] != index {
            traversal.checkpoint(visited)?;
            visited = visited.saturating_add(1);
            let other = inverse[index];
            elements.swap(index, other);
            inverse.swap(index, other);
        }
    }
    Ok(())
}

impl PartialEq for CollectionType {
    #[implements("FR-418-AC-1")]
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind && self.bound == other.bound && self.element == other.element
    }
}

impl PartialEq for MapType {
    #[implements("FR-418-AC-1")]
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key && self.values == other.values && self.bound == other.bound
    }
}

#[cfg(test)]
mod tests {
    use ix_trace_rs::trace;

    use super::*;
    use crate::integer::IntegerInterval;
    use crate::ValueLimits;

    #[test]
    fn small_collection_type_copy_does_not_poll_or_reserve() {
        let cancel = crate::Cancel::new();
        cancel.cancel(crate::CancelCause::Requested);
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
        let storage = crate::StorageBudget::new(crate::StorageClass::Workspace, 0);
        let collection = CollectionType::new(CollectionKind::Sequence, ValueType::Integer, None);
        assert_eq!(
            collection.checked_copy(&bounds, &storage).unwrap(),
            collection
        );
        assert_eq!(storage.live(), 0);
    }

    pub(super) fn generous_meter() -> Bounds {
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

    /// an empty bound `[0, 3]` admits an empty sequence with zero
    /// occurrences retained.
    #[test]
    fn empty_sequence_within_bound_completes() {
        let bound = CardinalityBound::new(0, 3).unwrap();
        let collection_type =
            CollectionType::new(CollectionKind::Sequence, ValueType::Integer, Some(bound));
        let mut meter = generous_meter();
        let outcome = form_collection(
            &collection_type,
            vec![],
            &mut meter,
            &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
        );
        let value = outcome.completed().expect("within bound");
        assert_eq!(value.occ_fixture(), Integer::one());
    }

    /// A supplied unavailable occurrence keeps its sequence position and
    /// contributes to cardinality while carrying no nested value occurrence.
    #[trace("FSpec-TC-1482", "FSpec-FR-144-AC-29")]
    #[test]
    fn sequence_preserves_an_unavailable_occurrence_position() {
        let bound = CardinalityBound::new(0, 3).expect("ordered bound");
        let collection_type =
            CollectionType::new(CollectionKind::Sequence, ValueType::Integer, Some(bound));
        let unavailable = Value::unavailable_sequence_occurrence();
        assert!(!ValueType::Integer.admits_fixture(&unavailable));
        let value = form_collection(
            &collection_type,
            vec![Value::Integer(Integer::one()), unavailable],
            &mut generous_meter(),
            &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
        )
        .completed()
        .expect("two occurrences fit the bound");
        let Value::Collection(collection) = &value else {
            panic!("the completed value is a collection");
        };
        assert_eq!(collection.elements().len(), 2);
        assert!(matches!(
            collection.elements(),
            [Value::Integer(_), Value::UnavailableSequenceOccurrence]
        ));
        assert_eq!(collection.occ(), &Integer::from(2_i64));
        assert!(ValueType::collection_fixture(collection_type).admits_fixture(&value));
    }

    /// The marker is a sequence position, never a set member value.
    #[trace("FSpec-TC-1482", "FSpec-FR-144-AC-29")]
    #[test]
    fn non_sequence_collections_refuse_an_unavailable_occurrence() {
        for kind in [
            CollectionKind::Set,
            CollectionKind::Bag,
            CollectionKind::OrderedSet,
        ] {
            let collection_type = CollectionType::new(kind, ValueType::Integer, None);
            let refusal = form_collection(
                &collection_type,
                vec![Value::unavailable_sequence_occurrence()],
                &mut generous_meter(),
                &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
            )
            .into_stop()
            .expect_err("a non-sequence collection cannot carry an unavailable member");
            assert_eq!(
                refusal,
                construction(Component::Element(0), ConstructionCause::TypeMismatch)
            );
        }
    }

    /// An unavailable sequence position counts against the upper cardinality bound.
    #[trace("FSpec-TC-1482", "FSpec-FR-144-AC-29")]
    #[test]
    fn sequence_with_unavailable_occurrence_refuses_above_maximum() {
        let bound = CardinalityBound::new(0, 3).expect("ordered bound");
        let collection_type =
            CollectionType::new(CollectionKind::Sequence, ValueType::Integer, Some(bound));
        let result = form_collection(
            &collection_type,
            vec![
                Value::Integer(Integer::one()),
                Value::Integer(Integer::from(2_i64)),
                Value::Integer(Integer::from(3_i64)),
                Value::unavailable_sequence_occurrence(),
            ],
            &mut generous_meter(),
            &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
        );
        assert!(matches!(
            result,
            Outcome::Stopped(crate::Stop::Semantic(crate::SemanticStop::Refused(
                Refusal::CardinalityOutOfBound {
                    kind: CollectionKind::Sequence,
                    violation: BoundViolation::AboveMaximum,
                    count: 4,
                    ..
                }
            )))
        ));
    }

    /// Trace: FR-369-AC-2
    #[test]
    fn evaluated_element_outside_its_type_reports_exact_cause() {
        let collection_type =
            CollectionType::new(CollectionKind::Sequence, ValueType::Integer, None);
        let elements: Vec<Deferred<'_>> =
            vec![Box::new(|_| Outcome::Completed(Value::Boolean(true)))];
        assert!(matches!(
            construct_collection(
                &collection_type,
                elements,
                &mut generous_meter(),
                &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30)
            ),
            Outcome::Stopped(crate::Stop::Semantic(crate::SemanticStop::Refused(
                Refusal::CheckedInvariant {
                    cause: CheckedInvariantCause::CollectionElementNotAdmitted,
                }
            )))
        ));
    }

    /// A set's canonical float order follows the membership key.
    #[trace("TC-194", "FR-144-AC-6", "FR-144-AC-25", "FR-149-AC-26")]
    #[test]
    fn grouped_float_members_are_sorted_by_membership_key() {
        use crate::ieee::{FloatType, IeeeValue, IeeeWidth};

        let collection_type = CollectionType::new(
            CollectionKind::Set,
            ValueType::Float(FloatType::exact(IeeeWidth::Binary32)),
            None,
        );
        let members = vec![
            Value::Float(IeeeValue::binary32(0)),
            Value::Float(IeeeValue::binary32(0x3f80_0000)),
        ];
        let value = form_grouped(
            &collection_type,
            members,
            &mut generous_meter(),
            &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
        )
        .completed()
        .expect("float members have a totalOrder membership key");
        let Value::Collection(value) = value else {
            panic!("grouped result is a collection");
        };
        assert!(matches!(
            value.elements(),
            [Value::Float(zero), Value::Float(one)]
                if zero.bits() == 0 && one.bits() == 0x3f80_0000
        ));
    }

    /// forming a sequence past its declared maximum is refused with
    /// `AboveMaximum` and no collection is materialized.
    #[trace("QSpec-TC-189", "QSpec-FR-144-AC-3")]
    #[test]
    fn sequence_above_maximum_is_refused() {
        let bound = CardinalityBound::new(0, 1).unwrap();
        let collection_type =
            CollectionType::new(CollectionKind::Sequence, ValueType::Integer, Some(bound));
        let occurrences = vec![
            Value::Integer(Integer::one()),
            Value::Integer(Integer::one()),
        ];
        let mut meter = generous_meter();
        let outcome = form_collection(
            &collection_type,
            occurrences,
            &mut meter,
            &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
        );
        assert!(matches!(
            outcome,
            Outcome::Stopped(crate::Stop::Semantic(crate::SemanticStop::Refused(
                Refusal::CardinalityOutOfBound {
                    violation: BoundViolation::AboveMaximum,
                    ..
                }
            )))
        ));
    }

    fn integers(count: u64) -> Vec<Value> {
        (0..count)
            .map(|index| Value::Integer(Integer::from(index)))
            .collect()
    }

    fn integer_collection_type(kind: CollectionKind, maximum: u64) -> CollectionType {
        CollectionType::new(
            kind,
            ValueType::Integer,
            Some(CardinalityBound::at_most(maximum)),
        )
    }

    fn assert_same_integer_collection_outcome(
        actual: Outcome<Value>,
        expected: Outcome<Value>,
        context: &str,
    ) {
        match (actual, expected) {
            (
                Outcome::Completed(Value::Collection(actual)),
                Outcome::Completed(Value::Collection(expected)),
            ) => {
                assert_eq!(
                    actual.collection_type(),
                    expected.collection_type(),
                    "{context}"
                );
                assert_eq!(actual.occ(), expected.occ(), "{context}");
                assert_eq!(
                    actual.elements().len(),
                    expected.elements().len(),
                    "{context}"
                );
                for (actual, expected) in actual.elements().iter().zip(expected.elements()) {
                    let (Value::Integer(actual), Value::Integer(expected)) = (actual, expected)
                    else {
                        panic!("integer constructor produced a non-integer element: {context}");
                    };
                    assert_eq!(actual, expected, "{context}");
                }
            }
            (
                Outcome::Stopped(crate::Stop::Semantic(crate::SemanticStop::Refused(actual))),
                Outcome::Stopped(crate::Stop::Semantic(crate::SemanticStop::Refused(expected))),
            ) => {
                assert_eq!(actual, expected, "{context}");
            }
            (Outcome::Stopped(actual), Outcome::Stopped(expected)) => {
                assert_eq!(actual, expected, "{context}");
            }
            (actual, expected) => {
                panic!("different outcomes for {context}: {actual:?} vs {expected:?}")
            }
        }
    }

    /// `from_admitted_small_ints` retains the ordinary collection semantics
    /// and the exact scalar charge schedule for every collection kind.
    #[trace("TC-968", "FR-418-AC-14")]
    #[test]
    fn checked_small_integer_constructor_matches_form_collection() {
        let inputs: [&[i64]; 9] = [
            &[],
            &[7],
            &[3, 1, 2],
            &[3, 1, 2, 4],
            &[2, 1, 2],
            &[7, 7],
            &[i64::MAX, i64::MIN],
            &[-1, 0],
            &[2, 1, 1],
        ];
        for kind in CollectionKind::ALL {
            for raw in inputs {
                let expected_type = integer_collection_type(kind, 3);
                let actual_type = integer_collection_type(kind, 3);
                let mut expected_meter = generous_meter();
                let mut actual_meter = generous_meter();
                let expected = form_collection(
                    &expected_type,
                    raw.iter()
                        .copied()
                        .map(|value| Value::Integer(Integer::from(value)))
                        .collect(),
                    &mut expected_meter,
                    &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
                );
                let actual = from_admitted_small_ints(
                    actual_type,
                    raw,
                    &mut actual_meter,
                    &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
                );
                assert_same_integer_collection_outcome(
                    actual,
                    expected,
                    &format!("kind={kind:?}, input={raw:?}"),
                );
            }
        }
    }

    /// The checked constructor validates the integer interval before making
    /// any semantic charge, then preserves `form_collection`'s exact
    /// first-incomplete result for the scalar charge schedule.
    #[trace("TC-968", "FR-418-AC-14")]
    #[trace("TC-968", "FR-418-AC-14")]
    #[trace("TC-968", "FR-418-AC-14")]
    #[test]
    fn checked_small_integer_constructor_bounds_unique_members_and_occurrences() {
        let raw = [1, 1, 2, 3];
        for kind in CollectionKind::ALL {
            let collection_type = integer_collection_type(kind, 3);
            let outcome = from_admitted_small_ints(
                collection_type,
                &raw,
                &mut generous_meter(),
                &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
            );
            match kind {
                CollectionKind::Set | CollectionKind::OrderedSet => {
                    assert!(matches!(
                        outcome,
                        Outcome::Completed(Value::Collection(ref value))
                            if value.elements().len() == 3
                    ));
                }
                CollectionKind::Sequence | CollectionKind::Bag => {
                    assert!(matches!(
                        outcome,
                        Outcome::Stopped(crate::Stop::Semantic(crate::SemanticStop::Refused(Refusal::CardinalityOutOfBound {
                            kind: actual_kind,
                            count: 4,
                            violation: BoundViolation::AboveMaximum,
                            ..
                        }))) if actual_kind == kind
                    ));
                }
            }
        }
    }

    #[trace("TC-968", "FR-418-AC-14")]
    #[test]
    fn checked_small_integer_constructor_uses_each_kind_canonical_order() {
        let expected: [(CollectionKind, &[u64]); 4] = [
            (CollectionKind::Sequence, &[2, 1, 2]),
            (CollectionKind::OrderedSet, &[2, 1]),
            (CollectionKind::Set, &[1, 2]),
            (CollectionKind::Bag, &[1, 2, 2]),
        ];
        for (kind, expected_elements) in expected {
            let value = from_admitted_small_ints(
                integer_collection_type(kind, 3),
                &[2, 1, 2],
                &mut generous_meter(),
                &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
            )
            .completed()
            .expect("three entries fit the bound for each kind");
            let Value::Collection(value) = value else {
                panic!("the constructor returns a collection");
            };
            let actual: Vec<u64> = value
                .elements()
                .iter()
                .map(|element| {
                    let Value::Integer(integer) = element else {
                        panic!("the integer constructor retains only integers");
                    };
                    integer
                        .to_u64()
                        .expect("expected a nonnegative small integer")
                })
                .collect();
            assert_eq!(actual, expected_elements, "kind={kind:?}");
        }
    }

    #[test]
    fn small_collection_and_map_formation_do_not_reserve_workspace_or_poll_per_member() {
        use alloc::sync::Arc;
        use core::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

        let polls = Arc::new(AtomicUsize::new(0));
        let observed = Arc::clone(&polls);
        let cancel = crate::Cancel::observing(move || {
            observed.fetch_add(1, AtomicOrdering::Relaxed);
        });
        let bounds = Bounds::new(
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
            cancel,
        );
        let no_storage = crate::StorageBudget::new(crate::StorageClass::Workspace, 0);
        let collection_type =
            CollectionType::new(CollectionKind::Sequence, ValueType::Integer, None);
        let collection = form_collection(
            &collection_type,
            (0..8)
                .map(|value| Value::Integer(Integer::from(value as i64)))
                .collect(),
            &bounds,
            &no_storage,
        )
        .completed()
        .expect("small sequence formation needs no workspace lease");
        assert!(matches!(collection, Value::Collection(_)));
        let sequence_polls = polls.load(AtomicOrdering::Relaxed);

        let map_type = MapType::new(ValueType::Integer, ValueType::Integer, None).unwrap();
        let map = from_admitted_map(
            map_type,
            vec![
                (
                    Value::Integer(Integer::from(2_i64)),
                    Value::Integer(Integer::one()),
                ),
                (
                    Value::Integer(Integer::one()),
                    Value::Integer(Integer::from(2_i64)),
                ),
            ],
            &bounds,
            &no_storage,
        )
        .expect("small map formation needs no workspace lease");
        assert!(matches!(map, Value::Map(_)));
        let total_polls = polls.load(AtomicOrdering::Relaxed);
        assert_eq!(sequence_polls, 0, "small sequence construction polled");
        assert_eq!(
            total_polls - sequence_polls,
            0,
            "small map construction polled"
        );
    }

    #[test]
    fn collection_admission_uses_actual_capacity_for_large_retained_buffers() {
        let sequence_type = CollectionType::new(CollectionKind::Sequence, ValueType::Integer, None);
        let mut oversized = Vec::with_capacity(257);
        oversized.push(Value::Integer(Integer::one()));
        let no_storage = crate::StorageBudget::new(crate::StorageClass::Workspace, 0);
        assert!(matches!(
            form_collection(
                &sequence_type,
                oversized,
                &mut generous_meter(),
                &no_storage,
            ),
            Outcome::Stopped(crate::Stop::Physical(
                crate::PhysicalStop::WorkspaceLimit { .. }
            ))
        ));
        assert_eq!(no_storage.live(), 0);

        let no_storage = crate::StorageBudget::new(crate::StorageClass::Workspace, 0);
        assert!(matches!(
            from_admitted_small_ints(
                sequence_type,
                &[1; 257],
                &mut generous_meter(),
                &no_storage,
            ),
            Outcome::Stopped(crate::Stop::Physical(
                crate::PhysicalStop::WorkspaceLimit { .. }
            ))
        ));
        assert_eq!(no_storage.live(), 0);

        let map_type = MapType::new(ValueType::Integer, ValueType::Integer, None).unwrap();
        let mut oversized_entries = Vec::with_capacity(257);
        oversized_entries.push((
            Value::Integer(Integer::one()),
            Value::Integer(Integer::one()),
        ));
        assert!(matches!(
            from_admitted_map(
                map_type,
                oversized_entries,
                &mut generous_meter(),
                &crate::StorageBudget::new(crate::StorageClass::Workspace, 0),
            ),
            Err(crate::Stop::Physical(_))
        ));
    }

    #[test]
    fn large_deferred_collection_admission_precedes_destination_and_producers() {
        use alloc::sync::Arc;
        use core::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

        let collection_type =
            CollectionType::new(CollectionKind::Sequence, ValueType::Integer, None);
        let invocations = Arc::new(AtomicUsize::new(0));
        let mut elements: Vec<Deferred<'_>> = Vec::with_capacity(257);
        for _ in 0..257 {
            let invocations = Arc::clone(&invocations);
            elements.push(Box::new(move |_| {
                invocations.fetch_add(1, AtomicOrdering::Relaxed);
                Outcome::Completed(Value::Integer(Integer::one()))
            }));
        }

        let zero = crate::StorageBudget::new(crate::StorageClass::Workspace, 0);
        assert!(matches!(
            construct_collection(&collection_type, elements, &mut generous_meter(), &zero),
            Outcome::Stopped(crate::Stop::Physical(
                crate::PhysicalStop::WorkspaceLimit { .. }
            ))
        ));
        assert_eq!(invocations.load(AtomicOrdering::Relaxed), 0);
        assert_eq!(zero.live(), 0);

        let deferred_bytes = 257 * core::mem::size_of::<Deferred<'_>>();
        let destination_bytes = 257 * core::mem::size_of::<Value>();
        assert!(destination_bytes > deferred_bytes);
        let source_only = crate::StorageBudget::new(
            crate::StorageClass::Workspace,
            deferred_bytes as u64,
        );
        let mut elements: Vec<Deferred<'_>> = Vec::with_capacity(257);
        for _ in 0..257 {
            let invocations = Arc::clone(&invocations);
            elements.push(Box::new(move |_| {
                invocations.fetch_add(1, AtomicOrdering::Relaxed);
                Outcome::Completed(Value::Integer(Integer::one()))
            }));
        }
        assert!(matches!(
            construct_collection(
                &collection_type,
                elements,
                &mut generous_meter(),
                &source_only,
            ),
            Outcome::Stopped(crate::Stop::Physical(
                crate::PhysicalStop::WorkspaceLimit { .. }
            ))
        ));
        assert_eq!(invocations.load(AtomicOrdering::Relaxed), 0);
        assert_eq!(source_only.live(), 0);
    }

    /// TC-441: an unbounded
    /// `Sequence<Integer>` admits a collection of any size with no
    /// cardinality refusal, where the same elements under `[0, 1]` refuse;
    /// `K<T>` and `K<T>[0, u64::MAX]` are different types.
    #[trace("TC-441", "FR-097-AC-7")]
    #[test]
    fn tc_441_an_unbounded_collection_never_refuses_for_cardinality() {
        let unbounded = CollectionType::new(CollectionKind::Sequence, ValueType::Integer, None);
        let widest = CollectionType::new(
            CollectionKind::Sequence,
            ValueType::Integer,
            Some(CardinalityBound::new(0, u64::MAX).unwrap()),
        );
        assert_ne!(unbounded, widest, "bound presence is part of type identity");
        assert_eq!(unbounded.bound(), None);

        let mut meter = generous_meter();
        let value = form_collection(
            &unbounded,
            integers(1000),
            &mut meter,
            &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
        )
        .completed()
        .expect("an unbounded collection of 1000 completes");
        let Value::Collection(collection) = value else {
            panic!("a collection value");
        };
        assert_eq!(collection.elements().len(), 1000);
        assert_eq!(collection.collection_type(), &unbounded);

        let narrow = CollectionType::new(
            CollectionKind::Sequence,
            ValueType::Integer,
            Some(CardinalityBound::new(0, 1).unwrap()),
        );
        let mut meter = generous_meter();
        assert!(matches!(
            form_collection(
                &narrow,
                integers(1000),
                &mut meter,
                &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30)
            ),
            Outcome::Stopped(crate::Stop::Semantic(crate::SemanticStop::Refused(
                Refusal::CardinalityOutOfBound {
                    violation: BoundViolation::AboveMaximum,
                    count: 1000,
                    ..
                }
            )))
        ));
    }
}

#[cfg(test)]
mod float_membership_tests {
    use super::tests::generous_meter as meter;
    use super::*;
    use crate::ieee::{FloatType, IeeeValue, IeeeWidth};
    use crate::value::OptionValue;
    use core::num::NonZeroU64;
    use ix_trace_rs::trace;

    #[trace("FR-393-AC-1")]
    #[test]
    fn membership_compares_all_float_bits_at_both_widths() {
        for (same, different) in [
            (
                IeeeValue::binary32(0x7fc00001),
                IeeeValue::binary32(0x7fc00002),
            ),
            (
                IeeeValue::binary32(0x7fc00001),
                IeeeValue::binary32(0xffc00001),
            ),
            (
                IeeeValue::binary32(0x7f800001),
                IeeeValue::binary32(0x7fc00001),
            ),
            (IeeeValue::binary32(0), IeeeValue::binary32(0x80000000)),
            (
                IeeeValue::binary32(0x7f800000),
                IeeeValue::binary32(0xff800000),
            ),
            (
                IeeeValue::binary64(0x7ff8000000000001),
                IeeeValue::binary64(0x7ff8000000000002),
            ),
            (
                IeeeValue::binary64(0x7ff8000000000001),
                IeeeValue::binary64(0xfff8000000000001),
            ),
            (
                IeeeValue::binary64(0x7ff0000000000001),
                IeeeValue::binary64(0x7ff8000000000001),
            ),
            (
                IeeeValue::binary64(0),
                IeeeValue::binary64(0x8000000000000000),
            ),
            (
                IeeeValue::binary64(0x7ff0000000000000),
                IeeeValue::binary64(0xfff0000000000000),
            ),
        ] {
            assert!(matches!(
                member_equal(
                    &Value::Float(same),
                    &Value::Float(same),
                    &mut meter(),
                    &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30)
                ),
                Outcome::Completed(true)
            ));
            assert!(matches!(
                member_equal(
                    &Value::Float(same),
                    &Value::Float(different),
                    &mut meter(),
                    &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30)
                ),
                Outcome::Completed(false)
            ));
        }
    }

    #[trace("TC-194", "FR-149-AC-26", "FR-393-AC-1")]
    #[test]
    fn collection_formation_coalesces_only_identical_float_patterns() {
        for kind in [
            CollectionKind::Sequence,
            CollectionKind::Set,
            CollectionKind::Bag,
            CollectionKind::OrderedSet,
        ] {
            let ty = CollectionType::new(
                kind,
                ValueType::Float(FloatType::exact(IeeeWidth::Binary64)),
                None,
            );
            let patterns = [
                0x7ff8000000000001,
                0x7ff8000000000001,
                0x7ff8000000000002,
                0,
                0x8000000000000000,
                0xfff8000000000001,
                0xfff8000000000002,
            ];
            let input = patterns
                .map(|bits| Value::Float(IeeeValue::binary64(bits)))
                .to_vec();
            let value = form_collection(
                &ty,
                input,
                &mut meter(),
                &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
            )
            .completed()
            .unwrap();
            let Value::Collection(value) = value else {
                panic!("collection result")
            };
            let observed: Vec<_> = value
                .elements()
                .iter()
                .map(|value| {
                    let Value::Float(value) = value else {
                        panic!("float member")
                    };
                    value.bits()
                })
                .collect();
            assert_eq!(
                observed.len(),
                if matches!(kind, CollectionKind::Set | CollectionKind::OrderedSet) {
                    6
                } else {
                    7
                }
            );
            for bits in [
                0x7ff8000000000001,
                0x7ff8000000000002,
                0,
                0x8000000000000000,
                0xfff8000000000001,
                0xfff8000000000002,
            ] {
                assert!(observed.contains(&bits));
            }
            match kind {
                CollectionKind::Sequence => assert_eq!(observed, patterns),
                CollectionKind::OrderedSet => assert_eq!(
                    observed,
                    [
                        patterns[0],
                        patterns[2],
                        patterns[3],
                        patterns[4],
                        patterns[5],
                        patterns[6]
                    ]
                ),
                CollectionKind::Set => assert_eq!(
                    observed,
                    [
                        0xfff8000000000002,
                        0xfff8000000000001,
                        0x8000000000000000,
                        0,
                        0x7ff8000000000001,
                        0x7ff8000000000002,
                    ]
                ),
                CollectionKind::Bag => assert_eq!(
                    observed,
                    [
                        0xfff8000000000002,
                        0xfff8000000000001,
                        0x8000000000000000,
                        0,
                        0x7ff8000000000001,
                        0x7ff8000000000001,
                        0x7ff8000000000002,
                    ]
                ),
            }
        }
    }

    #[trace("FR-393-AC-2", "FR-393-AC-3")]
    #[trace("FR-393-AC-3")]
    #[trace("TC-194", "FR-149-AC-25", "FR-393-AC-4")]
    #[test]
    fn membership_keeps_typed_malformed_refusals_and_float_equality_is_available() {
        let left = Value::Float(IeeeValue::binary32(0));
        for right in [Value::Float(IeeeValue::binary64(0)), Value::Boolean(false)] {
            let mut observed = meter();
            assert!(matches!(
                member_equal(
                    &left,
                    &right,
                    &mut observed,
                    &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30)
                ),
                Outcome::Stopped(crate::Stop::Semantic(crate::SemanticStop::Refused(
                    Refusal::CheckedInvariant {
                        cause: CheckedInvariantCause::ValueKindMismatch
                    }
                )))
            ));
        }
        assert!(crate::equality::plan_equality(
            &left,
            &left,
            &crate::Bounds::new(
                crate::ValueLimits {
                    integer_bits: u64::MAX,
                    decimal_digits: u64::MAX,
                    scale_expansion: u64::MAX,
                    text_input_bytes: u64::MAX,
                    text_scalars: u64::MAX,
                    normalized_scalars: u64::MAX,
                    unit_edges: u64::MAX,
                    value_occurrences: u64::MAX
                },
                crate::Cancel::new()
            ),
            &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30)
        )
        .is_ok());
        let nested = OptionValue::present(
            ValueType::Float(FloatType::exact(IeeeWidth::Binary32)),
            left,
        )
        .unwrap();
        assert!(crate::equality::plan_equality(
            &nested,
            &nested,
            &crate::Bounds::new(
                crate::ValueLimits {
                    integer_bits: u64::MAX,
                    decimal_digits: u64::MAX,
                    scale_expansion: u64::MAX,
                    text_input_bytes: u64::MAX,
                    text_scalars: u64::MAX,
                    normalized_scalars: u64::MAX,
                    unit_edges: u64::MAX,
                    value_occurrences: u64::MAX
                },
                crate::Cancel::new()
            ),
            &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30)
        )
        .is_ok());
    }
}

impl core::fmt::Debug for MapValue {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        #[cfg(any(test, kani))]
        {
            return formatter
                .debug_struct("MapValue")
                .field("map_type", &self.map_type)
                .field("entries", &self.entries)
                .field("occ", &self.occ)
                .finish();
        }
        #[cfg(not(any(test, kani)))]
        {
            formatter
                .debug_struct("MapValue")
                .field("entry_count", &self.entries.len())
                .finish()
        }
    }
}

impl core::fmt::Debug for CollectionValue {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        #[cfg(any(test, kani))]
        {
            return formatter
                .debug_struct("CollectionValue")
                .field("collection_type", &self.collection_type)
                .field("elements", &self.elements)
                .field("occ", &self.occ)
                .finish();
        }
        #[cfg(not(any(test, kani)))]
        {
            formatter
                .debug_struct("CollectionValue")
                .field("element_count", &self.elements.len())
                .finish()
        }
    }
}
