// SPDX-License-Identifier: AGPL-3.0-or-later
//! Bounded collection kinds: metered construction and the canonical order.
//!
//! A collection type `K<T>[min, max]` includes its bound, and `K<T>` with no
//! bound is a different, unbounded type. An
//! unbounded collection's construction never refuses for cardinality: it
//! still charges `collection.bound`, and stops only when the caller's meter
//! does. Construction
//! charges the `filament.value.accounting/v1` collection family: one
//! `collection.element` before each element expression; for a set, bag or
//! ordered set, one `collection.member-walk` and `collection.member-test`
//! per membership comparison against the members retained so far, in
//! retention order and stopping at the first equal member;
//! `collection.bound` before the uncharged bound check; then
//! `collection.result-retain`. A set or bag stores its occurrences in
//! ascending canonical-key order (a bag listing each occurrence), which is
//! its canonical representation and visiting order.
//!
//! [`from_admitted`] is `pub` for a caller that has already admitted its
//! members.
//!
//! Two more trusted, no-recheck primitives are `pub`, each an
//! `Outcome`-returning wrapper around its `Stop`-based body (the same split
//! [`form_grouped`] uses): [`form`] (an evaluator builds occurrences from a
//! checked, already-typed expression and forms them with no re-admission check)
//! and [`member_equal`] (one charged membership comparison for `Contains`, under
//! the same `collection.member-walk`/`collection.member-test` charge points).
//! Neither kernel `Stop` (this crate's private early-exit carrier) nor
//! `bound_and_retain`/`coalesce`/`sort_by_key` (their private helpers) are
//! exposed: a caller adapts the `Outcome` return with its own helpers, the same
//! way it adapts [`form_grouped`].

use alloc::{boxed::Box, vec::Vec};
use core::cmp::Ordering;
use core::convert::Infallible;
use ix_trace_rs::implements;

use crate::accounting::{length_amount, Charge, ChargePoint, LimitKind, Meter, UnitsCharge};
use crate::accounting_v2::{
    AdmissionResult, Cursor, EventDescriptor, EventKind, EventLocus, GrantRequest,
    PreflightOutcome, PreflightStop, PreflightToken, SizeIncrement,
};
use crate::equality::{
    grant_visit, plan_pairs_funded, walk_gated_v2, EqualityV2Error, LeafRelation,
};
use crate::integer::Integer;
use crate::key::compare_membership_keys_funded;
use crate::location::Location;
use crate::outcome::{BoundViolation, CheckedInvariantCause, Outcome, Refusal, Stop};
use crate::scalar_funding::Failure;
use crate::value::{
    enqueue_children, value_arc_funded, Component, ConstructionCause, ConstructionRefusal,
    Deferred, FramedValue, Value, ValueChildren, ValueType,
};
use crate::value_funding::{permitting, Funding};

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

    /// Reports whether `count` falls outside this inclusive bound without charging a meter.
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
#[derive(Debug, Eq)]
pub struct CollectionType {
    kind: CollectionKind,
    element: ValueType,
    bound: Option<CardinalityBound>,
}

impl Clone for CollectionType {
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    fn clone(&self) -> Self {
        crate::value_funding::permitting(|funding| self.copy_funded(funding))
    }
}

impl CollectionType {
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    fn copy_funded<E>(
        &self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Self, crate::ValueFundingError<E>> {
        funding.work(1)?;
        Ok(Self {
            kind: self.kind,
            element: self.element.copy_funded(funding)?,
            bound: self.bound,
        })
    }

    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn same_outer_funded<E>(
        &self,
        other: &Self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<bool, crate::ValueFundingError<E>> {
        funding.work(1)?;
        Ok(self.kind == other.kind && self.bound == other.bound)
    }

    #[implements("FR-418-AC-1", "FR-418-AC-2", "FR-418-AC-5")]
    pub(crate) fn equal_funded<E>(
        &self,
        other: &Self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<bool, crate::ValueFundingError<E>> {
        Ok(self.same_outer_funded(other, funding)?
            && self.element.equal_funded(&other.element, funding)?)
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
        }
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
        _ => collection_type.element.admits(value),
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
#[derive(Clone, Debug, Eq)]
pub struct MapType {
    key: ValueType,
    values: ValueType,
    bound: Option<CardinalityBound>,
}

/// A completed map value with its admitted entries retained in input order.
#[derive(Clone)]
pub struct MapValue {
    map_type: MapType,
    entries: Vec<(Value, Value)>,
    occ: Integer,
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

    #[implements("FR-379-AC-8")]
    pub(crate) fn entries_capacity(&self) -> usize {
        self.entries.capacity()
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
        let children = ValueChildren::Entries(self.take_entries(), None);
        enqueue_children(&mut self.drop_frame, children);
    }
}

/// A map key type that nests another type (`Option`, a collection or a map).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, thiserror::Error)]
#[error("a map key type must not nest another type")]
pub struct NestedMapKey;

impl MapType {
    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn same_outer_funded<E>(
        &self,
        other: &Self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<bool, crate::ValueFundingError<E>> {
        funding.work(1)?;
        Ok(self.key.equal_funded(&other.key, funding)? && self.bound == other.bound)
    }

    #[implements("FR-418-AC-1", "FR-418-AC-2", "FR-418-AC-5")]
    pub(crate) fn equal_funded<E>(
        &self,
        other: &Self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<bool, crate::ValueFundingError<E>> {
        Ok(self.same_outer_funded(other, funding)?
            && self.values.equal_funded(&other.values, funding)?)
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
        Ok(Self { key, values, bound })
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
        let Self { key, values, bound } = self;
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
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
pub fn from_admitted_map(
    map_type: MapType,
    entries: Vec<(Value, Value)>,
) -> Result<Value, ConstructionRefusal> {
    permitting(|funding| from_admitted_map_funded(map_type, entries, funding))
}

/// Admit every native key check, ordering step and map storage block through
/// the original caller, preserving source entry order and duplicate positions.
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
pub fn from_admitted_map_with_funding<E>(
    map_type: MapType,
    entries: Vec<(Value, Value)>,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Result<Value, ConstructionRefusal>, crate::ValueFundingError<E>> {
    from_admitted_map_funded(map_type, entries, &mut Funding::new(before))
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
fn from_admitted_map_funded<E>(
    map_type: MapType,
    entries: Vec<(Value, Value)>,
    funding: &mut Funding<'_, E>,
) -> Result<Result<Value, ConstructionRefusal>, crate::ValueFundingError<E>> {
    for (index, (key, _)) in entries.iter().enumerate() {
        funding.work(1)?;
        if !map_type.key().admits_funded(key, funding)? {
            return Ok(Err(ConstructionRefusal {
                component: Component::Element(index),
                cause: ConstructionCause::TypeMismatch,
            }));
        }
    }
    let mut incomparable = false;
    let ordered = funding.sorted_indices::<crate::ValueFundingError<E>>(
        entries.len(),
        |left, right, funding| {
            let order =
                match compare_membership_keys_funded(&entries[left].0, &entries[right].0, funding)?
                {
                    Some(order) => order,
                    None => {
                        incomparable = true;
                        Ordering::Equal
                    }
                };
            funding.work(1)?;
            Ok(order.then_with(|| left.cmp(&right)))
        },
    )?;
    if incomparable {
        return Ok(Err(ConstructionRefusal {
            component: Component::Element(0),
            cause: ConstructionCause::TypeMismatch,
        }));
    }
    let mut duplicate_index = None;
    let mut start = 0;
    while start < ordered.len() {
        funding.work(1)?;
        let mut end = start + 1;
        while end < ordered.len() {
            funding.work(1)?;
            if compare_membership_keys_funded(
                &entries[ordered[start]].0,
                &entries[ordered[end]].0,
                funding,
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
        return Ok(Err(ConstructionRefusal {
            component: Component::Element(index),
            cause: ConstructionCause::DuplicateMember,
        }));
    }
    let mut occ = funding.integer_units(1)?;
    for (key, value) in &entries {
        funding.work(1)?;
        let key_occ = key.occ_funded(funding)?;
        let value_occ = value.occ_funded(funding)?;
        occ = funding.add(&occ, &key_occ)?;
        occ = funding.add(&occ, &value_occ)?;
    }
    value_arc_funded(
        MapValue {
            map_type,
            entries,
            occ,
            drop_frame: None,
        },
        funding,
    )
    .map(|value| Ok(Value::Map(value)))
}

/// A completed collection value.
#[derive(Clone)]
pub struct CollectionValue {
    collection_type: CollectionType,
    elements: Vec<Value>,
    occ: Integer,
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
        let children = ValueChildren::Values(self.take_elements());
        enqueue_children(&mut self.drop_frame, children);
    }
}

/// Materialize an already-charged, already-ordered result as a
/// `Value::Collection`, charging nothing and checking no bound: the caller
/// must already have charged its own `collection.bound`/
/// `collection.result-retain` against this same meter and already checked
/// its own declared maximum, and `elements` must already be the
/// collection's exact canonical-key order with no duplicate.
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
pub fn from_admitted(collection_type: CollectionType, elements: Vec<Value>) -> Value {
    crate::value_funding::permitting(|funding| {
        from_admitted_funded(collection_type, elements, funding)
    })
}

/// Construct a checked collection from an admitted-width slice of integers.
///
/// This is a specialized, checked counterpart to [`form_collection`] for a
/// homogeneous integer slice. It validates the declared element type before
/// charging the original scalar meter, then applies the same membership,
/// bound and result-retention schedule as `form`. Set and ordered-set
/// duplicates are coalesced; bags retain multiplicity. Unordered results are
/// stored in ascending integer order. The returned collection uses the same
/// `ValueArc` and deferred-drop owner as ordinary construction.
#[implements("FR-418-AC-14")]
pub fn from_admitted_small_ints(
    collection_type: CollectionType,
    raw: &[i64],
    meter: &mut Meter,
) -> Result<Outcome<Value>, ConstructionRefusal> {
    let first_invalid = raw
        .iter()
        .enumerate()
        .find_map(|(index, integer)| match &collection_type.element {
            ValueType::Integer => None,
            ValueType::Int(interval) => {
                (!interval.contains(&Integer::from(*integer))).then_some(index)
            }
            _ => Some(index),
        });
    if let Some(index) = first_invalid {
        return Err(ConstructionRefusal {
            component: Component::Element(index),
            cause: ConstructionCause::TypeMismatch,
        });
    }

    let kind = collection_type.kind;
    // A pair needs exactly one walk and test. Coalesce before charging the
    // bound, without allocating a membership list or a sorting buffer.
    if let (CollectionKind::Set | CollectionKind::Bag, &[a, b]) = (kind, raw) {
        if let Err(incomplete) = charge_small_int_member(meter) {
            return Ok(Outcome::Incomplete(incomplete));
        }
        if kind == CollectionKind::Set && a == b {
            return finish_small_ints(collection_type, &mut [a], meter);
        }
        return finish_small_ints(collection_type, &mut [a, b], meter);
    }
    let mut members = Vec::<i64>::new();
    let mut canonical = Vec::<i64>::new();
    if kind == CollectionKind::Sequence {
        canonical.extend_from_slice(raw);
    } else {
        for &candidate in raw {
            let mut found = false;
            for &member in &members {
                if let Err(incomplete) = charge_small_int_member(meter) {
                    return Ok(Outcome::Incomplete(incomplete));
                }
                if candidate == member {
                    found = true;
                    break;
                }
            }
            if !found {
                members.push(candidate);
            }
        }
        match kind {
            CollectionKind::Set | CollectionKind::OrderedSet => {
                canonical = members;
            }
            CollectionKind::Bag => canonical.extend_from_slice(raw),
            CollectionKind::Sequence => canonical.extend_from_slice(raw),
        }
    }
    finish_small_ints(collection_type, &mut canonical, meter)
}

#[implements("FR-418-AC-14")]
fn charge_small_int_member(meter: &mut Meter) -> Result<(), crate::Incomplete> {
    meter.charge_units(
        UnitsCharge::one(
            ChargePoint::CollectionMemberWalk,
            LimitKind::ValueOccurrences,
            1,
        )
        .work(2),
    )?;
    meter.charge_units(UnitsCharge::one(
        ChargePoint::CollectionMemberTest,
        LimitKind::ValueOccurrences,
        1,
    ))
}

#[implements("FR-418-AC-14")]
fn finish_small_ints(
    collection_type: CollectionType,
    canonical: &mut [i64],
    meter: &mut Meter,
) -> Result<Outcome<Value>, ConstructionRefusal> {
    let kind = collection_type.kind;
    let count = length_amount(canonical.len());
    if let Err(incomplete) = meter.charge_units(UnitsCharge::one(
        ChargePoint::CollectionBound,
        LimitKind::ValueOccurrences,
        count,
    )) {
        return Ok(Outcome::Incomplete(incomplete));
    }
    if let Some(bound) = collection_type.bound {
        if let Some(violation) = bound.violation(count) {
            return Ok(Outcome::Refused(Refusal::CardinalityOutOfBound {
                violation,
                kind,
                bound,
                count,
            }));
        }
    }
    if !kind.is_ordered() {
        match canonical {
            [] | [_] => {}
            [a, b] => {
                if *a > *b {
                    core::mem::swap(a, b);
                }
            }
            _ => canonical.sort_unstable(),
        }
    }

    // Each i64 occupies eight bytes. Its Vec length is bounded by isize::MAX / 8,
    // so even with the collection's own occurrence this charge fits in u64.
    let retained_occurrences = length_amount(canonical.len()) + 1;
    if let Err(incomplete) = meter.charge_units(
        UnitsCharge::one(
            ChargePoint::CollectionResultRetain,
            LimitKind::ValueOccurrences,
            retained_occurrences,
        )
        .results(retained_occurrences),
    ) {
        return Ok(Outcome::Incomplete(incomplete));
    }

    let mut elements = Vec::with_capacity(canonical.len());
    for &item in canonical.iter() {
        elements.push(Value::Integer(Integer::from(item)));
    }
    let occ = Integer::from(retained_occurrences);
    let collection = CollectionValue {
        collection_type,
        elements,
        occ,
        drop_frame: Some(Box::new(crate::drop_queue::DropFrame {
            pending: ValueChildren::Empty,
            next: None,
        })),
    };
    Ok(Outcome::Completed(Value::Collection(crate::ValueArc::new(
        collection,
    ))))
}

/// Move already-admitted collection inputs through the original capability.
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
pub fn from_admitted_with_funding<E>(
    collection_type: CollectionType,
    elements: Vec<Value>,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Value, crate::ValueFundingError<E>> {
    from_admitted_funded(
        collection_type,
        elements,
        &mut crate::value_funding::Funding::new(before),
    )
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
fn elements_occ_funded<E>(
    elements: &[Value],
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<Integer, crate::ValueFundingError<E>> {
    let mut occ = funding.integer_units(1)?;
    for element in elements {
        funding.work(1)?;
        let child = element.occ_funded(funding)?;
        occ = funding.add(&occ, &child)?;
    }
    Ok(occ)
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
fn from_admitted_funded<E>(
    collection_type: CollectionType,
    elements: Vec<Value>,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<Value, crate::ValueFundingError<E>> {
    let occ = elements_occ_funded(&elements, funding)?;
    value_arc_funded(
        CollectionValue {
            collection_type,
            elements,
            occ,
            drop_frame: None,
        },
        funding,
    )
    .map(Value::Collection)
}

/// Evaluate a collection constructor expression `K[e1, ..., en]` checked
/// against `collection_type`. Each element charges `collection.element` and
/// then runs; the first element that does not complete becomes the outcome
/// and no later element runs. Each element is tested with the exact
/// [`ValueType::admits`], so a composite whose declaration differs from the
/// element type's is refused, a conforming descendant included. A caller that
/// admits such members itself forms the collection with [`form`].
pub fn construct_collection(
    collection_type: &CollectionType,
    elements: Vec<Deferred<'_>>,
    meter: &mut Meter,
) -> Outcome<Value> {
    Outcome::from_stop(construct(collection_type, elements, meter))
}

fn construct(
    collection_type: &CollectionType,
    elements: Vec<Deferred<'_>>,
    meter: &mut Meter,
) -> Result<Value, Stop> {
    let mut occurrences = Vec::with_capacity(elements.len());
    for element in elements {
        meter.charge(Charge::new(ChargePoint::CollectionElement))?;
        let value = element(meter).into_stop()?;
        if !admits_element(collection_type, &value) {
            return Err(Stop::Refused(Refusal::CheckedInvariant {
                cause: CheckedInvariantCause::CollectionElementNotAdmitted,
            }));
        }
        occurrences.push(value);
    }
    form_stop(collection_type, occurrences, meter)
}

/// Form a collection of `collection_type` from completed occurrences in
/// source or visiting order: membership comparisons, `collection.bound`,
/// the bound check and `collection.result-retain`. An occurrence outside
/// the element type refuses before any charge. The test is the exact
/// [`ValueType::admits`], which compares composite declaration keys exactly,
/// so a conforming descendant is refused here; [`form`] is the path for
/// members the caller has admitted.
pub fn form_collection(
    collection_type: &CollectionType,
    occurrences: Vec<Value>,
    meter: &mut Meter,
) -> Result<Outcome<Value>, ConstructionRefusal> {
    if let Some(index) = occurrences
        .iter()
        .position(|value| !admits_element(collection_type, value))
    {
        return Err(ConstructionRefusal {
            component: Component::Element(index),
            cause: ConstructionCause::TypeMismatch,
        });
    }
    Ok(Outcome::from_stop(form_stop(
        collection_type,
        occurrences,
        meter,
    )))
}

/// A caller-owned schema admission check for one collection element.
///
/// The caller authenticates its declaration registry and checks nested slots;
/// the kernel checks the exact outer type before invoking this authority.
/// A refusal cause is retained at the element's source index.
pub type ElementAdmission<'a> = dyn FnMut(&ValueType, &Value) -> Result<(), ConstructionCause> + 'a;

/// Build a typed prestate from completed occurrences in authored order.
///
/// The authority must validate nested content against the caller's checked
/// schema. An absent authority refuses even for an empty collection. Exact
/// element and authority checks finish before membership or bound work.
pub fn build_typed_prestate(
    collection_type: &CollectionType,
    occurrences: Vec<Value>,
    meter: &mut Meter,
    authority: Option<&mut ElementAdmission<'_>>,
) -> Result<Outcome<Value>, ConstructionRefusal> {
    let Some(authority) = authority else {
        return Err(ConstructionRefusal {
            component: Component::Value,
            cause: ConstructionCause::MissingAdmissionAuthority,
        });
    };
    for (index, value) in occurrences.iter().enumerate() {
        if !admits_element(collection_type, value) {
            return Err(ConstructionRefusal {
                component: Component::Element(index),
                cause: ConstructionCause::TypeMismatch,
            });
        }
        match value {
            Value::UnavailableSequenceOccurrence => {}
            _ => {
                if let Err(cause) = authority(&collection_type.element, value) {
                    return Err(ConstructionRefusal {
                        component: Component::Element(index),
                        cause,
                    });
                }
            }
        }
    }
    form_collection(collection_type, occurrences, meter)
}

/// Inspect a produced collection without replacing or normalizing its value.
///
/// The returned view borrows the original collection. The caller authenticates
/// `authority` against its checked schema; a missing authority refuses. Exact
/// outer and element types are checked before collection membership and bound
/// charges. A denied charge yields `Incomplete` without a view.
pub fn inspect_typed_poststate<'a>(
    collection_type: &CollectionType,
    value: &'a Value,
    meter: &mut Meter,
    authority: Option<&mut ElementAdmission<'_>>,
) -> Result<Outcome<&'a CollectionValue>, ConstructionRefusal> {
    let Value::Collection(collection) = value else {
        return Err(ConstructionRefusal {
            component: Component::Value,
            cause: ConstructionCause::TypeMismatch,
        });
    };
    if collection.collection_type() != collection_type {
        return Err(ConstructionRefusal {
            component: Component::Value,
            cause: ConstructionCause::TypeMismatch,
        });
    }
    let Some(authority) = authority else {
        return Err(ConstructionRefusal {
            component: Component::Value,
            cause: ConstructionCause::MissingAdmissionAuthority,
        });
    };
    let elements = collection.elements();
    for (index, element) in elements.iter().enumerate() {
        if !admits_element(collection_type, element) {
            return Err(ConstructionRefusal {
                component: Component::Element(index),
                cause: ConstructionCause::TypeMismatch,
            });
        }
        match element {
            Value::UnavailableSequenceOccurrence => {}
            _ => {
                if let Err(cause) = authority(&collection_type.element, element) {
                    return Err(ConstructionRefusal {
                        component: Component::Element(index),
                        cause,
                    });
                }
            }
        }
    }
    if collection_type.kind == CollectionKind::OrderedSet {
        for (index, candidate) in elements.iter().enumerate() {
            for member in &elements[..index] {
                match member_equal_stop(candidate, member, meter) {
                    Ok(true) => {
                        return Err(ConstructionRefusal {
                            component: Component::Element(index),
                            cause: ConstructionCause::DuplicateMember,
                        });
                    }
                    Ok(false) => {}
                    Err(stop) => return Ok(Outcome::from_stop(Err(stop))),
                }
            }
        }
    }
    let count = length_amount(elements.len());
    if let Err(incomplete) = meter
        .charge(Charge::new(ChargePoint::CollectionBound).size(LimitKind::ValueOccurrences, count))
    {
        return Ok(Outcome::Incomplete(incomplete));
    }
    if let Some(bound) = collection_type.bound {
        if let Some(violation) = bound.violation(count) {
            return Ok(Outcome::Refused(Refusal::CardinalityOutOfBound {
                violation,
                kind: collection_type.kind,
                bound,
                count,
            }));
        }
    }
    Ok(Outcome::Completed(collection))
}

/// Form a collection of `collection_type` from completed occurrences in
/// source or visiting order: membership comparisons, `collection.bound`,
/// the bound check, canonical order and `collection.result-retain`. The
/// caller must already have admitted every occurrence against
/// `collection_type`'s element type; nothing here re-checks it. An
/// occurrence outside the element type is kept as it is, and a sequence's
/// occurrences are not compared at all. [`form_collection`] is the checked
/// alternative. This is the path for caller-admitted occurrences, including
/// composites of a conforming descendant declaration stored where the element
/// type names an ancestor; it checks nothing, and members of different
/// declarations are stored unchanged. A set or bag orders them by the
/// canonical key (declaration key bytes first) and an ordered set keeps
/// first-occurrence order. `pub` so an evaluator can form
/// occurrences of a checked, already-evaluated expression.
#[implements("FR-418-AC-9")]
pub fn form(
    collection_type: &CollectionType,
    occurrences: Vec<Value>,
    meter: &mut Meter,
) -> Outcome<Value> {
    Outcome::from_stop(form_stop(collection_type, occurrences, meter))
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
fn form_stop(
    collection_type: &CollectionType,
    occurrences: Vec<Value>,
    meter: &mut Meter,
) -> Result<Value, Stop> {
    permitting(|funding| {
        crate::scalar_funding::split(form_funded(collection_type, occurrences, meter, funding))
    })
}

/// Form caller-admitted occurrences with the native schedule and original
/// mechanical funding capability. No new semantic arithmetic charges are added.
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
pub fn form_with_funding<E>(
    collection_type: &CollectionType,
    occurrences: Vec<Value>,
    meter: &mut Meter,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Outcome<Value>, crate::ValueFundingError<E>> {
    crate::scalar_funding::finish(form_funded(
        collection_type,
        occurrences,
        meter,
        &mut Funding::new(before),
    ))
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
fn form_funded<E>(
    collection_type: &CollectionType,
    occurrences: Vec<Value>,
    meter: &mut Meter,
    funding: &mut Funding<'_, E>,
) -> Result<Value, Failure<E>> {
    funding.work(1)?;
    let kind = collection_type.kind;
    let occurrence_count = length_amount(occurrences.len());
    let elements = if kind == CollectionKind::Sequence {
        occurrences
    } else {
        coalesce_funded(kind, occurrences, meter, funding)?
    };
    let count = if kind.is_unique() {
        length_amount(elements.len())
    } else {
        occurrence_count
    };
    bound_and_retain_funded(collection_type, elements, count, meter, funding)
}

/// Form a collection from occurrences that are already distinct members
/// (for a set or ordered set) or grouped equal occurrences (for a bag), so
/// no membership comparison is charged: `collection.bound`, the bound
/// check, canonical order and `collection.result-retain`. `pub`, not
/// `pub(crate)`: its caller (an evaluator, which decides
/// *when* occurrences are already grouped -- e.g. a comprehension's own
/// iteration order) is a separate crate from this one. Like [`form`], it is a
/// path for caller-admitted values, including conforming descendant
/// composites, and checks no occurrence against the element type.
#[implements("FR-418-AC-9")]
pub fn form_grouped(
    collection_type: &CollectionType,
    elements: Vec<Value>,
    meter: &mut Meter,
) -> Outcome<Value> {
    Outcome::from_stop(form_grouped_stop(collection_type, elements, meter))
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
fn form_grouped_stop(
    collection_type: &CollectionType,
    elements: Vec<Value>,
    meter: &mut Meter,
) -> Result<Value, Stop> {
    permitting(|funding| {
        crate::scalar_funding::split(form_grouped_funded(
            collection_type,
            elements,
            meter,
            funding,
        ))
    })
}

/// Form already grouped occurrences through the native funded owner.
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
pub fn form_grouped_with_funding<E>(
    collection_type: &CollectionType,
    elements: Vec<Value>,
    meter: &mut Meter,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Outcome<Value>, crate::ValueFundingError<E>> {
    crate::scalar_funding::finish(form_grouped_funded(
        collection_type,
        elements,
        meter,
        &mut Funding::new(before),
    ))
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
fn form_grouped_funded<E>(
    collection_type: &CollectionType,
    elements: Vec<Value>,
    meter: &mut Meter,
    funding: &mut Funding<'_, E>,
) -> Result<Value, Failure<E>> {
    funding.work(1)?;
    let count = length_amount(elements.len());
    bound_and_retain_funded(collection_type, elements, count, meter, funding)
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
fn bound_and_retain_funded<E>(
    collection_type: &CollectionType,
    mut elements: Vec<Value>,
    count: u64,
    meter: &mut Meter,
    funding: &mut Funding<'_, E>,
) -> Result<Value, Failure<E>> {
    let kind = collection_type.kind;
    Meter::charge_funded(
        meter,
        Charge::new(ChargePoint::CollectionBound).push_units_funded(
            LimitKind::ValueOccurrences,
            count,
            funding,
        )?,
        funding,
    )?;
    funding.work(1)?;
    if let Some(bound) = collection_type.bound {
        if let Some(violation) = bound.violation(count) {
            return Err(Stop::Refused(Refusal::CardinalityOutOfBound {
                violation,
                kind,
                bound,
                count,
            })
            .into());
        }
    }
    if !kind.is_ordered() {
        sort_by_key_funded(&mut elements, funding)?;
    }
    let occ = elements_occ_funded(&elements, funding)?;
    let size = funding.copy_integer(&occ)?;
    let result = funding.copy_integer(&occ)?;
    Meter::charge_funded(
        meter,
        Charge::new(ChargePoint::CollectionResultRetain)
            .exact_size_funded(LimitKind::ValueOccurrences, size, funding)?
            .exact_results(result),
        funding,
    )?;
    let collection_type = collection_type.copy_funded(funding)?;
    Ok(Value::Collection(value_arc_funded(
        CollectionValue {
            collection_type,
            elements,
            occ,
            drop_frame: None,
        },
        funding,
    )?))
}

/// Retention-order membership and multiplicity use one shared engine.
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
fn coalesce_funded<E>(
    kind: CollectionKind,
    occurrences: Vec<Value>,
    meter: &mut Meter,
    funding: &mut Funding<'_, E>,
) -> Result<Vec<Value>, Failure<E>> {
    let mut members: Vec<(Value, usize)> = Vec::new();
    for candidate in occurrences {
        funding.work(1)?;
        let mut equal_member = None;
        for (index, (member, _)) in members.iter().enumerate() {
            funding.work(1)?;
            if member_equal_funded(&candidate, member, meter, funding)? {
                equal_member = Some(index);
                break;
            }
        }
        match equal_member.and_then(|index| members.get_mut(index)) {
            Some((_, multiplicity)) => {
                funding.work(1)?;
                if kind == CollectionKind::Bag {
                    *multiplicity = multiplicity.saturating_add(1);
                }
            }
            None => funding.push(&mut members, (candidate, 1))?,
        }
    }
    let mut elements = Vec::new();
    for (member, multiplicity) in members {
        for _ in 1..multiplicity {
            funding.work(1)?;
            let copy = member.copy_funded(funding)?;
            funding.push(&mut elements, copy)?;
        }
        funding.push(&mut elements, member)?;
    }
    Ok(elements)
}

/// One charged membership comparison; float leaves retain bit identity.
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
pub fn member_equal(candidate: &Value, member: &Value, meter: &mut Meter) -> Outcome<bool> {
    permitting(|funding| {
        crate::scalar_funding::finish(member_equal_funded(candidate, member, meter, funding))
    })
}

/// Compare collection members through the original semantic meter and funding.
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
pub fn member_equal_with_funding<E>(
    candidate: &Value,
    member: &Value,
    meter: &mut Meter,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Outcome<bool>, crate::ValueFundingError<E>> {
    crate::scalar_funding::finish(member_equal_funded(
        candidate,
        member,
        meter,
        &mut Funding::new(before),
    ))
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
fn member_equal_stop(candidate: &Value, member: &Value, meter: &mut Meter) -> Result<bool, Stop> {
    permitting(|funding| {
        crate::scalar_funding::split(member_equal_funded(candidate, member, meter, funding))
    })
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
fn member_equal_funded<E>(
    candidate: &Value,
    member: &Value,
    meter: &mut Meter,
    funding: &mut Funding<'_, E>,
) -> Result<bool, Failure<E>> {
    let candidate_occ = candidate.occ_funded(funding)?;
    let member_occ = member.occ_funded(funding)?;
    let maximum = if candidate_occ.compare_funded(&member_occ, funding)?.is_lt() {
        &member_occ
    } else {
        &candidate_occ
    };
    let size = funding.copy_integer(maximum)?;
    let work = funding.add(&candidate_occ, &member_occ)?;
    Meter::charge_funded(
        meter,
        Charge::new(ChargePoint::CollectionMemberWalk)
            .exact_size_funded(LimitKind::ValueOccurrences, size, funding)?
            .work(work),
        funding,
    )?;
    // The retained member owns the required universe, as in the legacy relation.
    let plan = plan_pairs_funded(member, candidate, LeafRelation::Membership, funding)?;
    let size = funding.copy_integer(&plan.pairs)?;
    Meter::charge_funded(
        meter,
        Charge::new(ChargePoint::CollectionMemberTest)
            .exact_size_funded(LimitKind::ValueOccurrences, size, funding)?
            .work(plan.pairs),
        funding,
    )?;
    Ok(plan.equal)
}

/// A cursor-based collection operation stopped before retaining its result.
#[doc(hidden)]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CollectionV2Error {
    /// Pre-route cancellation or semantic-size checks stopped execution.
    Preflight(PreflightStop),
    /// A visit or result-retention grant was denied, cancelled or invalid.
    Admission(AdmissionResult),
    /// A candidate occurrence is outside the declared element type.
    Construction(ConstructionRefusal),
    /// The operands are not comparable; visits paid before stay paid.
    Refused(Refusal),
    /// A checked size envelope does not fit host counters.
    SizeOverflow,
}

impl From<EqualityV2Error> for CollectionV2Error {
    fn from(error: EqualityV2Error) -> Self {
        match error {
            EqualityV2Error::Preflight(stopped) => Self::Preflight(stopped),
            EqualityV2Error::Admission(stopped) => Self::Admission(stopped),
            EqualityV2Error::Refused(refusal) => Self::Refused(refusal),
            EqualityV2Error::SizeOverflow => Self::SizeOverflow,
        }
    }
}

/// Run a Meter-free funded step whose only semantic stop is a refusal.
fn unmetered<T>(
    operation: impl FnOnce(&mut Funding<'_, Infallible>) -> Result<T, Failure<Infallible>>,
) -> Result<T, Refusal> {
    permitting(
        |funding| match crate::scalar_funding::split(operation(funding))? {
            Ok(value) => Ok(Ok(value)),
            Err(Stop::Refused(refusal)) => Ok(Err(refusal)),
            Err(_) => unreachable!("collection steps without a meter only refuse"),
        },
    )
}

fn visit_event(cursor: &Cursor<'_>, kind: EventKind) -> EventDescriptor {
    let pending = cursor.pending();
    EventDescriptor {
        kind,
        stream_ordinal: pending.stream_ordinal,
        phase_block: None,
        locus: pending.locus.clone(),
    }
}

/// The caller's continuation placed directly after the event now pending.
fn continuation(
    cursor: &Cursor<'_>,
    next_pending: &EventDescriptor,
) -> Result<EventDescriptor, CollectionV2Error> {
    let ordinal = cursor
        .pending()
        .stream_ordinal
        .checked_add(1)
        .ok_or(CollectionV2Error::SizeOverflow)?;
    Ok(EventDescriptor {
        stream_ordinal: ordinal,
        ..next_pending.clone()
    })
}

/// Internal continuation: another structural visit in the same stream.
fn next_visit(cursor: &Cursor<'_>) -> Result<EventDescriptor, CollectionV2Error> {
    continuation(
        cursor,
        &EventDescriptor {
            kind: EventKind::StructuralVisit,
            stream_ordinal: 0,
            phase_block: None,
            locus: cursor.pending().locus.clone(),
        },
    )
}

fn preflight_collection_event(
    cursor: &mut Cursor<'_>,
    kind: EventKind,
    next_pending: EventDescriptor,
    results: u64,
    sizes: Vec<SizeIncrement>,
) -> Result<PreflightToken, CollectionV2Error> {
    match cursor.preflight(GrantRequest {
        event: visit_event(cursor, kind),
        next_pending,
        work: 0,
        results,
        projection: 0,
        sizes,
    }) {
        PreflightOutcome::Ready(token) => Ok(token),
        PreflightOutcome::Stopped(stopped) => Err(CollectionV2Error::Preflight(stopped)),
    }
}

fn commit_collection_event(
    cursor: &mut Cursor<'_>,
    token: PreflightToken,
) -> Result<(), CollectionV2Error> {
    match cursor.commit(token) {
        AdmissionResult::Granted(_) => Ok(()),
        stopped => Err(CollectionV2Error::Admission(stopped)),
    }
}

fn occurrence_size(value: &Integer) -> Result<u64, CollectionV2Error> {
    value.to_u64().ok_or(CollectionV2Error::SizeOverflow)
}

fn test_member_v2(
    candidate: &Value,
    member: &Value,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
) -> Result<Result<bool, Refusal>, CollectionV2Error> {
    let size = occurrence_size(&candidate.occ().max(member.occ()))?;
    let token = preflight_collection_event(
        cursor,
        EventKind::StructuralVisit,
        next_pending,
        0,
        alloc::vec![SizeIncrement {
            kind: LimitKind::ValueOccurrences,
            amount: size,
        }],
    )?;
    let equal = unmetered(|funding| {
        // The retained member owns the required universe.
        Ok(plan_pairs_funded(member, candidate, LeafRelation::Membership, funding)?.equal)
    });
    let Ok(equal) = equal else {
        return Ok(equal);
    };
    commit_collection_event(cursor, token)?;
    Ok(Ok(equal))
}

/// One admitted membership test through the caller's cursor: a structural
/// visit for the tested member, gated on the larger operand's occurrence
/// count, then one structural visit per reached child pair of the
/// comparison, stopping at the first mismatch. The root and leaf
/// comparisons add no work and nothing is retained here.
///
/// `pending_for(n)` gives the fixed pending descriptor for stream slot `n`,
/// the slot after the grant now being made; `location` is the checked
/// comparison site.
#[doc(hidden)]
#[allow(clippy::result_large_err)]
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
pub fn member_equal_v2(
    candidate: &Value,
    member: &Value,
    cursor: &mut Cursor<'_>,
    location: &Location,
    mut pending_for: impl FnMut(u64) -> EventDescriptor,
) -> Result<bool, CollectionV2Error> {
    let size = occurrence_size(&candidate.occ().max(member.occ()))?;
    let ordinal = cursor.pending().stream_ordinal;
    let next_ordinal = ordinal
        .checked_add(1)
        .ok_or(CollectionV2Error::SizeOverflow)?;
    let event = EventDescriptor {
        kind: EventKind::StructuralVisit,
        stream_ordinal: ordinal,
        phase_block: None,
        locus: EventLocus::Checked(location.clone()),
    };
    let next_pending = EventDescriptor {
        stream_ordinal: next_ordinal,
        ..pending_for(next_ordinal)
    };
    grant_visit(
        cursor,
        event,
        next_pending,
        Some(alloc::vec![SizeIncrement {
            kind: LimitKind::ValueOccurrences,
            amount: size,
        }]),
    )?;
    // The retained member owns the required universe.
    let walk = walk_gated_v2(
        member,
        candidate,
        LeafRelation::Membership,
        cursor,
        location,
        pending_for,
        None,
    )?;
    Ok(walk.equal)
}

/// Form caller-admitted occurrences through the caller's cursor. Each tested
/// member of a set, ordered set or bag is one structural visit, in
/// retention order with the first equal member short-circuiting the scan;
/// the bound check and result retention follow as one retention event.
/// `next_pending` supplies the continuation's kind and locus; its stream
/// ordinal is assigned after the last event.
#[doc(hidden)]
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
pub fn form_v2(
    collection_type: &CollectionType,
    occurrences: Vec<Value>,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
) -> Result<Outcome<Value>, CollectionV2Error> {
    let kind = collection_type.kind;
    let occurrence_count = length_amount(occurrences.len());
    let elements = if kind == CollectionKind::Sequence {
        occurrences
    } else {
        match coalesce_v2(kind, occurrences, cursor)? {
            Ok(elements) => elements,
            Err(refusal) => return Ok(Outcome::Refused(refusal)),
        }
    };
    let count = if kind.is_unique() {
        length_amount(elements.len())
    } else {
        occurrence_count
    };
    bound_and_retain_v2(collection_type, elements, count, cursor, next_pending)
}

/// Form already grouped occurrences through the caller's cursor: no
/// membership visit, only the bound check and result retention.
#[doc(hidden)]
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
pub fn form_grouped_v2(
    collection_type: &CollectionType,
    elements: Vec<Value>,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
) -> Result<Outcome<Value>, CollectionV2Error> {
    let count = length_amount(elements.len());
    bound_and_retain_v2(collection_type, elements, count, cursor, next_pending)
}

/// Check every occurrence against the exact element type, then [`form_v2`].
#[doc(hidden)]
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
pub fn form_collection_v2(
    collection_type: &CollectionType,
    occurrences: Vec<Value>,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
) -> Result<Outcome<Value>, CollectionV2Error> {
    if let Some(index) = occurrences
        .iter()
        .position(|value| !admits_element(collection_type, value))
    {
        return Err(CollectionV2Error::Construction(ConstructionRefusal {
            component: Component::Element(index),
            cause: ConstructionCause::TypeMismatch,
        }));
    }
    form_v2(collection_type, occurrences, cursor, next_pending)
}

fn coalesce_v2(
    kind: CollectionKind,
    occurrences: Vec<Value>,
    cursor: &mut Cursor<'_>,
) -> Result<Result<Vec<Value>, Refusal>, CollectionV2Error> {
    let mut members: Vec<(Value, usize)> = Vec::new();
    for candidate in occurrences {
        let mut equal_member = None;
        for (index, (member, _)) in members.iter().enumerate() {
            let next = next_visit(cursor)?;
            match test_member_v2(&candidate, member, cursor, next)? {
                Ok(true) => {
                    equal_member = Some(index);
                    break;
                }
                Ok(false) => {}
                Err(refusal) => return Ok(Err(refusal)),
            }
        }
        match equal_member.and_then(|index| members.get_mut(index)) {
            Some((_, multiplicity)) => {
                if kind == CollectionKind::Bag {
                    *multiplicity = multiplicity.saturating_add(1);
                }
            }
            None => members.push((candidate, 1)),
        }
    }
    let elements = unmetered(|funding| {
        let mut elements = Vec::new();
        for (member, multiplicity) in members {
            for _ in 1..multiplicity {
                elements.push(member.copy_funded(funding)?);
            }
            elements.push(member);
        }
        Ok(elements)
    });
    Ok(elements)
}

fn bound_and_retain_v2(
    collection_type: &CollectionType,
    mut elements: Vec<Value>,
    count: u64,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
) -> Result<Outcome<Value>, CollectionV2Error> {
    let kind = collection_type.kind;
    let next = continuation(cursor, &next_pending)?;
    // The bound is tested before the retained size or result is requested.
    drop(preflight_collection_event(
        cursor,
        EventKind::ResultRetention,
        next.clone(),
        0,
        alloc::vec![SizeIncrement {
            kind: LimitKind::ValueOccurrences,
            amount: count,
        }],
    )?);
    if let Some(bound) = collection_type.bound {
        if let Some(violation) = bound.violation(count) {
            return Ok(Outcome::Refused(Refusal::CardinalityOutOfBound {
                violation,
                kind,
                bound,
                count,
            }));
        }
    }
    let prepared = unmetered(|funding| {
        if !kind.is_ordered() {
            sort_by_key_funded(&mut elements, funding)?;
        }
        Ok(elements_occ_funded(&elements, funding)?)
    });
    let occ = match prepared {
        Ok(occ) => occ,
        Err(refusal) => return Ok(Outcome::Refused(refusal)),
    };
    let retained = occurrence_size(&occ)?;
    let token = preflight_collection_event(
        cursor,
        EventKind::ResultRetention,
        next,
        retained,
        alloc::vec![SizeIncrement {
            kind: LimitKind::ValueOccurrences,
            amount: retained,
        }],
    )?;
    let collection = unmetered(|funding| {
        let collection_type = collection_type.copy_funded(funding)?;
        Ok(Value::Collection(value_arc_funded(
            CollectionValue {
                collection_type,
                elements,
                occ,
                drop_frame: None,
            },
            funding,
        )?))
    });
    let Ok(value) = collection else {
        return Ok(Outcome::Refused(collection.err().expect("checked above")));
    };
    commit_collection_event(cursor, token)?;
    Ok(Outcome::Completed(value))
}

/// Stable ascending canonical order; all index storage is admitted natively.
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11", "FR-418-AC-13")]
fn sort_by_key_funded<E>(
    elements: &mut [Value],
    funding: &mut Funding<'_, E>,
) -> Result<(), Failure<E>> {
    let order = funding.sorted_indices::<Failure<E>>(elements.len(), |left, right, funding| {
        compare_membership_keys_funded(&elements[left], &elements[right], funding)?.ok_or_else(
            || {
                Stop::Refused(Refusal::CheckedInvariant {
                    cause: CheckedInvariantCause::CanonicalKeyUnavailable,
                })
                .into()
            },
        )
    })?;
    let mut inverse = funding.vector::<usize>(crate::ValueRetention::Temporary, order.len())?;
    for _ in &order {
        funding.work(1)?;
        inverse.push(0);
    }
    for (destination, source) in order.into_iter().enumerate() {
        funding.work(1)?;
        inverse[source] = destination;
    }
    for index in 0..inverse.len() {
        while inverse[index] != index {
            funding.work(1)?;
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
        crate::value_funding::permitting(|funding| self.equal_funded(other, funding))
    }
}

impl PartialEq for MapType {
    #[implements("FR-418-AC-1")]
    fn eq(&self, other: &Self) -> bool {
        crate::value_funding::permitting(|funding| self.equal_funded(other, funding))
    }
}

#[cfg(test)]
mod tests {
    use ix_trace_rs::trace;

    use super::*;
    use crate::accounting::ScalarLimits;
    use crate::integer::IntegerInterval;

    pub(super) fn generous_meter() -> Meter {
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

    /// an empty bound `[0, 3]` admits an empty sequence with zero
    /// occurrences retained.
    #[test]
    fn empty_sequence_within_bound_completes() {
        let bound = CardinalityBound::new(0, 3).unwrap();
        let collection_type =
            CollectionType::new(CollectionKind::Sequence, ValueType::Integer, Some(bound));
        let mut meter = generous_meter();
        let outcome = form_collection(&collection_type, vec![], &mut meter).unwrap();
        let value = outcome.completed().expect("within bound");
        assert_eq!(value.occ(), Integer::one());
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
        assert!(!ValueType::Integer.admits(&unavailable));
        let value = form_collection(
            &collection_type,
            vec![Value::Integer(Integer::one()), unavailable],
            &mut generous_meter(),
        )
        .expect("both elements are admitted")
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
        assert!(ValueType::collection(collection_type).admits(&value));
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
            )
            .expect_err("a non-sequence collection cannot carry an unavailable member");
            assert_eq!(refusal.component, Component::Element(0));
            assert_eq!(refusal.cause, ConstructionCause::TypeMismatch);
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
        )
        .expect("the supplied entries have sequence element forms");
        assert!(matches!(
            result,
            Outcome::Refused(Refusal::CardinalityOutOfBound {
                kind: CollectionKind::Sequence,
                violation: BoundViolation::AboveMaximum,
                count: 4,
                ..
            })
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
            construct_collection(&collection_type, elements, &mut generous_meter()),
            Outcome::Refused(Refusal::CheckedInvariant {
                cause: CheckedInvariantCause::CollectionElementNotAdmitted,
            })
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
        let value = form_grouped(&collection_type, members, &mut generous_meter())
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
        let outcome = form_collection(&collection_type, occurrences, &mut meter).unwrap();
        assert!(matches!(
            outcome,
            Outcome::Refused(Refusal::CardinalityOutOfBound {
                violation: BoundViolation::AboveMaximum,
                ..
            })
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
            (Outcome::Refused(actual), Outcome::Refused(expected)) => {
                assert_eq!(actual, expected, "{context}");
            }
            (Outcome::Incomplete(actual), Outcome::Incomplete(expected)) => {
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
                )
                .expect("integer values match the declared element type");
                let actual = from_admitted_small_ints(actual_type, raw, &mut actual_meter)
                    .expect("integer values match the declared element type");
                assert_same_integer_collection_outcome(
                    actual,
                    expected,
                    &format!("kind={kind:?}, input={raw:?}"),
                );
                assert_eq!(
                    actual_meter.admission_count(),
                    expected_meter.admission_count(),
                    "kind={kind:?}, input={raw:?}"
                );
                #[cfg(feature = "test-support")]
                assert_eq!(
                    actual_meter.admitted_charges(),
                    expected_meter.admitted_charges(),
                    "kind={kind:?}, input={raw:?}"
                );
            }
        }
    }

    /// The checked constructor validates the integer interval before making
    /// any semantic charge, then preserves `form_collection`'s exact
    /// first-incomplete result for the scalar charge schedule.
    #[trace("TC-968", "FR-418-AC-14")]
    #[test]
    fn checked_small_integer_constructor_preserves_refusal_and_first_stop() {
        let interval = IntegerInterval::new(Integer::from(-2_i64), Integer::from(2_i64)).unwrap();
        let bounded_type = CollectionType::new(
            CollectionKind::Sequence,
            ValueType::Int(interval),
            Some(CardinalityBound::at_most(3)),
        );
        let mut meter = generous_meter();
        assert_eq!(
            from_admitted_small_ints(bounded_type, &[0, 3], &mut meter).unwrap_err(),
            ConstructionRefusal {
                component: Component::Element(1),
                cause: ConstructionCause::TypeMismatch,
            }
        );
        assert_eq!(meter.admission_count(), 0);

        let interval = IntegerInterval::new(Integer::from(-2_i64), Integer::from(2_i64)).unwrap();
        for kind in CollectionKind::ALL {
            let expected_type = CollectionType::new(
                kind,
                ValueType::Int(interval.clone()),
                Some(CardinalityBound::at_most(3)),
            );
            let actual_type = CollectionType::new(
                kind,
                ValueType::Int(interval.clone()),
                Some(CardinalityBound::at_most(3)),
            );
            let mut expected_meter = generous_meter();
            let mut actual_meter = generous_meter();
            let expected = form_collection(
                &expected_type,
                [1_i64, 0, 1]
                    .into_iter()
                    .map(|value| Value::Integer(Integer::from(value)))
                    .collect(),
                &mut expected_meter,
            )
            .unwrap();
            let actual =
                from_admitted_small_ints(actual_type, &[1, 0, 1], &mut actual_meter).unwrap();
            assert_same_integer_collection_outcome(actual, expected, "bounded integer type");
            assert_eq!(
                actual_meter.admission_count(),
                expected_meter.admission_count()
            );
            #[cfg(feature = "test-support")]
            assert_eq!(
                actual_meter.admitted_charges(),
                expected_meter.admitted_charges()
            );
        }

        let non_integer_type =
            CollectionType::new(CollectionKind::Sequence, ValueType::Boolean, None);
        assert_eq!(
            from_admitted_small_ints(non_integer_type, &[1], &mut meter).unwrap_err(),
            ConstructionRefusal {
                component: Component::Element(0),
                cause: ConstructionCause::TypeMismatch,
            }
        );
        assert_eq!(meter.admission_count(), 0);

        let mut saw_member_walk_stop = false;
        let mut saw_member_test_stop = false;
        let mut saw_bound_stop = false;
        let mut saw_result_retain_stop = false;
        for (kind, raw) in CollectionKind::ALL
            .into_iter()
            .flat_map(|kind| [&[2_i64, 1, 2][..], &[2, 1], &[1, 1]].map(|raw| (kind, raw)))
        {
            for work_units in 0..=8 {
                for value_occurrences in 0..=4 {
                    for result_units in 0..=5 {
                        let expected_type = integer_collection_type(kind, 3);
                        let actual_type = integer_collection_type(kind, 3);
                        let limits = ScalarLimits {
                            work_units,
                            value_occurrences,
                            result_units,
                            ..*generous_meter().limits()
                        };
                        let mut expected_meter = Meter::new(limits);
                        let mut actual_meter = Meter::new(limits);
                        let expected = form_collection(
                            &expected_type,
                            raw.iter()
                                .copied()
                                .map(|value| Value::Integer(Integer::from(value)))
                                .collect(),
                            &mut expected_meter,
                        )
                        .unwrap();
                        let actual =
                            from_admitted_small_ints(actual_type, raw, &mut actual_meter).unwrap();
                        if let Outcome::Incomplete(incomplete) = &actual {
                            saw_member_walk_stop |=
                                incomplete.charge_point == ChargePoint::CollectionMemberWalk;
                            saw_member_test_stop |=
                                incomplete.charge_point == ChargePoint::CollectionMemberTest;
                            saw_bound_stop |=
                                incomplete.charge_point == ChargePoint::CollectionBound;
                            saw_result_retain_stop |=
                                incomplete.charge_point == ChargePoint::CollectionResultRetain;
                        }
                        let context = format!(
                            "kind={kind:?}, raw={raw:?}, work={work_units}, occurrences={value_occurrences}, results={result_units}"
                        );
                        assert_same_integer_collection_outcome(actual, expected, &context);
                        assert_eq!(
                            actual_meter.admission_count(),
                            expected_meter.admission_count(),
                            "{context}"
                        );
                        #[cfg(feature = "test-support")]
                        assert_eq!(
                            actual_meter.admitted_charges(),
                            expected_meter.admitted_charges(),
                            "{context}"
                        );
                    }
                }
            }
        }
        assert!(saw_member_walk_stop);
        assert!(saw_member_test_stop);
        assert!(saw_bound_stop);
        assert!(saw_result_retain_stop);
    }

    #[trace("TC-968", "FR-418-AC-14")]
    #[test]
    fn checked_small_integer_constructor_matches_later_member_stops() {
        // The third value reaches two retained distinct members. Limits 7
        // and 8 stop at the walk and test for its second comparison.
        for (work_units, expected_point) in [
            (7, ChargePoint::CollectionMemberWalk),
            (8, ChargePoint::CollectionMemberTest),
        ] {
            let kind = CollectionKind::Set;
            let expected_type = integer_collection_type(kind, 3);
            let actual_type = integer_collection_type(kind, 3);
            let limits = ScalarLimits {
                work_units,
                ..*generous_meter().limits()
            };
            let mut expected_meter = Meter::new(limits);
            let mut actual_meter = Meter::new(limits);
            let raw = [3_i64, 1, 2];
            let expected = form_collection(
                &expected_type,
                raw.iter()
                    .copied()
                    .map(|value| Value::Integer(Integer::from(value)))
                    .collect(),
                &mut expected_meter,
            )
            .unwrap();
            let actual = from_admitted_small_ints(actual_type, &raw, &mut actual_meter).unwrap();
            let Outcome::Incomplete(incomplete) = &actual else {
                panic!("the selected work limit stops at a member comparison: {actual:?}");
            };
            assert_eq!(incomplete.charge_point, expected_point);
            assert_same_integer_collection_outcome(
                actual,
                expected,
                &format!("later member comparison with work limit {work_units}"),
            );
            assert_eq!(
                actual_meter.admission_count(),
                expected_meter.admission_count()
            );
            #[cfg(feature = "test-support")]
            assert_eq!(
                actual_meter.admitted_charges(),
                expected_meter.admitted_charges()
            );
        }
    }

    #[trace("TC-968", "FR-418-AC-14")]
    #[test]
    fn checked_small_integer_constructor_bounds_unique_members_and_occurrences() {
        let raw = [1, 1, 2, 3];
        for kind in CollectionKind::ALL {
            let collection_type = integer_collection_type(kind, 3);
            let outcome =
                from_admitted_small_ints(collection_type, &raw, &mut generous_meter()).unwrap();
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
                        Outcome::Refused(Refusal::CardinalityOutOfBound {
                            kind: actual_kind,
                            count: 4,
                            violation: BoundViolation::AboveMaximum,
                            ..
                        }) if actual_kind == kind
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
            )
            .unwrap()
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
        let value = form_collection(&unbounded, integers(1000), &mut meter)
            .unwrap()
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
            form_collection(&narrow, integers(1000), &mut meter).unwrap(),
            Outcome::Refused(Refusal::CardinalityOutOfBound {
                violation: BoundViolation::AboveMaximum,
                count: 1000,
                ..
            })
        ));
    }

    /// TC-441: an unbounded collection still charges
    /// `collection.bound`, and stops with `Incomplete` naming that charge
    /// point only when the caller's meter runs out, never with a
    /// cardinality refusal.
    #[trace("TC-441", "FR-097-AC-7")]
    #[test]
    fn tc_441_an_unbounded_collection_stops_only_on_the_callers_meter() {
        let unbounded = CollectionType::new(CollectionKind::Sequence, ValueType::Integer, None);
        let mut meter = Meter::new(ScalarLimits {
            value_occurrences: 999,
            ..*generous_meter().limits()
        });
        let outcome = form_collection(&unbounded, integers(1000), &mut meter).unwrap();
        let Outcome::Incomplete(incomplete) = outcome else {
            panic!("expected Incomplete, got {outcome:?}");
        };
        assert_eq!(incomplete.charge_point, ChargePoint::CollectionBound);
        assert_eq!(incomplete.limit_kind, LimitKind::ValueOccurrences);
        assert_eq!(incomplete.limit, 999);
    }
}

#[cfg(test)]
mod float_membership_tests {
    use super::tests::generous_meter as meter;
    use super::*;
    use crate::accounting::InjectedDenial;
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
                member_equal(&Value::Float(same), &Value::Float(same), &mut meter()),
                Outcome::Completed(true)
            ));
            assert!(matches!(
                member_equal(&Value::Float(same), &Value::Float(different), &mut meter()),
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
            let value = form_collection(&ty, input, &mut meter())
                .unwrap()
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
    #[test]
    fn nested_float_membership_retains_pair_schedule_without_short_circuiting() {
        let ty = CollectionType::new(
            CollectionKind::Sequence,
            ValueType::Float(FloatType::exact(IeeeWidth::Binary64)),
            None,
        );
        let nested = |bits| {
            let value = form_grouped(
                &ty,
                vec![
                    Value::Float(IeeeValue::binary64(bits)),
                    Value::Float(IeeeValue::binary64(0)),
                ],
                &mut meter(),
            )
            .completed()
            .unwrap();
            OptionValue::present(ValueType::collection(ty.clone()), value).unwrap()
        };
        let left = nested(0x7ff8000000000001);
        let right = nested(0x7ff8000000000002);
        let mut observed = meter();
        assert!(matches!(
            member_equal(&left, &right, &mut observed),
            Outcome::Completed(false)
        ));
        // Option + collection + both leaves = four occurrence pairs,
        // even though the first leaf mismatches.
        assert_eq!(observed.admission_count(), 2);
        assert_eq!(observed.consumed(LimitKind::WorkUnits), 12);
        assert_eq!(observed.consumed(LimitKind::ResultUnits), 0);
        #[cfg(feature = "test-support")]
        {
            let mut expected = meter();
            expected
                .charge(
                    Charge::new(ChargePoint::CollectionMemberWalk)
                        .exact_size(LimitKind::ValueOccurrences, Integer::from(4_u64))
                        .work(Integer::from(8_u64)),
                )
                .unwrap();
            expected
                .charge(
                    Charge::new(ChargePoint::CollectionMemberTest)
                        .exact_size(LimitKind::ValueOccurrences, Integer::from(4_u64))
                        .work(Integer::from(4_u64)),
                )
                .unwrap();
            assert_eq!(observed.admitted_charges(), expected.admitted_charges());
        }
    }

    #[trace("FR-393-AC-3")]
    #[test]
    fn float_membership_denials_preserve_admitted_prefix() {
        let value = Value::Float(IeeeValue::binary64(0x7ff8000000000001));
        #[cfg(feature = "test-support")]
        let expected = {
            let mut expected = meter();
            assert!(matches!(
                member_equal(&value, &value, &mut expected),
                Outcome::Completed(true)
            ));
            expected
        };
        for (point, admitted, work) in [
            (ChargePoint::CollectionMemberWalk, 0, 0),
            (ChargePoint::CollectionMemberTest, 1, 2),
        ] {
            let mut observed = meter().with_injected_denial(InjectedDenial {
                point,
                occurrence: NonZeroU64::new(1).unwrap(),
            });
            assert!(
                matches!(member_equal(&value, &value, &mut observed), Outcome::Incomplete(cause) if cause.charge_point == point)
            );
            assert_eq!(observed.admission_count(), admitted);
            assert_eq!(observed.consumed(LimitKind::WorkUnits), work);
            assert_eq!(observed.consumed(LimitKind::ResultUnits), 0);
            #[cfg(feature = "test-support")]
            assert_eq!(
                observed.admitted_charges(),
                &expected.admitted_charges()[..usize::try_from(admitted).unwrap()]
            );
        }
    }

    #[trace("TC-194", "FR-149-AC-25", "FR-393-AC-4")]
    #[test]
    fn membership_keeps_typed_malformed_refusals_and_float_equality_is_available() {
        let left = Value::Float(IeeeValue::binary32(0));
        for right in [Value::Float(IeeeValue::binary64(0)), Value::Boolean(false)] {
            let mut observed = meter();
            assert!(matches!(
                member_equal(&left, &right, &mut observed),
                Outcome::Refused(Refusal::CheckedInvariant {
                    cause: CheckedInvariantCause::ValueKindMismatch
                })
            ));
            assert_eq!(observed.admission_count(), 1);
        }
        assert!(crate::equality::plan_equality(&left, &left).is_ok());
        let nested = OptionValue::present(
            ValueType::Float(FloatType::exact(IeeeWidth::Binary32)),
            left,
        )
        .unwrap();
        assert!(crate::equality::plan_equality(&nested, &nested).is_ok());
    }
}

impl core::fmt::Debug for MapValue {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("MapValue")
            .field("map_type", &self.map_type)
            .field("entries", &self.entries)
            .field("occ", &self.occ)
            .finish()
    }
}

impl core::fmt::Debug for CollectionValue {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("CollectionValue")
            .field("collection_type", &self.collection_type)
            .field("elements", &self.elements)
            .field("occ", &self.occ)
            .finish()
    }
}

#[cfg(test)]
mod v2_tests {
    use alloc::sync::Arc;
    use ix_trace_rs::trace;

    use super::*;
    use crate::accounting::ScalarLimits;
    use crate::accounting_v2::{Counter, DenialRecord};
    use crate::accounting_v2::{DeniedCounter, EventLocus, SelectedAccount};

    fn descriptor(ordinal: u64, kind: EventKind) -> EventDescriptor {
        EventDescriptor {
            kind,
            stream_ordinal: ordinal,
            phase_block: None,
            locus: EventLocus::RoutePosition { route: 3, ordinal },
        }
    }

    fn account(occurrences: u64, results: u64) -> SelectedAccount {
        SelectedAccount::new(
            ScalarLimits {
                integer_bits: u64::MAX,
                decimal_digits: u64::MAX,
                scale_expansion: u64::MAX,
                text_input_bytes: u64::MAX,
                text_scalars: u64::MAX,
                normalized_scalars: u64::MAX,
                unit_edges: u64::MAX,
                value_occurrences: occurrences,
                work_units: 0,
                result_units: results,
                projection_bytes: u64::MAX,
            },
            descriptor(0, EventKind::StructuralVisit),
        )
        .expect("valid first event")
    }

    fn int(value: i64) -> Value {
        Value::Integer(Integer::from(value))
    }

    fn collection_of(kind: CollectionKind, members: &[i64]) -> CollectionType {
        let _ = members;
        CollectionType::new(kind, ValueType::Integer, None)
    }

    fn ints(values: &[i64]) -> Vec<Value> {
        values.iter().map(|value| int(*value)).collect()
    }

    fn denial(error: CollectionV2Error) -> DenialRecord {
        match error {
            CollectionV2Error::Preflight(crate::accounting_v2::PreflightStop::Denied(record)) => {
                record
            }
            CollectionV2Error::Admission(AdmissionResult::Denied(record)) => record,
            other => panic!("expected a denial: {other:?}"),
        }
    }

    fn checked_location() -> Location {
        Location::new(
            crate::NodeKey::new(
                "test",
                alloc::vec![crate::PathSegment::Text("member".into())],
                0,
            )
            .unwrap(),
            crate::Origin::new(crate::Role::from("membership"), 0),
        )
    }

    fn visit_slot(ordinal: u64) -> EventDescriptor {
        EventDescriptor {
            kind: EventKind::StructuralVisit,
            stream_ordinal: ordinal,
            phase_block: None,
            locus: EventLocus::Checked(checked_location()),
        }
    }

    fn account_with_work(work: u64, occurrences: u64) -> SelectedAccount {
        SelectedAccount::new(
            ScalarLimits {
                integer_bits: u64::MAX,
                decimal_digits: u64::MAX,
                scale_expansion: u64::MAX,
                text_input_bytes: u64::MAX,
                text_scalars: u64::MAX,
                normalized_scalars: u64::MAX,
                unit_edges: u64::MAX,
                value_occurrences: occurrences,
                work_units: work,
                result_units: 0,
                projection_bytes: u64::MAX,
            },
            visit_slot(0),
        )
        .expect("valid first event")
    }

    #[test]
    #[trace("FR-418-AC-2", "FR-418-AC-9")]
    fn member_equal_pays_the_member_visit_and_each_child_pair() {
        let inner = from_admitted(
            CollectionType::new(CollectionKind::Sequence, ValueType::Integer, None),
            ints(&[1, 2, 3]),
        );
        let same = inner.clone();
        let mut account = account_with_work(4, u64::MAX);
        let mut cursor = account.cursor();
        let equal =
            member_equal_v2(&inner, &same, &mut cursor, &checked_location(), visit_slot).unwrap();
        assert!(equal);
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(4));
        assert_eq!(
            cursor.snapshot().consumed(LimitKind::ValueOccurrences),
            Some(4)
        );
        assert_eq!(cursor.pending().stream_ordinal, 4);
    }

    #[test]
    #[trace("FR-418-AC-2", "FR-418-AC-9")]
    fn member_equal_one_short_denies_and_keeps_prior_spend() {
        let value = from_admitted(
            CollectionType::new(CollectionKind::Sequence, ValueType::Integer, None),
            ints(&[1, 2, 3]),
        );
        let mut account = account_with_work(u64::MAX, 3);
        let mut cursor = account.cursor();
        let before = cursor.snapshot();
        let error = member_equal_v2(
            &value,
            &value.clone(),
            &mut cursor,
            &checked_location(),
            visit_slot,
        )
        .unwrap_err();
        let record = denial(error);
        assert_eq!(
            record.denied,
            DeniedCounter {
                counter: Counter::Size(LimitKind::ValueOccurrences),
                limit: 3,
                consumed: 0,
                next: 4,
            }
        );
        assert_eq!(cursor.snapshot(), before);
        assert_eq!(cursor.pending().stream_ordinal, 0);

        let mut account = account_with_work(3, u64::MAX);
        let mut cursor = account.cursor();
        let error = member_equal_v2(
            &value,
            &value.clone(),
            &mut cursor,
            &checked_location(),
            visit_slot,
        )
        .unwrap_err();
        let record = denial(error);
        assert_eq!(record.denied.counter, Counter::Work);
        assert_eq!(record.event.stream_ordinal, 3);
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(3));
    }

    #[test]
    #[trace("FR-418-AC-2", "FR-418-AC-9")]
    fn set_repeated_membership_visits_each_tested_member_once() {
        let set = collection_of(CollectionKind::Set, &[]);
        let mut account = account(u64::MAX, u64::MAX);
        let mut cursor = account.cursor();
        let outcome = form_v2(
            &set,
            ints(&[1, 2, 1, 3]),
            &mut cursor,
            descriptor(0, EventKind::Span),
        )
        .unwrap();
        let value = outcome.completed().expect("set formed");
        assert_eq!(value.occ(), Integer::from(4_i64));
        // Tests: 2 vs [1]; 1 vs [1]; 3 vs [1, 2]; then one retention event.
        assert_eq!(cursor.pending().stream_ordinal, 5);
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(4));
    }

    #[test]
    #[trace("FR-418-AC-2", "FR-418-AC-9")]
    fn first_equal_member_short_circuits_the_scan() {
        let bag = collection_of(CollectionKind::Bag, &[]);
        let mut account = account(u64::MAX, u64::MAX);
        let mut cursor = account.cursor();
        let value = form_v2(
            &bag,
            ints(&[1, 1, 1, 2]),
            &mut cursor,
            descriptor(0, EventKind::Span),
        )
        .unwrap()
        .completed()
        .expect("bag formed");
        // 1 vs [1]; 1 vs [1]; 2 vs [1] then retention: four events.
        assert_eq!(cursor.pending().stream_ordinal, 4);
        assert_eq!(value.occ(), Integer::from(5_i64));
    }

    #[test]
    #[trace("FR-418-AC-2", "FR-418-AC-9")]
    fn retained_size_one_short_denies_after_earlier_visits() {
        let set = collection_of(CollectionKind::Set, &[]);
        let mut account = account(3, u64::MAX);
        let mut cursor = account.cursor();
        let error = form_v2(
            &set,
            ints(&[1, 2, 3]),
            &mut cursor,
            descriptor(0, EventKind::Span),
        )
        .unwrap_err();
        let record = denial(error);
        assert_eq!(
            record.denied.counter,
            Counter::Size(LimitKind::ValueOccurrences)
        );
        assert_eq!(record.denied.next, 4);
        // The membership visits already committed stay paid; no result paid.
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
        assert_eq!(
            cursor.snapshot().consumed(LimitKind::ValueOccurrences),
            Some(1)
        );
        assert_eq!(cursor.pending().stream_ordinal, 3);
    }

    #[test]
    #[trace("FR-418-AC-2", "FR-418-AC-9")]
    fn result_space_is_reserved_exactly() {
        let sequence = collection_of(CollectionKind::Sequence, &[]);
        let mut short = account(u64::MAX, 3);
        let mut cursor = short.cursor();
        let error = form_v2(
            &sequence,
            ints(&[1, 2, 3]),
            &mut cursor,
            descriptor(1, EventKind::Span),
        )
        .unwrap_err();
        let record = denial(error);
        assert_eq!(record.denied.counter, Counter::Results);
        assert_eq!(record.denied.next, 4);
        assert_eq!(cursor.pending().stream_ordinal, 0);

        let mut exact = account(u64::MAX, 4);
        let mut cursor = exact.cursor();
        form_v2(
            &sequence,
            ints(&[1, 2, 3]),
            &mut cursor,
            descriptor(1, EventKind::Span),
        )
        .unwrap()
        .completed()
        .expect("exact reserve admits the sequence");
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(4));
    }

    #[test]
    #[trace("FR-418-AC-2", "FR-418-AC-9")]
    fn bound_refusal_precedes_result_retention() {
        let bound = CardinalityBound::new(0, 1).unwrap();
        let sequence =
            CollectionType::new(CollectionKind::Sequence, ValueType::Integer, Some(bound));
        let mut account = account(u64::MAX, u64::MAX);
        let mut cursor = account.cursor();
        let outcome = form_v2(
            &sequence,
            ints(&[1, 2]),
            &mut cursor,
            descriptor(1, EventKind::Span),
        )
        .unwrap();
        assert!(matches!(
            outcome,
            Outcome::Refused(Refusal::CardinalityOutOfBound { count: 2, .. })
        ));
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
        assert_eq!(cursor.pending().stream_ordinal, 0);
    }

    #[test]
    #[trace("FR-418-AC-2", "FR-418-AC-9")]
    fn shared_members_are_compared_once_per_test() {
        let shared = from_admitted(
            CollectionType::new(CollectionKind::Sequence, ValueType::Integer, None),
            ints(&[7, 8]),
        );
        let element = ValueType::Collection(Arc::new(CollectionType::new(
            CollectionKind::Sequence,
            ValueType::Integer,
            None,
        )));
        let set = CollectionType::new(CollectionKind::Set, element, None);
        let mut account = account(u64::MAX, u64::MAX);
        let mut cursor = account.cursor();
        let value = form_v2(
            &set,
            alloc::vec![shared.clone(), shared.clone(), shared],
            &mut cursor,
            descriptor(0, EventKind::Span),
        )
        .unwrap()
        .completed()
        .expect("duplicates of one shared member coalesce");
        let Value::Collection(collection) = &value else {
            panic!("collection value");
        };
        assert_eq!(collection.elements().len(), 1);
        // Two membership visits then retention.
        assert_eq!(cursor.pending().stream_ordinal, 3);
    }
}
