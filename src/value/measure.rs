//! The admission measure of a value graph, taken once per node.
//!
//! Admitting a value into a parent checks every leaf and descriptor below it
//! against the caller's limits and charges the bytes it retains. Walking the
//! child again for each parent makes a value nested to depth `n` cost
//! `O(n^2)`. A [`Measure`] is independent of any bounds: it records the bytes
//! and the largest amount of each limited quantity in a subtree. Every
//! aggregate node measures itself once, from its children's retained
//! measures, when it is formed, so admitting a node later is one comparison
//! against the caller's bounds.

use ix_trace_rs::implements;
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

use super::{
    retained_arc_bytes, retained_capacity_bytes, retained_value_arc_bytes, CollectionType,
    CollectionValue, FieldValue, MapValue, NodeKey, OptionType, OptionValue, UnionMember,
    UnionValue, Value, ValueType,
};
use crate::bounds::{Bounds, LimitKind};
use crate::collection::MapType;
use crate::decimal::{Decimal, DecimalType};
use crate::integer::{Integer, IntegerInterval};
use crate::quantity::{BoundedQuantityType, CarriedQuantityType, QuantityCarrier};
use crate::rational::RationalDomain;
use crate::value_traversal::{Traversal, Worklist};
use crate::{OperationError, Stop};

/// Retained bytes and the largest amount of each limited quantity in a
/// subtree, independent of any caller's bounds.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct Measure {
    bytes: usize,
    occurrence: u64,
    integer_bits: u64,
    decimal_digits: u64,
    text_input_bytes: u64,
    text_scalars: u64,
    normalized_scalars: u64,
    unit_edges: u64,
}

#[cfg(verus_keep_ghost)]
verus! {

impl Measure {
    /// Bytes observed below the root value.
    pub(crate) closed spec fn payload_bytes(&self) -> usize {
        self.bytes
    }

    /// Decimal admission quantities measured from the value's retained coefficient.
    pub(crate) closed spec fn has_decimal_quantities(&self, decimal: &Decimal) -> bool {
        &&& self.occurrence == 0
        &&& self.text_input_bytes == 0
        &&& self.text_scalars == 0
        &&& self.normalized_scalars == 0
        &&& self.unit_edges == 0
        &&& match decimal.retained_inline() {
            Some((coefficient, _)) => {
                let magnitude = coefficient.unsigned_abs();
                self.integer_bits == crate::native_decimal::verus_proofs::bits_of(magnitude)
                    && self.decimal_digits == crate::native_decimal::verus_proofs::digits_of(magnitude)
            },
            None => true,
        }
    }

    /// The value header plus the bytes observed for the actual payload.
    pub(super) closed spec fn value_charge(&self) -> usize {
        let header = crate::verus_kernel_model::element_bytes::<Value>();
        let total = header as int + self.bytes as int;
        if total <= usize::MAX as int { total as usize } else { usize::MAX }
    }

    /// All checked dimensions of the measured payload fit these caller limits.
    pub(crate) closed spec fn fits(&self, bounds: &Bounds) -> bool {
        &&& bounds.check_projection(LimitKind::IntegerBits, crate::Needed::Exact(self.integer_bits)).is_ok()
        &&& bounds.check_projection(LimitKind::DecimalDigits, crate::Needed::Exact(self.decimal_digits)).is_ok()
        &&& bounds.check_projection(LimitKind::TextInputBytes, crate::Needed::Exact(self.text_input_bytes)).is_ok()
        &&& bounds.check_projection(LimitKind::TextScalars, crate::Needed::Exact(self.text_scalars)).is_ok()
        &&& bounds.check_projection(LimitKind::NormalizedScalars, crate::Needed::Exact(self.normalized_scalars)).is_ok()
        &&& bounds.check_projection(LimitKind::UnitEdges, crate::Needed::Exact(self.unit_edges)).is_ok()
        &&& (self.occurrence > 0 ==> bounds.check_projection(LimitKind::ValueOccurrences, crate::Needed::Exact(self.occurrence)).is_ok())
    }
}

}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Measure {
    /// Heap bytes retained below the root's own inline storage.
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures result == self.payload_bytes()))]
    pub(crate) fn bytes(&self) -> usize {
        self.bytes
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        result == self.value_charge(),
        result >= crate::verus_kernel_model::element_bytes::<Value>(),
    ))]
    pub(super) fn charged_value_bytes(&self) -> usize {
        core::mem::size_of::<Value>().saturating_add(self.bytes())
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        result matches Ok(measure) ==> measure.has_decimal_quantities(decimal)
    ))]
    fn decimal_with_traversal<E>(
        decimal: &Decimal,
        traversal: &mut Traversal<'_, E>,
    ) -> Result<Self, OperationError<E>> {
        let representation = decimal.representation();
        let coefficient = representation.coefficient();
        #[cfg(verus_keep_ghost)]
        proof! {
            representation.inline_coefficient(coefficient);
            if let Some(inline) = coefficient.inline_view() {
                coefficient.inline_metadata(inline);
            }
        }
        let integer_bits = coefficient.magnitude_bits();
        let decimal_digits = coefficient.decimal_digits_with_traversal(traversal)?;
        let bytes = decimal.retained_bytes();
        Ok(Self {
            bytes,
            occurrence: 0,
            integer_bits,
            decimal_digits,
            text_input_bytes: 0,
            text_scalars: 0,
            normalized_scalars: 0,
            unit_edges: 0,
        })
    }
}

impl Measure {
    fn add_bytes(&mut self, bytes: usize) {
        self.bytes = self.bytes.saturating_add(bytes);
    }

    /// Fold in a nested measure: bytes add, every maximum stays a maximum.
    fn absorb(&mut self, other: &Self) {
        self.bytes = self.bytes.saturating_add(other.bytes);
        self.occurrence = self.occurrence.max(other.occurrence);
        self.integer_bits = self.integer_bits.max(other.integer_bits);
        self.decimal_digits = self.decimal_digits.max(other.decimal_digits);
        self.text_input_bytes = self.text_input_bytes.max(other.text_input_bytes);
        self.text_scalars = self.text_scalars.max(other.text_scalars);
        self.normalized_scalars = self.normalized_scalars.max(other.normalized_scalars);
        self.unit_edges = self.unit_edges.max(other.unit_edges);
    }

    fn integer_bits(&mut self, bits: u64) {
        self.integer_bits = self.integer_bits.max(bits);
    }

    fn unit(&mut self, unit: &crate::identity::UnitId) {
        let (edges, bits) = unit.bound_amounts();
        self.unit_edges = self.unit_edges.max(edges);
        self.integer_bits(bits);
    }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Measure {
    /// Refuse when any measured quantity exceeds the caller's limit.
    #[implements("FR-418-AC-23", "FR-418-AC-24")]
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        result is Ok ==> self.fits(bounds),
        result matches Err(stop) ==> (stop is Cancelled || stop is ValueLimit),
    ))]
    pub(crate) fn check(&self, bounds: &Bounds) -> Result<(), Stop> {
        bounds.poll()?;
        bounds.check(LimitKind::IntegerBits, self.integer_bits)?;
        bounds.check(LimitKind::DecimalDigits, self.decimal_digits)?;
        bounds.check(LimitKind::TextInputBytes, self.text_input_bytes)?;
        bounds.check(LimitKind::TextScalars, self.text_scalars)?;
        bounds.check(LimitKind::NormalizedScalars, self.normalized_scalars)?;
        bounds.check(LimitKind::UnitEdges, self.unit_edges)?;
        if self.occurrence > 0 {
            bounds.check(LimitKind::ValueOccurrences, self.occurrence)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod decimal_measure_tests {
    use ix_trace_rs::trace;

    use super::{Decimal, Integer, Value};

    #[test]
    #[trace("FR-379-AC-8", "FR-418-AC-23")]
    fn inline_decimal_measure_includes_materialized_coefficient_caches() {
        let value = Value::Decimal(Decimal::new(Integer::from(10_i64), 1));
        let before = value.retained_bytes();
        let decimal = value.as_decimal().unwrap();
        let retained = decimal.representation().coefficient();
        let normalized = decimal.normalized().coefficient();
        let _ = retained.as_big();
        let _ = normalized.as_big();
        let after = value.retained_bytes();
        assert!(after > before);
        assert_eq!(
            after,
            core::mem::size_of::<Value>() + retained.retained_bytes() + normalized.retained_bytes(),
        );
    }
}

fn interval(measure: &mut Measure, interval: &IntegerInterval) {
    for endpoint in [interval.lower(), interval.upper()] {
        measure.integer_bits(endpoint.magnitude_bits());
    }
}

fn interval_bytes(interval: &IntegerInterval) -> usize {
    interval
        .lower()
        .retained_bytes()
        .saturating_add(interval.upper().retained_bytes())
}

fn rational(measure: &mut Measure, domain: &RationalDomain) {
    interval(measure, domain.numerator());
    interval(measure, domain.denominator());
}

fn rational_domain_bytes(domain: &RationalDomain) -> usize {
    interval_bytes(domain.numerator()).saturating_add(interval_bytes(domain.denominator()))
}

fn decimal<E>(
    measure: &mut Measure,
    domain: &DecimalType,
    traversal: &mut Traversal<'_, E>,
) -> Result<(), OperationError<E>> {
    for endpoint in [domain.lower(), domain.upper()] {
        traversal.poll()?;
        measure.integer_bits(endpoint.magnitude_bits());
        measure.decimal_digits = measure
            .decimal_digits
            .max(endpoint.decimal_digits_with_traversal(traversal)?);
    }
    Ok(())
}

fn decimal_type_bytes(decimal: &DecimalType) -> usize {
    decimal
        .lower()
        .retained_bytes()
        .saturating_add(decimal.upper().retained_bytes())
}

fn quantity_type_bytes<E>(
    quantity: &BoundedQuantityType,
    traversal: &mut Traversal<'_, E>,
) -> Result<usize, OperationError<E>> {
    let mut bytes = quantity.unit().retained_bytes_with_traversal(traversal)?;
    for bound in [quantity.min(), quantity.max()].into_iter().flatten() {
        bytes = bytes.saturating_add(bound.retained_bytes());
    }
    Ok(bytes)
}

fn carried_quantity_bytes<E>(
    quantity: &CarriedQuantityType,
    traversal: &mut Traversal<'_, E>,
) -> Result<usize, OperationError<E>> {
    let mut bytes = quantity.unit().retained_bytes_with_traversal(traversal)?;
    match quantity.carrier() {
        QuantityCarrier::Decimal(domain) => {
            bytes = bytes.saturating_add(decimal_type_bytes(domain));
        }
        QuantityCarrier::Integer { domain, .. } => {
            bytes = bytes.saturating_add(interval_bytes(domain));
        }
        QuantityCarrier::Rational(domain) => {
            bytes = bytes.saturating_add(rational_domain_bytes(domain));
        }
    }
    Ok(bytes)
}

impl ValueType {
    /// The quantities of this one descriptor node that `Bounds` limit; its
    /// child links are the caller's to follow.
    #[implements("FR-418-AC-23")]
    pub(super) fn node_measure<E>(
        &self,
        traversal: &mut Traversal<'_, E>,
    ) -> Result<Measure, OperationError<E>> {
        traversal.poll()?;
        let mut measure = Measure::default();
        match self {
            Self::Int(domain) => interval(&mut measure, domain),
            Self::Rational(domain) => rational(&mut measure, domain),
            Self::Decimal(domain) => decimal(&mut measure, domain, traversal)?,
            Self::Float(domain) => measure.integer_bits(u64::from(domain.width().bits())),
            Self::Quantity(unit) => measure.unit(unit),
            Self::CarriedQuantity(quantity) => {
                measure.unit(quantity.unit());
                match quantity.carrier() {
                    QuantityCarrier::Decimal(domain) => decimal(&mut measure, domain, traversal)?,
                    QuantityCarrier::Integer { domain, .. } => interval(&mut measure, domain),
                    QuantityCarrier::Rational(domain) => rational(&mut measure, domain),
                }
            }
            Self::BoundedQuantity(quantity) => {
                measure.unit(quantity.unit());
                for endpoint in [quantity.min(), quantity.max()].into_iter().flatten() {
                    measure.unit(endpoint.unit());
                    measure.integer_bits(endpoint.magnitude().max_part_bits());
                }
            }
            Self::Boolean
            | Self::Integer
            | Self::Text(_)
            | Self::String
            | Self::Bytes
            | Self::JsonObject
            | Self::ClockReference
            | Self::Uuid
            | Self::Timestamp
            | Self::Enum(_)
            | Self::Option(_)
            | Self::Composite(_)
            | Self::Collection(_)
            | Self::Map(_)
            | Self::Reference(_)
            | Self::Population(_) => {}
        }
        Ok(measure)
    }

    /// Bytes and limited quantities of this descriptor and every descriptor
    /// nested in it, walked without recursion. A link a constructor formed
    /// retains the measure of the subtree it holds, and the walk reads it
    /// instead of descending; a hand-built link is walked.
    #[implements("FR-379-AC-8", "FR-418-AC-23", "FR-418-AC-24")]
    pub(super) fn graph_measure<E>(
        &self,
        traversal: &mut Traversal<'_, E>,
    ) -> Result<Measure, OperationError<E>> {
        let mut measure = Measure::default();
        let mut pending = Worklist::new();
        traversal.push_pending(&mut pending, self)?;
        while let Some(node) = pending.pop() {
            traversal.poll()?;
            measure.absorb(&node.node_measure(traversal)?);
            match node {
                Self::Int(interval) => measure.add_bytes(interval_bytes(interval)),
                Self::Rational(domain) => measure.add_bytes(rational_domain_bytes(domain)),
                Self::Decimal(domain) => measure.add_bytes(decimal_type_bytes(domain)),
                Self::Quantity(unit) => {
                    measure.add_bytes(unit.retained_bytes_with_traversal(traversal)?)
                }
                Self::CarriedQuantity(quantity) => {
                    measure.add_bytes(retained_arc_bytes::<CarriedQuantityType>());
                    measure.add_bytes(carried_quantity_bytes(quantity, traversal)?);
                }
                Self::Enum(shape) => {
                    measure.add_bytes(retained_capacity_bytes::<crate::identity::VariantId>(
                        shape.variants.capacity(),
                    ));
                    for variant in shape.variants() {
                        traversal.poll()?;
                        measure.add_bytes(variant.retained_bytes());
                    }
                }
                Self::Option(link) => {
                    measure.add_bytes(retained_arc_bytes::<OptionType>());
                    match link.recorded_measure() {
                        Some(held) => measure.absorb(held),
                        None => traversal.push_pending(&mut pending, link.payload())?,
                    }
                }
                Self::Composite(key) => measure.add_bytes(key.retained_bytes()),
                Self::Collection(link) => {
                    measure.add_bytes(retained_arc_bytes::<CollectionType>());
                    match link.recorded_measure() {
                        Some(held) => measure.absorb(held),
                        None => traversal.push_pending(&mut pending, link.element())?,
                    }
                }
                Self::Map(link) => {
                    measure.add_bytes(retained_arc_bytes::<MapType>());
                    match link.recorded_measure() {
                        Some(held) => measure.absorb(held),
                        None => {
                            traversal.push_pending(&mut pending, link.key())?;
                            traversal.push_pending(&mut pending, link.values())?;
                        }
                    }
                }
                Self::BoundedQuantity(quantity) => {
                    measure.add_bytes(retained_arc_bytes::<BoundedQuantityType>());
                    measure.add_bytes(quantity_type_bytes(quantity, traversal)?);
                }
                Self::Reference(reference) => measure.add_bytes(reference.retained_bytes()),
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
                | Self::Population(_) => {}
            }
        }
        Ok(measure)
    }
}

/// Which inner descriptors of `declared` the child value `child` holds in the
/// same shared allocation: the payload of an option, the element of a
/// collection, or the key and the values of a map. An equal descriptor built
/// separately, or a more specific one, is a different allocation.
#[implements("FR-418-AC-32")]
fn carried_by(declared: &ValueType, child: &Value) -> [bool; 2] {
    match (declared, child) {
        (ValueType::Option(link), Value::Option(child)) => {
            [link.payload().shares_link(&child.payload_type), false]
        }
        (ValueType::Collection(link), Value::Collection(child)) => [
            link.element()
                .shares_link(child.collection_type().element()),
            false,
        ],
        (ValueType::Map(link), Value::Map(child)) => [
            link.key().shares_link(child.map_type().key()),
            link.values().shares_link(child.map_type().values()),
        ],
        _ => [false, false],
    }
}

/// The inner descriptors carried by at least one of two children.
fn either([a, b]: [bool; 2], [c, d]: [bool; 2]) -> [bool; 2] {
    [a || c, b || d]
}

impl ValueType {
    /// Whether two descriptors are handles to one shared link allocation. A
    /// descriptor with no shared link is never the same allocation as another.
    #[implements("FR-418-AC-32")]
    fn shares_link(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Option(a), Self::Option(b)) => crate::StorageBox::ptr_eq(a, b),
            (Self::Collection(a), Self::Collection(b)) => crate::StorageBox::ptr_eq(a, b),
            (Self::Map(a), Self::Map(b)) => crate::StorageBox::ptr_eq(a, b),
            (Self::CarriedQuantity(a), Self::CarriedQuantity(b)) => crate::StorageBox::ptr_eq(a, b),
            (Self::BoundedQuantity(a), Self::BoundedQuantity(b)) => crate::StorageBox::ptr_eq(a, b),
            _ => false,
        }
    }

    /// The measure an aggregate adds for a declared descriptor it holds. The
    /// bytes below an inner descriptor that a child value holds in the same
    /// allocation are already in that child's measure and are left out; every
    /// limited quantity of the whole descriptor is kept.
    #[implements("FR-418-AC-32")]
    fn held_measure<E>(
        &self,
        carried: [bool; 2],
        traversal: &mut Traversal<'_, E>,
    ) -> Result<Measure, OperationError<E>> {
        let mut measure = self.graph_measure(traversal)?;
        let inner = match self {
            Self::Option(link) => [Some(link.payload()), None],
            Self::Collection(link) => [Some(link.element()), None],
            Self::Map(link) => [Some(link.key()), Some(link.values())],
            _ => [None, None],
        };
        for (inner, carried) in inner.into_iter().zip(carried) {
            if let (Some(inner), true) = (inner, carried) {
                let bytes = inner.graph_measure(traversal)?.bytes;
                measure.bytes = measure.bytes.saturating_sub(bytes);
            }
        }
        Ok(measure)
    }
}

impl MapType {
    /// The measure of the key and value descriptors a map link holds.
    #[implements("FR-418-AC-24")]
    pub(crate) fn link_measure<E>(
        &self,
        traversal: &mut Traversal<'_, E>,
    ) -> Result<Measure, OperationError<E>> {
        let mut measure = self.key().graph_measure(traversal)?;
        measure.absorb(&self.values().graph_measure(traversal)?);
        Ok(measure)
    }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Value {
    /// The measure of a node that holds no child value, or the retained
    /// measure of an aggregate, formed when it was built.
    #[implements("FR-418-AC-23", "FR-418-AC-24")]
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        self.decimal_view() matches Some(decimal) ==> (
            result matches Ok(measure) ==> measure.has_decimal_quantities(&decimal)
        )
    ))]
    pub(crate) fn measure_with_traversal<E>(
        &self,
        traversal: &mut Traversal<'_, E>,
    ) -> Result<Measure, OperationError<E>> {
        traversal.poll()?;
        match self.as_decimal() {
            Some(decimal) => Measure::decimal_with_traversal(decimal, traversal),
            None => self.measure_other_with_traversal(traversal),
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(requires self.decimal_view().is_none()))]
    #[cfg_attr(verus_keep_ghost, verifier::external_body)]
    fn measure_other_with_traversal<E>(
        &self,
        traversal: &mut Traversal<'_, E>,
    ) -> Result<Measure, OperationError<E>> {
        let mut measure = Measure::default();
        match self {
            Self::Option(option) => return Ok(option.measure),
            Self::Composite(composite) => return Ok(composite.measure),
            Self::Union(union) => return Ok(union.measure),
            Self::Collection(collection) => return Ok(*collection.measure()),
            Self::Map(map) => return Ok(*map.measure()),
            Self::Integer(integer) => {
                measure.integer_bits(integer.magnitude_bits());
                measure.add_bytes(integer.retained_bytes());
            }
            Self::Rational(rational) => {
                measure.integer_bits(rational.max_part_bits());
                measure.add_bytes(rational.retained_bytes());
            }
            Self::Decimal(_) => unreachable!("the Decimal branch measures its own payload"),
            Self::Quantity(quantity) => {
                measure.integer_bits(quantity.magnitude().max_part_bits());
                measure.unit(quantity.unit());
                measure.add_bytes(
                    quantity
                        .magnitude()
                        .retained_bytes()
                        .saturating_add(quantity.unit().retained_bytes_with_traversal(traversal)?),
                );
            }
            Self::Float(value) => measure.integer_bits(u64::from(value.width().bits())),
            Self::Text(text) => {
                let input = text.payload().as_str();
                measure.text_input_bytes = crate::length_amount(input.len());
                for _ in input.chars() {
                    traversal.poll()?;
                    measure.text_scalars += 1;
                }
                if text.text_type().profile().normalization().is_some() {
                    for _ in text.retained().chars() {
                        traversal.poll()?;
                        measure.normalized_scalars += 1;
                    }
                }
                measure.add_bytes(text.retained_bytes());
            }
            Self::String(text) => {
                measure.occurrence = 1;
                measure.text_input_bytes = crate::length_amount(text.len());
                for _ in text.chars() {
                    traversal.poll()?;
                    measure.text_scalars += 1;
                }
                measure.add_bytes(text.capacity());
            }
            Self::Bytes(bytes) => {
                measure.occurrence = 1;
                measure.text_input_bytes = crate::length_amount(bytes.len());
                measure.add_bytes(bytes.capacity());
            }
            Self::JsonObject(json) => {
                measure.text_input_bytes = crate::length_amount(json.canonical_text().len());
                measure.add_bytes(json.retained_bytes());
            }
            Self::ClockReference(reference) => {
                measure.text_input_bytes = crate::length_amount(reference.text().len());
                measure.add_bytes(reference.retained_bytes());
            }
            Self::Enum(member) => measure.add_bytes(member.variant().retained_bytes()),
            Self::Population(population) => measure.add_bytes(population.retained_bytes()),
            Self::Reference(reference) => measure.add_bytes(reference.retained_bytes()),
            Self::Boolean(_)
            | Self::Uuid(_)
            | Self::Timestamp(_)
            | Self::UnavailableSequenceOccurrence => {}
        }
        Ok(measure)
    }
}

impl OptionValue {
    #[implements("FR-418-AC-24")]
    pub(super) fn measure_of<E>(
        payload_type: &ValueType,
        payload: Option<&Value>,
        occ: &Integer,
        traversal: &mut Traversal<'_, E>,
    ) -> Result<Measure, OperationError<E>> {
        let mut measure = Measure::default();
        measure.add_bytes(retained_value_arc_bytes::<OptionValue>());
        measure.add_bytes(occ.retained_bytes());
        let carried = payload.map_or([false, false], |payload| carried_by(payload_type, payload));
        measure.absorb(&payload_type.held_measure(carried, traversal)?);
        if let Some(payload) = payload {
            measure.absorb(&payload.measure_with_traversal(traversal)?);
        }
        Ok(measure)
    }
}

impl super::CompositeValue {
    #[implements("FR-418-AC-24")]
    pub(super) fn measure_of<E>(
        declaration: &NodeKey,
        slots: &[FieldValue],
        capacity: usize,
        occ: &Integer,
        traversal: &mut Traversal<'_, E>,
    ) -> Result<Measure, OperationError<E>> {
        let mut measure = Measure::default();
        measure.add_bytes(retained_value_arc_bytes::<super::CompositeValue>());
        measure.add_bytes(retained_capacity_bytes::<FieldValue>(capacity));
        measure.add_bytes(declaration.retained_bytes());
        measure.add_bytes(occ.retained_bytes());
        for slot in slots {
            if let FieldValue::Present(value) = slot {
                measure.absorb(&value.measure_with_traversal(traversal)?);
            }
        }
        Ok(measure)
    }
}

impl UnionValue {
    #[implements("FR-418-AC-24")]
    pub(super) fn measure_of<E>(
        member: &UnionMember,
        payload: &[Value],
        capacity: usize,
        occ: &Integer,
        traversal: &mut Traversal<'_, E>,
    ) -> Result<Measure, OperationError<E>> {
        let mut measure = Measure::default();
        measure.add_bytes(retained_value_arc_bytes::<UnionValue>());
        measure.add_bytes(retained_capacity_bytes::<Value>(capacity));
        measure.add_bytes(member.declaration().retained_bytes());
        measure.add_bytes(member.variant().retained_bytes());
        measure.add_bytes(occ.retained_bytes());
        for value in payload {
            measure.absorb(&value.measure_with_traversal(traversal)?);
        }
        Ok(measure)
    }
}

impl CollectionValue {
    #[implements("FR-418-AC-24")]
    pub(crate) fn measure_of<E>(
        collection_type: &CollectionType,
        elements: &[Value],
        capacity: usize,
        occ: &Integer,
        traversal: &mut Traversal<'_, E>,
    ) -> Result<Measure, OperationError<E>> {
        let mut measure = Measure::default();
        measure.add_bytes(retained_value_arc_bytes::<CollectionValue>());
        measure.add_bytes(retained_capacity_bytes::<Value>(capacity));
        measure.add_bytes(occ.retained_bytes());
        let element = collection_type.element();
        let mut carried = [false, false];
        for value in elements {
            traversal.poll()?;
            carried = either(carried, carried_by(element, value));
            measure.absorb(&value.measure_with_traversal(traversal)?);
        }
        measure.absorb(&element.held_measure(carried, traversal)?);
        Ok(measure)
    }
}

impl MapValue {
    #[implements("FR-418-AC-24")]
    pub(crate) fn measure_of<E>(
        map_type: &MapType,
        entries: &[(Value, Value)],
        capacity: usize,
        occ: &Integer,
        traversal: &mut Traversal<'_, E>,
    ) -> Result<Measure, OperationError<E>> {
        let mut measure = Measure::default();
        measure.add_bytes(retained_value_arc_bytes::<MapValue>());
        measure.add_bytes(retained_capacity_bytes::<(Value, Value)>(capacity));
        measure.add_bytes(occ.retained_bytes());
        let mut keys = [false, false];
        let mut values = [false, false];
        for (key, value) in entries {
            traversal.poll()?;
            keys = either(keys, carried_by(map_type.key(), key));
            values = either(values, carried_by(map_type.values(), value));
            measure.absorb(&key.measure_with_traversal(traversal)?);
            measure.absorb(&value.measure_with_traversal(traversal)?);
        }
        measure.absorb(&map_type.key().held_measure(keys, traversal)?);
        measure.absorb(&map_type.values().held_measure(values, traversal)?);
        Ok(measure)
    }
}
