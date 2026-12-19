// SPDX-License-Identifier: AGPL-3.0-or-later
//! Exact kernel `Value`/`ValueType` and composite construction.
//!
//! Every kernel-crossing payload is trimmed to the bare id(s) it needs. The
//! declaration *registry* (duplicate-key checks, the recursion rule,
//! generalization, `Reference<T>` target lookup) is the caller's, not the
//! kernel's.
//!
//! - `ValueType::Enum(EnumShape)`: the shape carries its admitted variants
//!   inline, as a canonically ranked list of structural `VariantId`s, so
//!   `ValueType::admits` needs no declaration lookup at all -- membership and
//!   rank agreement are checked against the shape the type itself carries.
//!   `Value::Enum(EnumMember)` carries one variant's identity plus its
//!   zero-based canonical rank, so ordering (`crate::key::compare_keys`) needs no
//!   declaration lookup either.
//! - `ValueType::Reference(EffectiveId)`; the value payload
//!   `Value::Reference(ObjectReference)` carries the triple (`EffectiveId`,
//!   `UniverseId`, `ObjectId`) from [`crate::reference`].
//! - `ValueType::Quantity(UnitId)`; `Value::Quantity` carries
//!   [`crate::quantity::Quantity`], a bare `(magnitude, UnitId)` pair with no
//!   unit-graph declaration.
//! - `Value::Population(PopulationId)`: the kernel carries the identity
//!   alone, never the population binding a caller's model owns.
//!   `ValueType::Population(Option<u64>)` holds the declared maximum.
//!   The declared-maximum comparison is a caller-layer check: the
//!   caller resolves a `PopulationId` to its binding and compares the binding's
//!   own declared maximum there, since this leaf crate has no way to resolve a
//!   `PopulationId` to anything. Kernel `ValueType::admits` refuses every
//!   population pair outright (FR-089-AC-6): every
//!   `(ValueType::Population(_), Value::Population(_))` pair falls through to
//!   `admits`'s catch-all and returns `false`.
//! - `record`/`tuple`/`evaluate_record`/`evaluate_tuple` are free functions taking
//!   the declared shape directly (`&[FieldDeclaration]` or `&[ValueType]`)
//!   rather than looking it up in a registry. The kernel trusts the shape its
//!   caller hands it.
//! - [`UnionMember::from_admitted`] retains the checking stage's verified
//!   (union declaration, FR-441 case name) binding. A union
//!   value shares that binding with its positional payload; `Composite`
//!   remains the type shape, and SV owns the member list. Case-name UTF-8
//!   bytes supply its FR-144 canonical key.
//! - [`from_admitted_slots`] is a trusted, unchecked composite constructor, `pub`
//!   for a caller that has independently checked a value against its own
//!   registry, mirroring [`OptionValue::from_admitted`]'s identical role.

use crate::JsonObject;
use crate::ValueArc;
use crate::clock_reference::ClockPlaceReference;
use alloc::sync::Arc;
use alloc::{boxed::Box, string::String, vec, vec::Vec};
use core::alloc::Layout;
use core::cell::{Cell, RefCell};
use core::convert::Infallible;
use core::fmt;
use core::sync::atomic::AtomicUsize;
use ix_trace_rs::implements;

use crate::accounting::{Charge, ChargePoint, LimitKind, Meter};
use crate::accounting_v2::{
    AdmissionResult, BulkPhase, CancellationStatus, Cursor, EventDescriptor, EventKind,
    GrantRequest, PreflightOutcome, PreflightStop, SizeIncrement,
};
use crate::collection::{CollectionType, CollectionValue, MapType, MapValue};
use crate::decimal::{Decimal, DecimalType};
use crate::identity::{
    EffectiveId, EmptyVariantName, MemberId, MemberOwner, PopulationId, UnitId, VariantId,
};
use crate::ieee::{FloatType, IeeeValue};
use crate::integer::{Integer, IntegerInterval};
use crate::node::NodeKey;
use crate::outcome::{CheckedInvariantCause, Outcome, Refusal, Stop, Undefined};
use crate::quantity::{BoundedQuantityType, CarriedQuantityType, Quantity, QuantityCarrier};
use crate::rational::{Rational, RationalDomain};
use crate::reference::ObjectReference;
use crate::text::{Text, TextType};

fn retained_capacity_bytes<T>(capacity: usize) -> usize {
    capacity.saturating_mul(core::mem::size_of::<T>())
}

fn retained_arc_bytes<T>() -> usize {
    Layout::new::<[AtomicUsize; 2]>()
        .extend(Layout::new::<T>())
        .map(|(layout, _)| layout.pad_to_align().size())
        .unwrap_or(usize::MAX)
}

mod fold;
mod native;
mod value_type;
pub use native::{Timestamp, Uuid};

/// The admitted identity of one union member, retaining its case name
/// alongside the FR-441 structural pair. This is a
/// member handle, not a member registry or a declaration-position rank.
#[derive(Clone, Debug, Eq)]
pub struct UnionMember {
    declaration: NodeKey,
    variant: VariantId,
    identifier: String,
}

impl UnionMember {
    /// Compare this borrowed binding through the caller's original policy.
    #[implements("FR-418-AC-2", "FR-418-AC-6")]
    pub fn same_with_funding<E>(
        &self,
        other: &Self,
        before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<bool, crate::ValueFundingError<E>> {
        self.same_funded(other, &mut crate::value_funding::Funding::new(before))
    }

    #[implements("FR-418-AC-2", "FR-418-AC-6")]
    fn same_funded<E>(
        &self,
        other: &Self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<bool, crate::ValueFundingError<E>> {
        if self
            .declaration
            .compare_funded(&other.declaration, funding)?
            .is_ne()
        {
            return Ok(false);
        }
        if !self.variant.equal_funded(&other.variant, funding)? {
            return Ok(false);
        }
        funding
            .bytes(self.identifier.as_bytes(), other.identifier.as_bytes())
            .map(core::cmp::Ordering::is_eq)
    }

    /// Retain an admitted union declaration and exact member name.
    /// The caller checks that this member belongs to the declaration.
    pub fn from_admitted(
        declaration: NodeKey,
        identifier: impl Into<String>,
    ) -> Result<Self, EmptyVariantName> {
        let identifier = identifier.into();
        let variant = VariantId::new(declaration.clone(), identifier.clone())?;
        Ok(Self {
            declaration,
            variant,
            identifier,
        })
    }

    /// The union declaration in the admitted package.
    pub fn declaration(&self) -> &NodeKey {
        &self.declaration
    }

    /// The FR-441 structural member identity.
    pub fn variant(&self) -> &VariantId {
        &self.variant
    }

    /// The admitted case name, whose UTF-8 bytes define key order.
    pub fn identifier(&self) -> &str {
        &self.identifier
    }
}

impl PartialEq for UnionMember {
    #[implements("FR-418-AC-6")]
    fn eq(&self, other: &Self) -> bool {
        crate::value_funding::permitting(|funding| self.same_funded(other, funding))
    }
}

/// One completed union member with positional payload values. Cloning shares
/// immutable children, just as [`CompositeValue`] does; dropping uses the
/// same iterative worklist. Member lists and position types stay in SV.
#[derive(Clone)]
pub struct UnionValue {
    member: UnionMember,
    payload: Vec<Value>,
    occ: Integer,
    drop_frame: Option<Box<crate::drop_queue::DropFrame<ValueChildren>>>,
}

impl UnionValue {
    /// Materialize payload values already admitted against this member's
    /// declared positions by the caller's type environment. This is the path
    /// for a caller-admitted payload, including a conforming descendant: it
    /// checks nothing. The caller owns membership, arity, reference
    /// validation and any construction charge (FR-378).
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    pub fn from_admitted(member: UnionMember, payload: Vec<Value>) -> Value {
        crate::value_funding::permitting(|funding| {
            Self::from_admitted_funded(member, payload, funding)
        })
    }

    /// Move admitted union inputs through the original caller capability.
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    pub fn from_admitted_with_funding<E>(
        member: UnionMember,
        payload: Vec<Value>,
        before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<Value, crate::ValueFundingError<E>> {
        Self::from_admitted_funded(
            member,
            payload,
            &mut crate::value_funding::Funding::new(before),
        )
    }
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    fn from_admitted_funded<E>(
        member: UnionMember,
        payload: Vec<Value>,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Value, crate::ValueFundingError<E>> {
        let mut occ = funding.integer_units(1)?;
        for value in &payload {
            funding.work(1)?;
            let child = value.occ_funded(funding)?;
            occ = funding.add(&occ, &child)?;
        }
        value_arc_funded(
            Self {
                member,
                payload,
                occ,
                drop_frame: None,
            },
            funding,
        )
        .map(Value::Union)
    }

    /// The union declaration key.
    pub fn declaration(&self) -> &NodeKey {
        self.member.declaration()
    }

    /// The active member's identity and admitted identifier key.
    pub fn member(&self) -> &UnionMember {
        &self.member
    }

    /// The active member's structural identity.
    pub fn variant(&self) -> &VariantId {
        self.member.variant()
    }

    /// Payload values in declared position order.
    pub fn payload(&self) -> &[Value] {
        &self.payload
    }
}

impl FramedValue for UnionValue {
    #[implements("FR-418-AC-4", "FR-418-AC-5")]
    fn frame(&mut self) -> &mut Option<Box<crate::drop_queue::DropFrame<ValueChildren>>> {
        &mut self.drop_frame
    }
}
impl Drop for UnionValue {
    #[implements("FR-418-AC-4", "FR-418-AC-5")]
    fn drop(&mut self) {
        enqueue_children(
            &mut self.drop_frame,
            ValueChildren::Values(core::mem::take(&mut self.payload)),
        );
    }
}

impl fmt::Debug for UnionValue {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        DebugWriter::new(formatter)
            .write(Step::Union(self))
            .map(|_peak| ())
    }
}

/// Construct an admitted member using its declared position types, looked
/// up by the caller. This is the exact path: it checks arity and kernel
/// position admission with [`ValueType::admits`], so a descendant-declared
/// payload is refused. It does not check registry membership or reference
/// conformance. A caller-admitted payload goes through
/// [`UnionValue::from_admitted`] (FR-378).
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
pub fn union(
    shape: &[ValueType],
    member: UnionMember,
    payload: Vec<Value>,
) -> Result<Value, ConstructionRefusal> {
    crate::value_funding::permitting(|funding| union_funded(shape, member, payload, funding))
}

/// Construct the original union payload under native caller admission.
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
pub fn union_with_funding<E>(
    shape: &[ValueType],
    member: UnionMember,
    payload: Vec<Value>,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Result<Value, ConstructionRefusal>, crate::ValueFundingError<E>> {
    union_funded(
        shape,
        member,
        payload,
        &mut crate::value_funding::Funding::new(before),
    )
}
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
fn union_funded<E>(
    shape: &[ValueType],
    member: UnionMember,
    payload: Vec<Value>,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<Result<Value, ConstructionRefusal>, crate::ValueFundingError<E>> {
    funding.work(1)?;
    if let Err(error) = check_union_arity(shape, payload.len()) {
        return Ok(Err(error));
    }
    for (position, (value_type, value)) in shape.iter().zip(&payload).enumerate() {
        funding.work(1)?;
        if !value_type.admits_funded(value, funding)? {
            return Ok(refuse(
                Component::Position(position),
                ConstructionCause::TypeMismatch,
            ));
        }
    }
    UnionValue::from_admitted_funded(member, payload, funding).map(Ok)
}

/// Evaluate a checked union member in position order, stopping at the first
/// unavailable argument, then charge `composite.result-retain`. Arity is
/// checked before evaluating any argument. The member and shape must have
/// been resolved together by the caller's type environment.
pub fn evaluate_union(
    shape: &[ValueType],
    member: UnionMember,
    payload: Vec<Deferred<'_>>,
    meter: &mut Meter,
) -> Result<Outcome<Value>, ConstructionRefusal> {
    check_union_arity(shape, payload.len())?;
    let mut values = Vec::with_capacity(shape.len());
    for (value_type, expression) in shape.iter().zip(payload) {
        match admitted(value_type, expression(meter)) {
            Ok(value) => values.push(value),
            Err(stop) => return Ok(Outcome::from_stop(Err(stop))),
        }
    }
    Ok(retain_composite(
        UnionValue::from_admitted(member, values),
        meter,
    ))
}

fn check_union_arity(shape: &[ValueType], supplied: usize) -> Result<(), ConstructionRefusal> {
    if shape.len() != supplied {
        return refuse(
            Component::Value,
            ConstructionCause::WrongArity {
                declared: shape.len(),
                supplied,
            },
        );
    }
    Ok(())
}

/// The inline, *ranked* set of an enum type's admitted variants. The kernel `ValueType::Enum` carries its variant set
/// directly, as structural [`VariantId`] values, so `admits` is a pure
/// set-membership test needing no declaration lookup. The variants are held as a canonically
/// ordered list, not an identity-ordered set: QSpec-FR-144's enumeration key row (QSpec-FR-144-AC-9) fixes
/// canonical order as declaration position for an `ordered enum` and
/// case-identifier byte order for an unordered one, never the `VariantId`
/// identity. The caller knows the declaration's ordered flag and supplies
/// `variants` already in that canonical order; each variant's
/// zero-based index in the list is its *rank* ([`Self::rank`]), which
/// [`EnumMember`] carries next to its `VariantId` (an enum value
/// carries its `VariantId` and its rank). Two shapes are the same shape
/// exactly when they admit the same variants in the same canonical order and
/// agree on [`Self::is_ordered`].
#[derive(Debug, Eq)]
pub struct EnumShape {
    ordered: bool,
    variants: Vec<VariantId>,
}

impl Clone for EnumShape {
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    fn clone(&self) -> Self {
        crate::value_funding::permitting(|funding| self.copy_funded(funding))
    }
}

impl EnumShape {
    #[implements("FR-418-AC-2")]
    pub(crate) fn comparison_census_count(&self) -> usize {
        self.variants.len()
    }

    #[implements("FR-418-AC-2")]
    pub(crate) fn comparison_work_bound(&self) -> Option<usize> {
        let mut work = 1_usize.checked_add(self.variants.len())?;
        for variant in &self.variants {
            work = work.checked_add(variant.comparison_work_bound()?)?;
        }
        Some(work)
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11", "FR-418-AC-13")]
    pub(crate) fn copy_funded<E>(
        &self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Self, crate::ValueFundingError<E>> {
        funding.work(1)?;
        let mut variants = funding.vector(crate::ValueRetention::Kept, self.variants.len())?;
        for variant in &self.variants {
            funding.work(1)?;
            variants.push(variant.copy_funded(funding)?);
        }
        Ok(Self {
            ordered: self.ordered,
            variants,
        })
    }

    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn compare_funded<E>(
        &self,
        other: &Self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<core::cmp::Ordering, crate::ValueFundingError<E>> {
        funding.work(1)?;
        let order = self.ordered.cmp(&other.ordered);
        if order.is_ne() {
            return Ok(order);
        }
        for (left, right) in self.variants.iter().zip(&other.variants) {
            funding.work(1)?;
            let order = left.compare_funded(right, funding)?;
            if order.is_ne() {
                return Ok(order);
            }
        }
        Ok(self.variants.len().cmp(&other.variants.len()))
    }
    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn equal_funded<E>(
        &self,
        other: &Self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<bool, crate::ValueFundingError<E>> {
        self.compare_funded(other, funding)
            .map(core::cmp::Ordering::is_eq)
    }
}

impl EnumShape {
    /// The enum shape admitting exactly `variants`, supplied already in QSpec-FR-141
    /// canonical order (declaration order when `ordered`, case-identifier byte
    /// order otherwise): the caller's responsibility at admission.
    pub fn new(ordered: bool, variants: impl IntoIterator<Item = VariantId>) -> Self {
        Self {
            ordered,
            variants: variants.into_iter().collect(),
        }
    }

    /// Whether the declaration this shape describes selects `ordered enum`
    /// semantics (QSpec-FR-141-AC-5): only an ordered enum admits an ordering
    /// operator.
    pub fn is_ordered(&self) -> bool {
        self.ordered
    }

    /// Whether `variant` is one of this shape's admitted variants.
    pub fn contains(&self, variant: &VariantId) -> bool {
        self.rank(variant).is_some()
    }

    /// `variant`'s zero-based index in this shape's canonical member list, or
    /// `None` when `variant` is not one of this shape's admitted variants.
    pub fn rank(&self, variant: &VariantId) -> Option<u32> {
        self.variants
            .iter()
            .position(|candidate| candidate == variant)
            .map(|position| {
                u32::try_from(position)
                    .expect("an admitted enum has far fewer than u32::MAX variants")
            })
    }

    /// The admitted variants, in canonical (rank) order.
    pub fn variants(&self) -> impl Iterator<Item = &VariantId> + '_ {
        self.variants.iter()
    }
}

/// A completed enum value: its variant identity and its canonical rank next
/// to it (an enum value carries its `VariantId`
/// and its rank, the variant's zero-based index in the QSpec-FR-141 canonical
/// member list). Identity and equality use `variant` alone
/// (the kernel equality leaf match, "Identity and equality use the
/// `VariantId` only"); `rank` exists purely so the kernel's own canonical key
/// (`compare_keys`, QSpec-FR-144) can order same-enum values
/// without any declaration lookup. [`ValueType::admits`] refuses a value
/// whose claimed rank disagrees with the shape's own ranked list, so a
/// well-formed `EnumMember` always has `shape.rank(member.variant()) ==
/// Some(member.rank())` for the `EnumShape` it was admitted against.
#[derive(Debug, Eq, PartialEq)]
pub struct EnumMember {
    variant: VariantId,
    rank: u32,
}

impl Clone for EnumMember {
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    fn clone(&self) -> Self {
        crate::value_funding::permitting(|funding| self.copy_funded(funding))
    }
}
impl EnumMember {
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    fn copy_funded<E>(
        &self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Self, crate::ValueFundingError<E>> {
        Ok(Self {
            variant: self.variant.copy_funded(funding)?,
            rank: self.rank,
        })
    }

    /// Pair a variant identity with its claimed canonical rank. This
    /// constructor performs no validation of its own -- [`ValueType::admits`]
    /// is where a mismatched pair is caught.
    pub fn new(variant: VariantId, rank: u32) -> Self {
        Self { variant, rank }
    }

    /// The variant identity: the only component identity and equality use.
    pub fn variant(&self) -> &VariantId {
        &self.variant
    }

    /// This member's zero-based index in its enum's QSpec-FR-141 canonical member
    /// list.
    pub fn rank(&self) -> u32 {
        self.rank
    }
}

/// A declared kernel value type. Two types are the same type exactly when
/// they are equal, collection bounds included.
///
/// `Clone`, `PartialEq`, `Hash`, `Debug` and `Drop` are hand-written so that
/// no walk over a type uses the host stack in proportion to its nesting
/// depth: a type of any depth clones, compares, hashes, formats and drops on
/// a small fixed stack, such as a no_std target's. `Debug` prints what
/// `#[derive(Debug)]` printed, except that in alternate mode a leaf gets
/// plain `{:#?}`, so the caller's format flags reach compact-mode leaves
/// only.
///
/// A nested type is shared behind an `Arc`, so cloning a type, or declaring
/// a value's payload type from a type it already holds, costs one reference
/// count however deep the type runs: a value `N` levels deep holds `O(N)`
/// type nodes, not `O(N^2)`.
///
/// filament:canonical
#[derive(Eq)]
pub enum ValueType {
    /// `Boolean`.
    Boolean,
    /// The unbounded mathematical `Integer`.
    Integer,
    /// A bounded `Int[lo, hi]`.
    Int(IntegerInterval),
    /// A `Rational[n1, n2; d1, d2]` domain.
    Rational(RationalDomain),
    /// A `Decimal[lo, hi; smin, smax; mode]`.
    Decimal(DecimalType),
    /// A `Float32[mode]` or `Float64[mode]`.
    Float(FloatType),
    /// A quantity in exactly this unit.
    Quantity(UnitId),
    /// A `Quantity<unit, carrier>` whose carrier identity is retained inline.
    /// Conversion and carrier membership are performed by the caller's unit
    /// evaluation layer.
    CarriedQuantity(Arc<CarriedQuantityType>),
    /// A `Text[min, max; profile]`.
    Text(TextType),
    /// An unbounded native Unicode scalar sequence, compared without text normalization.
    String,
    /// A native byte sequence.
    Bytes,
    /// A canonical RFC 8785 (JCS) JSON value.
    JsonObject,
    /// A clock-place reference: the universe and canonical `place/v2` place id text.
    ClockReference,
    /// A native opaque UUID.
    Uuid,
    /// A native signed POSIX-epoch nanosecond Timestamp.
    Timestamp,
    /// An `Enum` type admitting exactly this inline variant set.
    Enum(EnumShape),
    /// `Option<T>`: `none` or a present `T`.
    Option(Arc<ValueType>),
    /// The record, tuple or union declaration with this node key.
    Composite(NodeKey),
    /// A collection type `K<T>[min, max]`, or the unbounded `K<T>`.
    Collection(Arc<CollectionType>),
    /// A map type `Map<K, V>[min, max]`, or the unbounded `Map<K, V>`.
    Map(Arc<MapType>),
    /// A bounded quantity type `Quantity<U>[min, max]`.
    BoundedQuantity(Arc<BoundedQuantityType>),
    /// `Reference<T>` to an object of the object type with this effective
    /// identity.
    Reference(EffectiveId),
    /// The `Population<T>[N]` parameter type's declared maximum `N`, or
    /// `None` for a population with no declared maximum, which is unbounded
    /// (QSpec FR-153-AC-9).
    Population(Option<u64>),
}

impl ValueType {
    /// `K<element>[bound]`.
    pub fn collection(collection_type: CollectionType) -> Self {
        Self::Collection(Arc::new(collection_type))
    }

    /// `Quantity<U>[min, max]`.
    pub fn bounded_quantity(bounded: BoundedQuantityType) -> Self {
        Self::BoundedQuantity(Arc::new(bounded))
    }

    /// `Quantity<unit, carrier>` with structural carrier identity.
    pub fn carried_quantity(carried: CarriedQuantityType) -> Self {
        Self::CarriedQuantity(Arc::new(carried))
    }

    /// `Map<key, values>[bound]`.
    pub fn map(map_type: MapType) -> Self {
        Self::Map(Arc::new(map_type))
    }

    /// `Option<payload>`.
    pub fn option(payload: Self) -> Self {
        Self::Option(Arc::new(payload))
    }

    /// Whether `value` is a member of this declared type. This is the exact
    /// predicate: a composite is admitted only when its declaration key
    /// equals the declared one, and a collection only when its declared type
    /// is this type. It is not the conformance check for a slot that can hold
    /// a descendant declaration; a caller that admits such a value by its own
    /// conformance rule stores it through the caller-admitted paths
    /// ([`OptionValue::from_admitted`], [`from_admitted_slots`],
    /// `form` and `form_grouped`). Composite, option, collection and map
    /// values carry their declared type, which must be this
    /// type; their contents were admitted at construction. An `Enum` shape
    /// admits a `Value::Enum` exactly when the shape's own ranked list agrees
    /// with the member's claimed rank for its variant: a
    /// pure lookup against the shape, no declaration lookup needed. A map
    /// value is admitted by its exact declared `MapType`. A collection admits
    /// an unavailable occurrence marker only when its kind is `Sequence`.
    #[implements("FSpec-FR-144-AC-29", "FR-410-AC-4", "FR-418-AC-1")]
    pub fn admits(&self, value: &Value) -> bool {
        crate::value_funding::permitting(|funding| self.admits_funded(value, funding))
    }

    /// Exact membership, admitting each traversal, retained-type comparison,
    /// numeric step and actual temporary block through the supplied callback.
    /// The callback uses its original consumed scope and cancellation handle;
    /// a refusal is returned unchanged, with no later request or denied action.
    #[implements(
        "FR-418-AC-1",
        "FR-418-AC-2",
        "FR-418-AC-3",
        "FR-418-AC-4",
        "FR-418-AC-5"
    )]
    pub fn admits_with_funding<E>(
        &self,
        value: &Value,
        funding: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<bool, crate::ValueFundingError<E>> {
        self.admits_funded(value, &mut crate::value_funding::Funding::new(funding))
    }

    #[implements("FR-410-AC-4", "FR-418-AC-1", "FR-418-AC-2", "FR-418-AC-5")]
    pub(crate) fn admits_funded<'a, E>(
        &'a self,
        value: &'a Value,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<bool, crate::ValueFundingError<E>> {
        enum Task<'a> {
            Value(&'a ValueType, &'a Value),
            Entries(&'a MapType, &'a [(Value, Value)], usize, bool),
        }
        let mut tasks = Vec::new();
        funding.push(&mut tasks, Task::Value(self, value))?;
        while !tasks.is_empty() {
            funding.work(1)?;
            match tasks.pop() {
                Some(Task::Value(declared, value)) => {
                    if let (Self::Map(declared), Value::Map(map)) = (declared, value) {
                        if !map.map_type().equal_funded(declared, funding)?
                            || !u64::try_from(map.entries().len())
                                .ok()
                                .is_some_and(|count| {
                                    declared
                                        .bound()
                                        .is_none_or(|bound| bound.violation(count).is_none())
                                })
                        {
                            return Ok(false);
                        }
                        funding
                            .push(&mut tasks, Task::Entries(declared, map.entries(), 0, false))?;
                    } else if !declared.admits_leaf_funded(value, funding)? {
                        return Ok(false);
                    }
                }
                Some(Task::Entries(declared, entries, at, mapped)) => {
                    if let Some((key, value)) = entries.get(at) {
                        funding.push(
                            &mut tasks,
                            Task::Entries(
                                declared,
                                entries,
                                if mapped { at + 1 } else { at },
                                !mapped,
                            ),
                        )?;
                        funding.push(
                            &mut tasks,
                            Task::Value(
                                if mapped {
                                    declared.values()
                                } else {
                                    declared.key()
                                },
                                if mapped { value } else { key },
                            ),
                        )?;
                    }
                }
                None => break,
            }
        }
        Ok(true)
    }

    #[implements("FR-418-AC-1", "FR-418-AC-2", "FR-418-AC-7")]
    fn admits_leaf_funded<E>(
        &self,
        value: &Value,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<bool, crate::ValueFundingError<E>> {
        funding.work(1)?;
        Ok(match (self, value) {
            (Self::Boolean, Value::Boolean(_)) | (Self::Integer, Value::Integer(_)) => true,
            (Self::Int(interval), Value::Integer(integer)) => {
                interval.contains_funded(integer, funding)?
            }
            (Self::Rational(domain), Value::Rational(rational)) => {
                domain.contains_funded(rational, funding)?
            }
            (Self::Decimal(declared), Value::Decimal(decimal)) => {
                declared.contains_funded(decimal, funding)?
            }
            (Self::Float(declared), Value::Float(float)) => float.width() == declared.width(),
            (Self::Quantity(unit), Value::Quantity(quantity)) => {
                quantity.unit().equal_funded(unit, funding)?
            }
            (Self::BoundedQuantity(bounded), Value::Quantity(quantity)) => {
                bounded.admits_funded(quantity, funding)?
            }
            (Self::Text(declared), Value::Text(text)) => text.text_type() == declared,
            (Self::String, Value::String(_)) => true,
            (Self::Bytes, Value::Bytes(_)) | (Self::JsonObject, Value::JsonObject(_)) => true,
            (Self::ClockReference, Value::ClockReference(_)) => true,
            (Self::Uuid, Value::Uuid(_)) | (Self::Timestamp, Value::Timestamp(_)) => true,
            (Self::Enum(shape), Value::Enum(member)) => {
                let mut rank = None;
                for (at, variant) in shape.variants().enumerate() {
                    funding.work(1)?;
                    if variant.equal_funded(member.variant(), funding)? {
                        rank = Some(
                            u32::try_from(at)
                                .expect("an admitted enum has fewer than u32::MAX variants"),
                        );
                        break;
                    }
                }
                rank == Some(member.rank())
            }
            (Self::Option(payload), Value::Option(option)) => {
                option.payload_type().equal_funded(payload, funding)?
            }
            (Self::Composite(declaration), Value::Composite(composite)) => composite
                .declaration()
                .compare_funded(declaration, funding)?
                .is_eq(),
            (Self::Composite(declaration), Value::Union(union)) => union
                .declaration()
                .compare_funded(declaration, funding)?
                .is_eq(),
            (Self::Collection(declared), Value::Collection(collection)) => {
                if !collection
                    .collection_type()
                    .equal_funded(declared, funding)?
                {
                    false
                } else if declared.kind() == crate::collection::CollectionKind::Sequence {
                    true
                } else {
                    let mut valid = true;
                    for element in collection.elements() {
                        funding.work(1)?;
                        if matches!(element, Value::UnavailableSequenceOccurrence) {
                            valid = false;
                            break;
                        }
                    }
                    valid
                }
            }
            (Self::Reference(object_type), Value::Reference(reference)) => reference
                .object_type()
                .compare_funded(object_type, funding)?
                .is_eq(),
            // `ValueType::Population` does not pair with `Value::Population`
            // here (see this module's doc comment): the
            // declared-maximum comparison is a caller-layer check, performed by
            // the caller once it resolves the binding. Kernel
            // `admits` refuses population pairs outright; this pair falls
            // through to the catch-all below and returns `false`.
            (
                Self::Boolean
                | Self::Integer
                | Self::Int(_)
                | Self::Rational(_)
                | Self::Decimal(_)
                | Self::Float(_)
                | Self::Quantity(_)
                | Self::CarriedQuantity(_)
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
                | Self::BoundedQuantity(_)
                | Self::Reference(_)
                | Self::Population(_),
                Value::Boolean(_)
                | Value::Integer(_)
                | Value::Rational(_)
                | Value::Decimal(_)
                | Value::Float(_)
                | Value::Quantity(_)
                | Value::Text(_)
                | Value::String(_)
                | Value::Bytes(_)
                | Value::JsonObject(_)
                | Value::ClockReference(_)
                | Value::Uuid(_)
                | Value::Timestamp(_)
                | Value::Enum(_)
                | Value::Population(_)
                | Value::Option(_)
                | Value::Composite(_)
                | Value::Union(_)
                | Value::Collection(_)
                | Value::Map(_)
                | Value::UnavailableSequenceOccurrence
                | Value::Reference(_),
            ) => false,
        })
    }
}

/// A completed kernel value. It deliberately has no structural `PartialEq`:
/// equality is the relation [`crate::plan_equality`]/[`crate::planned_equality`]
/// plans and evaluates.
///
/// No walk over a value uses the host stack in proportion to its nesting
/// depth, so a value of any depth can be dropped, formatted and compared on
/// a small fixed stack, such as a no_std target's, where an overflow is not
/// a clean panic:
///
/// - `Debug`, and the `Drop` of the four node structs a nested value lives
///   in, are hand-written over an explicit worklist. `Value` itself has no
///   `Drop`, so a caller can still move a payload out of it by pattern.
/// - `Clone` is shallow: a nested value is one `Arc`.
/// - Equality and the canonical key ([`crate::plan_equality`],
///   [`crate::compare_keys`]) are worklist walks.
/// - [`ValueType::admits`] follows map entries with an explicit worklist;
///   other nested values carry types checked when they were built.
///
/// filament:canonical
pub enum Value {
    /// A sequence position whose observed value is unavailable.
    ///
    /// This marker is valid only as a direct element of a `Sequence`. It is
    /// not a value of any scalar or nested type; callers must stop with their
    /// own unavailable-observation outcome when evaluation reads it.
    UnavailableSequenceOccurrence,
    /// A Boolean.
    Boolean(bool),
    /// A mathematical integer of `Integer` or `Int[..]`.
    Integer(Integer),
    /// An exact reduced rational.
    Rational(Rational),
    /// An exact decimal.
    Decimal(Decimal),
    /// An IEEE bit pattern.
    Float(IeeeValue),
    /// A quantity in its unit.
    Quantity(Quantity),
    /// A text value of its declared type.
    Text(Text),
    /// An unbounded native Unicode scalar sequence.
    String(String),
    /// A native byte sequence.
    Bytes(Vec<u8>),
    /// The canonical RFC 8785 (JCS) serialization of a JSON value.
    JsonObject(JsonObject),
    /// A clock-place reference value, compared and keyed by its place identity.
    ClockReference(ClockPlaceReference),
    /// An opaque native UUID.
    Uuid(Uuid),
    /// A signed POSIX-epoch nanosecond Timestamp.
    Timestamp(Timestamp),
    /// A bare enum member identity and its canonical rank.
    Enum(EnumMember),
    /// An opaque population admission identity: never the population binding itself, which
    /// stays a caller's model type.
    Population(PopulationId),
    /// An option value.
    Option(ValueArc<OptionValue>),
    /// A record or tuple value.
    Composite(ValueArc<CompositeValue>),
    /// One admitted union member and its payload in declared position order.
    Union(ValueArc<UnionValue>),
    /// A collection value.
    Collection(ValueArc<CollectionValue>),
    /// A map value.
    Map(ValueArc<MapValue>),
    /// A terminal object reference.
    Reference(ObjectReference),
}

impl Clone for Value {
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    fn clone(&self) -> Self {
        crate::value_funding::permitting(|funding| self.copy_funded(funding))
    }
}

impl Value {
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11", "FR-418-AC-13")]
    pub(crate) fn copy_funded<E>(
        &self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Self, crate::ValueFundingError<E>> {
        funding.work(1)?;
        Ok(match self {
            Self::UnavailableSequenceOccurrence => Self::UnavailableSequenceOccurrence,
            Self::Boolean(value) => Self::Boolean(*value),
            Self::Integer(value) => Self::Integer(funding.copy_integer(value)?),
            Self::Rational(value) => Self::Rational(funding.copy_rational(value)?),
            Self::Decimal(value) => Self::Decimal(funding.copy_decimal(value)?),
            Self::Float(value) => Self::Float(*value),
            Self::Quantity(value) => Self::Quantity(funding.copy_quantity(value)?),
            Self::Text(value) => Self::Text(value.copy_funded(funding)?),
            Self::String(value) => Self::String(crate::identity_copy::copy_text_controlled(
                value,
                funding,
                crate::ValueRetention::Kept,
            )?),
            Self::Bytes(value) => {
                let mut copied = funding.vector(crate::ValueRetention::Kept, value.len())?;
                funding.extend_bytes(&mut copied, value)?;
                Self::Bytes(copied)
            }
            Self::JsonObject(value) => Self::JsonObject(value.copy_funded(funding)?),
            Self::ClockReference(value) => Self::ClockReference(value.copy_funded(funding)?),
            Self::Uuid(value) => Self::Uuid(*value),
            Self::Timestamp(value) => Self::Timestamp(*value),
            Self::Enum(value) => Self::Enum(value.copy_funded(funding)?),
            Self::Population(value) => Self::Population(value.clone()),
            Self::Option(value) => Self::Option(value.clone()),
            Self::Composite(value) => Self::Composite(value.clone()),
            Self::Union(value) => Self::Union(value.clone()),
            Self::Collection(value) => Self::Collection(value.clone()),
            Self::Map(value) => Self::Map(value.clone()),
            Self::Reference(value) => Self::Reference(value.copy_funded(funding)?),
        })
    }

    /// Construct a marker for one observed sequence position without an
    /// available value.
    #[implements("FSpec-FR-144-AC-29")]
    pub const fn unavailable_sequence_occurrence() -> Self {
        Self::UnavailableSequenceOccurrence
    }

    /// A conservative byte estimate of the heap storage retained by this
    /// value graph. It includes inline storage for this root value, owned
    /// allocation capacities, and the control storage for Arc-backed nodes.
    /// Shared Arc nodes are counted at each occurrence, so sharing can only
    /// increase the estimate. The walk is iterative for arbitrarily deep
    /// values and saturates on arithmetic overflow.
    #[implements("FR-379-AC-8")]
    pub fn retained_bytes(&self) -> usize {
        enum Task<'a> {
            Value(&'a Value),
            Type(&'a ValueType),
        }

        fn interval_bytes(interval: &IntegerInterval) -> usize {
            interval
                .lower()
                .retained_bytes()
                .saturating_add(interval.upper().retained_bytes())
        }

        fn rational_domain_bytes(domain: &RationalDomain) -> usize {
            interval_bytes(domain.numerator()).saturating_add(interval_bytes(domain.denominator()))
        }

        fn decimal_type_bytes(decimal: &DecimalType) -> usize {
            decimal
                .lower()
                .retained_bytes()
                .saturating_add(decimal.upper().retained_bytes())
        }

        fn quantity_type_bytes(quantity: &BoundedQuantityType) -> usize {
            let mut bytes = quantity.unit().retained_bytes();
            for bound in [quantity.min(), quantity.max()].into_iter().flatten() {
                bytes = bytes.saturating_add(bound.retained_bytes());
            }
            bytes
        }

        fn carried_quantity_bytes(quantity: &CarriedQuantityType) -> usize {
            let mut bytes = quantity.unit().retained_bytes();
            match quantity.carrier() {
                QuantityCarrier::Decimal(decimal) => {
                    bytes = bytes.saturating_add(decimal_type_bytes(decimal));
                }
                QuantityCarrier::Integer { domain, .. } => {
                    bytes = bytes.saturating_add(interval_bytes(domain));
                }
                QuantityCarrier::Rational(domain) => {
                    bytes = bytes.saturating_add(rational_domain_bytes(domain));
                }
            }
            bytes
        }

        let mut bytes = core::mem::size_of::<Value>();
        let mut pending = alloc::vec![Task::Value(self)];
        while let Some(task) = pending.pop() {
            match task {
                Task::Value(value) => match value {
                    Self::Integer(integer) => {
                        bytes = bytes.saturating_add(integer.retained_bytes());
                    }
                    Self::Rational(rational) => {
                        bytes = bytes.saturating_add(rational.retained_bytes());
                    }
                    Self::Decimal(decimal) => {
                        bytes = bytes.saturating_add(decimal.retained_bytes());
                    }
                    Self::Quantity(quantity) => {
                        bytes = bytes.saturating_add(quantity.retained_bytes());
                    }
                    Self::Text(text) => {
                        bytes = bytes.saturating_add(text.retained_bytes());
                    }
                    Self::String(text) => {
                        bytes = bytes.saturating_add(text.capacity());
                    }
                    Self::Bytes(value) => {
                        bytes = bytes.saturating_add(value.capacity());
                    }
                    Self::JsonObject(value) => {
                        bytes = bytes.saturating_add(value.retained_bytes());
                    }
                    Self::ClockReference(value) => {
                        bytes = bytes.saturating_add(value.retained_bytes());
                    }
                    Self::Enum(member) => {
                        bytes = bytes.saturating_add(member.variant().retained_bytes());
                    }
                    Self::Population(population) => {
                        bytes = bytes.saturating_add(population.retained_bytes());
                    }
                    Self::Reference(reference) => {
                        bytes = bytes.saturating_add(reference.retained_bytes());
                    }
                    Self::Option(option) => {
                        bytes = bytes.saturating_add(retained_value_arc_bytes::<OptionValue>());
                        bytes = bytes.saturating_add(option.occ.retained_bytes());
                        pending.push(Task::Type(option.payload_type()));
                        if let Some(payload) = option.payload() {
                            pending.push(Task::Value(payload));
                        }
                    }
                    Self::Composite(composite) => {
                        bytes = bytes
                            .saturating_add(retained_value_arc_bytes::<CompositeValue>())
                            .saturating_add(retained_capacity_bytes::<FieldValue>(
                                composite.slots.capacity(),
                            ))
                            .saturating_add(composite.declaration().retained_bytes())
                            .saturating_add(composite.occ.retained_bytes());
                        for slot in composite.slots() {
                            if let FieldValue::Present(value) = slot {
                                pending.push(Task::Value(value));
                            }
                        }
                    }
                    Self::Union(union) => {
                        bytes = bytes
                            .saturating_add(retained_value_arc_bytes::<UnionValue>())
                            .saturating_add(retained_capacity_bytes::<Value>(
                                union.payload.capacity(),
                            ))
                            .saturating_add(union.member().declaration().retained_bytes())
                            .saturating_add(union.member().variant().retained_bytes())
                            .saturating_add(union.member().identifier.capacity())
                            .saturating_add(union.occ.retained_bytes());
                        for value in union.payload() {
                            pending.push(Task::Value(value));
                        }
                    }
                    Self::Collection(collection) => {
                        bytes = bytes
                            .saturating_add(retained_value_arc_bytes::<CollectionValue>())
                            .saturating_add(retained_capacity_bytes::<Value>(
                                collection.elements_capacity(),
                            ));
                        pending.push(Task::Type(collection.collection_type().element()));
                        for value in collection.elements() {
                            pending.push(Task::Value(value));
                        }
                        bytes = bytes.saturating_add(collection.occ().retained_bytes());
                    }
                    Self::Map(map) => {
                        bytes = bytes
                            .saturating_add(retained_value_arc_bytes::<MapValue>())
                            .saturating_add(retained_capacity_bytes::<(Value, Value)>(
                                map.entries_capacity(),
                            ));
                        pending.push(Task::Type(map.map_type().key()));
                        pending.push(Task::Type(map.map_type().values()));
                        for (key, value) in map.entries() {
                            pending.push(Task::Value(key));
                            pending.push(Task::Value(value));
                        }
                        bytes = bytes.saturating_add(map.occ().retained_bytes());
                    }
                    Self::Boolean(_)
                    | Self::Float(_)
                    | Self::Uuid(_)
                    | Self::Timestamp(_)
                    | Self::UnavailableSequenceOccurrence => {}
                },
                Task::Type(value_type) => match value_type {
                    ValueType::Int(interval) => {
                        bytes = bytes.saturating_add(interval_bytes(interval));
                    }
                    ValueType::Rational(domain) => {
                        bytes = bytes.saturating_add(rational_domain_bytes(domain));
                    }
                    ValueType::Decimal(decimal) => {
                        bytes = bytes.saturating_add(decimal_type_bytes(decimal));
                    }
                    ValueType::Quantity(unit) => {
                        bytes = bytes.saturating_add(unit.retained_bytes());
                    }
                    ValueType::CarriedQuantity(quantity) => {
                        bytes = bytes
                            .saturating_add(retained_arc_bytes::<CarriedQuantityType>())
                            .saturating_add(carried_quantity_bytes(quantity));
                    }
                    ValueType::Enum(shape) => {
                        bytes = bytes.saturating_add(retained_capacity_bytes::<VariantId>(
                            shape.variants.capacity(),
                        ));
                        for variant in shape.variants() {
                            bytes = bytes.saturating_add(variant.retained_bytes());
                        }
                    }
                    ValueType::Option(payload) => {
                        bytes = bytes.saturating_add(retained_arc_bytes::<ValueType>());
                        pending.push(Task::Type(payload));
                    }
                    ValueType::Composite(node) => {
                        bytes = bytes.saturating_add(node.retained_bytes());
                    }
                    ValueType::Collection(collection) => {
                        bytes = bytes.saturating_add(retained_arc_bytes::<CollectionType>());
                        pending.push(Task::Type(collection.element()));
                    }
                    ValueType::Map(map) => {
                        bytes = bytes.saturating_add(retained_arc_bytes::<MapType>());
                        pending.push(Task::Type(map.key()));
                        pending.push(Task::Type(map.values()));
                    }
                    ValueType::BoundedQuantity(quantity) => {
                        bytes = bytes
                            .saturating_add(retained_arc_bytes::<BoundedQuantityType>())
                            .saturating_add(quantity_type_bytes(quantity));
                    }
                    ValueType::Reference(reference) => {
                        bytes = bytes.saturating_add(reference.retained_bytes());
                    }
                    ValueType::Boolean
                    | ValueType::Integer
                    | ValueType::Float(_)
                    | ValueType::Text(_)
                    | ValueType::String
                    | ValueType::Bytes
                    | ValueType::JsonObject
                    | ValueType::ClockReference
                    | ValueType::Uuid
                    | ValueType::Timestamp
                    | ValueType::Population(_) => {}
                },
            }
        }
        bytes
    }

    /// `occ(v)` of `filament.value.accounting/v1`: one for the value itself plus
    /// every nested occurrence, with `absent` and `null` slots counting zero
    /// and a bag occurrence counted once per multiplicity. The unavailable
    /// sequence marker contributes zero because it carries no value.
    #[implements("FSpec-FR-144-AC-29")]
    pub fn occ(&self) -> Integer {
        crate::value_funding::permitting(|funding| self.occ_funded(funding))
    }

    /// `occ(v)` read from the stored node metadata, without a copy or a walk;
    /// `None` when it does not fit `u64`.
    #[implements("FR-418-AC-2")]
    pub(crate) fn stored_occurrences(&self) -> Option<u64> {
        match self {
            Self::Option(option) => option.occ.to_u64(),
            Self::Composite(composite) => composite.occ.to_u64(),
            Self::Union(union) => union.occ.to_u64(),
            Self::Collection(collection) => collection.occ().to_u64(),
            Self::Map(map) => map.occ().to_u64(),
            Self::Boolean(_)
            | Self::Integer(_)
            | Self::Rational(_)
            | Self::Decimal(_)
            | Self::Float(_)
            | Self::Quantity(_)
            | Self::Text(_)
            | Self::String(_)
            | Self::Bytes(_)
            | Self::JsonObject(_)
            | Self::ClockReference(_)
            | Self::Uuid(_)
            | Self::Timestamp(_)
            | Self::Enum(_)
            | Self::Population(_)
            | Self::Reference(_) => Some(1),
            Self::UnavailableSequenceOccurrence => Some(0),
        }
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    pub(crate) fn occ_funded<E>(
        &self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Integer, crate::ValueFundingError<E>> {
        funding.work(1)?;
        Ok(match self {
            Self::Option(option) => funding.copy_integer(&option.occ)?,
            Self::Composite(composite) => funding.copy_integer(&composite.occ)?,
            Self::Union(union) => funding.copy_integer(&union.occ)?,
            Self::Collection(collection) => funding.copy_integer(collection.occ())?,
            Self::Map(map) => funding.copy_integer(map.occ())?,
            Self::Boolean(_)
            | Self::Integer(_)
            | Self::Rational(_)
            | Self::Decimal(_)
            | Self::Float(_)
            | Self::Quantity(_)
            | Self::Text(_)
            | Self::String(_)
            | Self::Bytes(_)
            | Self::JsonObject(_)
            | Self::ClockReference(_)
            | Self::Uuid(_)
            | Self::Timestamp(_)
            | Self::Enum(_)
            | Self::Population(_)
            | Self::Reference(_) => funding.integer_units(1)?,
            Self::UnavailableSequenceOccurrence => funding.integer_units(0)?,
        })
    }
}

/// Owned nested children awaiting destruction. Direct type/identity metadata
/// remains on the dying node and is dropped synchronously by normal field drop.
#[derive(Default)]
pub(crate) enum ValueChildren {
    #[default]
    Empty,
    Single(Option<Value>),
    Values(Vec<Value>),
    Slots(Vec<FieldValue>),
    Entries(Vec<(Value, Value)>, Option<Value>),
}

impl crate::drop_queue::PendingDrop for ValueChildren {
    type Item = Value;
    #[implements("FR-418-AC-4", "FR-418-AC-5")]
    fn pop_drop(&mut self) -> Option<Value> {
        match self {
            Self::Empty => None,
            Self::Single(value) => value.take(),
            Self::Values(values) => values.pop(),
            Self::Slots(slots) => loop {
                match slots.pop()? {
                    FieldValue::Present(value) => break Some(value),
                    FieldValue::Absent | FieldValue::Null => {}
                }
            },
            Self::Entries(entries, pending) => {
                if let Some(value) = pending.take() {
                    return Some(value);
                }
                let (key, value) = entries.pop()?;
                *pending = Some(key);
                Some(value)
            }
        }
    }
}

static VALUE_DROP_QUEUE: crate::drop_queue::DropQueue<ValueChildren> =
    crate::drop_queue::DropQueue::new();

#[implements("FR-418-AC-4", "FR-418-AC-5")]
pub(crate) fn enqueue_children(
    frame: &mut Option<Box<crate::drop_queue::DropFrame<ValueChildren>>>,
    children: ValueChildren,
) {
    if let Some(mut frame) = frame.take() {
        frame.pending = children;
        VALUE_DROP_QUEUE.enqueue(frame);
    }
    // A partially formed node denied its first frame still owns only children
    // whose native owners already have frames. Their normal Drop drains them.
}

pub(crate) trait FramedValue {
    fn frame(&mut self) -> &mut Option<Box<crate::drop_queue::DropFrame<ValueChildren>>>;
}

#[implements("FR-379-AC-8", "FR-418-AC-4")]
fn value_arc_layout<T>() -> Result<Layout, core::alloc::LayoutError> {
    Layout::new::<AtomicUsize>()
        .extend(Layout::new::<T>())
        .map(|(layout, _)| layout.pad_to_align())
}
#[implements("FR-379-AC-8")]
fn retained_value_arc_bytes<T>() -> usize {
    value_arc_layout::<T>()
        .map(|layout| layout.size())
        .unwrap_or(usize::MAX)
        .saturating_add(core::mem::size_of::<
            crate::drop_queue::DropFrame<ValueChildren>,
        >())
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
pub(crate) fn value_arc_funded<T: FramedValue, E>(
    mut value: T,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<ValueArc<T>, crate::ValueFundingError<E>> {
    let layout = value_arc_layout::<T>().map_err(|_| crate::IdentityCopyError::Capacity {
        requested: usize::MAX,
    })?;
    funding.work(1)?;
    // This newly created metadata frame owns no input payload. Moving the node
    // and its existing fields into the shared block does not initialize them again.
    funding.initialize_payload(
        crate::ValueRetention::Kept,
        core::mem::size_of::<crate::drop_queue::DropFrame<ValueChildren>>(),
    )?;
    let frame = funding.boxed(crate::drop_queue::DropFrame {
        pending: ValueChildren::Empty,
        next: None,
    })?;
    *value.frame() = Some(frame);
    funding.work(1)?;
    funding.block(layout.size())?;
    ValueArc::try_new(value).map_err(|_| crate::IdentityCopyError::Allocation {
        requested: layout.size(),
    })
}

impl fmt::Debug for Value {
    /// Prints what `#[derive(Debug)]` printed, in compact and alternate
    /// mode, from a worklist instead of recursion. Leaves (scalars, types,
    /// counts) print through their own `Debug`. In alternate mode a leaf
    /// gets plain `{:#?}`, so the width, fill, precision and hex flags of
    /// the caller's format spec reach compact-mode leaves only.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        DebugWriter::new(formatter)
            .write(Step::Value(self))
            .map(|_peak| ())
    }
}

/// A bracket pair of the derived `Debug` layout: `Name(..)`, `Name { .. }`
/// or `[..]`.
#[derive(Clone, Copy)]
enum Bracket {
    Paren,
    Brace,
    Square,
}

/// The rest of a list still to print.
#[derive(Clone, Copy)]
enum Items<'a> {
    Slots(&'a [FieldValue]),
    Elements(&'a [Value]),
    Entries(&'a [(Value, Value)]),
}

impl<'a> Items<'a> {
    fn is_empty(self) -> bool {
        match self {
            Self::Slots(slots) => slots.is_empty(),
            Self::Elements(elements) => elements.is_empty(),
            Self::Entries(entries) => entries.is_empty(),
        }
    }

    /// The first item's step and the items after it.
    fn split_first(self) -> Option<(Step<'a>, Self)> {
        match self {
            Self::Slots(slots) => slots
                .split_first()
                .map(|(first, rest)| (Step::Slot(first), Self::Slots(rest))),
            Self::Elements(elements) => elements
                .split_first()
                .map(|(first, rest)| (Step::Value(first), Self::Elements(rest))),
            Self::Entries(entries) => entries
                .split_first()
                .map(|((key, value), rest)| (Step::MapEntry(key, value), Self::Entries(rest))),
        }
    }
}

/// One pending piece of `Value`'s or `ValueType`'s `Debug` output. A list
/// is expanded one item at a time, so the worklist grows with nesting depth,
/// not width.
#[derive(Clone, Copy)]
enum Step<'a> {
    Value(&'a Value),
    Union(&'a UnionValue),
    MapEntry(&'a Value, &'a Value),
    Type(&'a ValueType),
    CollectionType(&'a CollectionType),
    MapType(&'a MapType),
    Slot(&'a FieldValue),
    Payload(Option<&'a Value>),
    /// A whole list, brackets included.
    List(Items<'a>),
    /// The not-yet-printed items of an open list.
    Items(Items<'a>),
    Leaf(&'a dyn fmt::Debug),
    Text(&'static str),
    Open(Bracket),
    Next,
    Close(Bracket),
}

/// Writes `Value`'s or `ValueType`'s `Debug` output straight to the
/// formatter, tracking the open bracket depth that alternate mode indents
/// to.
struct DebugWriter<'f, 'g> {
    formatter: &'f mut fmt::Formatter<'g>,
    alternate: bool,
    depth: usize,
}

impl<'f, 'g> DebugWriter<'f, 'g> {
    fn new(formatter: &'f mut fmt::Formatter<'g>) -> Self {
        let alternate = formatter.alternate();
        Self {
            formatter,
            alternate,
            depth: 0,
        }
    }

    /// Write `root`, returning the most steps the worklist held at once.
    fn write(mut self, root: Step<'_>) -> Result<usize, fmt::Error> {
        let mut steps = vec![root];
        let mut peak = steps.len();
        while let Some(step) = steps.pop() {
            match step {
                Step::Value(value) => schedule_value(&mut steps, value),
                Step::Union(union) => schedule_union(&mut steps, union),
                Step::MapEntry(key, value) => schedule(
                    &mut steps,
                    [
                        Step::Text("MapEntry"),
                        Step::Open(Bracket::Brace),
                        Step::Text("key: "),
                        Step::Value(key),
                        Step::Next,
                        Step::Text("value: "),
                        Step::Value(value),
                        Step::Close(Bracket::Brace),
                    ],
                ),
                Step::Type(value_type) => value_type::schedule_type(&mut steps, value_type),
                Step::CollectionType(collection_type) => {
                    value_type::schedule_collection_type(&mut steps, collection_type)
                }
                Step::MapType(map_type) => value_type::schedule_map_type(&mut steps, map_type),
                Step::Slot(FieldValue::Present(value)) => {
                    schedule(&mut steps, tuple_steps("Present", Step::Value(value)))
                }
                Step::Slot(FieldValue::Absent) => self.formatter.write_str("Absent")?,
                Step::Slot(FieldValue::Null) => self.formatter.write_str("Null")?,
                Step::Payload(None) => self.formatter.write_str("None")?,
                Step::Payload(Some(value)) => {
                    schedule(&mut steps, tuple_steps("Some", Step::Value(value)))
                }
                Step::List(items) if items.is_empty() => self.formatter.write_str("[]")?,
                Step::List(items) => schedule(
                    &mut steps,
                    [
                        Step::Open(Bracket::Square),
                        Step::Items(items),
                        Step::Close(Bracket::Square),
                    ],
                ),
                Step::Items(items) => {
                    if let Some((first, rest)) = items.split_first() {
                        if rest.is_empty() {
                            steps.push(first);
                        } else {
                            schedule(&mut steps, [first, Step::Next, Step::Items(rest)]);
                        }
                    }
                }
                Step::Leaf(leaf) => self.leaf(leaf)?,
                Step::Text(text) => self.formatter.write_str(text)?,
                Step::Open(bracket) => self.open(bracket)?,
                Step::Next => self.next()?,
                Step::Close(bracket) => self.close(bracket)?,
            }
            peak = peak.max(steps.len());
        }
        Ok(peak)
    }

    fn open(&mut self, bracket: Bracket) -> fmt::Result {
        self.formatter.write_str(match bracket {
            Bracket::Paren => "(",
            Bracket::Brace => " {",
            Bracket::Square => "[",
        })?;
        self.depth += 1;
        if self.alternate {
            self.newline()
        } else if matches!(bracket, Bracket::Brace) {
            self.formatter.write_str(" ")
        } else {
            Ok(())
        }
    }

    fn next(&mut self) -> fmt::Result {
        if self.alternate {
            self.formatter.write_str(",")?;
            self.newline()
        } else {
            self.formatter.write_str(", ")
        }
    }

    fn close(&mut self, bracket: Bracket) -> fmt::Result {
        self.depth = self.depth.saturating_sub(1);
        if self.alternate {
            self.formatter.write_str(",")?;
            self.newline()?;
        } else if matches!(bracket, Bracket::Brace) {
            self.formatter.write_str(" ")?;
        }
        self.formatter.write_str(match bracket {
            Bracket::Paren => ")",
            Bracket::Brace => "}",
            Bracket::Square => "]",
        })
    }

    /// A line break and the current depth's indent.
    fn newline(&mut self) -> fmt::Result {
        self.formatter.write_str("\n")?;
        indent(self.formatter, self.depth)
    }

    /// A leaf through its own `Debug`. Compact mode hands it the caller's
    /// formatter; alternate mode indents each line of its `{:#?}` output to
    /// the current depth.
    fn leaf(&mut self, leaf: &dyn fmt::Debug) -> fmt::Result {
        if self.alternate {
            let mut indented = Indented {
                out: &mut *self.formatter,
                depth: self.depth,
            };
            fmt::write(&mut indented, format_args!("{leaf:#?}"))
        } else {
            leaf.fmt(self.formatter)
        }
    }
}

/// Push `steps` so they pop in the order given.
fn schedule<'a, const N: usize>(stack: &mut Vec<Step<'a>>, steps: [Step<'a>; N]) {
    stack.extend(steps.into_iter().rev());
}

/// Push the steps that print one value, outermost name first.
#[implements("FR-262-AC-2")]
fn schedule_value<'a>(stack: &mut Vec<Step<'a>>, value: &'a Value) {
    let (name, leaf): (&'static str, &'a dyn fmt::Debug) = match value {
        Value::Boolean(leaf) => ("Boolean", leaf),
        Value::Integer(leaf) => ("Integer", leaf),
        Value::Rational(leaf) => ("Rational", leaf),
        Value::Decimal(leaf) => ("Decimal", leaf),
        Value::Float(leaf) => ("Float", leaf),
        Value::Quantity(leaf) => ("Quantity", leaf),
        Value::Text(leaf) => ("Text", leaf),
        Value::String(leaf) => ("String", leaf),
        Value::Bytes(leaf) => ("Bytes", leaf),
        Value::JsonObject(leaf) => ("JsonObject", leaf),
        Value::ClockReference(leaf) => ("ClockReference", leaf),
        Value::Uuid(leaf) => ("Uuid", leaf),
        Value::Timestamp(leaf) => ("Timestamp", leaf),
        Value::Enum(leaf) => ("Enum", leaf),
        Value::Population(leaf) => ("Population", leaf),
        Value::Reference(leaf) => ("Reference", leaf),
        Value::UnavailableSequenceOccurrence => {
            return schedule(stack, [Step::Text("UnavailableSequenceOccurrence")]);
        }
        Value::Option(option) => {
            // Destructured whole, so a new field cannot be left out of the
            // output without a compile error, as the derive guaranteed.
            let OptionValue {
                payload_type,
                payload,
                occ,
                drop_frame: _,
            } = &**option;
            return schedule_node(
                stack,
                ["Option", "OptionValue", "payload_type: ", "payload: "],
                Step::Type(payload_type),
                Step::Payload(payload.as_ref()),
                occ,
            );
        }
        Value::Composite(composite) => {
            let CompositeValue {
                declaration,
                slots,
                occ,
                drop_frame: _,
            } = &**composite;
            return schedule_node(
                stack,
                ["Composite", "CompositeValue", "declaration: ", "slots: "],
                Step::Leaf(declaration),
                Step::List(Items::Slots(slots)),
                occ,
            );
        }
        Value::Collection(collection) => {
            let (collection_type, elements, occ) = collection.debug_fields();
            return schedule_node(
                stack,
                [
                    "Collection",
                    "CollectionValue",
                    "collection_type: ",
                    "elements: ",
                ],
                Step::CollectionType(collection_type),
                Step::List(Items::Elements(elements)),
                occ,
            );
        }
        Value::Map(map) => {
            let (map_type, entries, occ) = map.debug_fields();
            return schedule_node(
                stack,
                ["Map", "MapValue", "map_type: ", "entries: "],
                Step::MapType(map_type),
                Step::List(Items::Entries(entries)),
                occ,
            );
        }
        Value::Union(union) => {
            return schedule(stack, tuple_steps("Union", Step::Union(union)));
        }
    };
    schedule(stack, tuple_steps(name, Step::Leaf(leaf)));
}

#[implements("FR-262-AC-2")]
fn schedule_union<'a>(stack: &mut Vec<Step<'a>>, union: &'a UnionValue) {
    let UnionValue {
        member,
        payload,
        occ,
        drop_frame: _,
    } = union;
    schedule(
        stack,
        [
            Step::Text("UnionValue"),
            Step::Open(Bracket::Brace),
            Step::Text("member: "),
            Step::Leaf(member),
            Step::Next,
            Step::Text("payload: "),
            Step::List(Items::Elements(payload)),
            Step::Next,
            Step::Text("occ: "),
            Step::Leaf(occ),
            Step::Close(Bracket::Brace),
        ],
    );
}

/// The steps of a one-field tuple shape, `name(inner)`.
fn tuple_steps<'a>(name: &'static str, inner: Step<'a>) -> [Step<'a>; 4] {
    [
        Step::Text(name),
        Step::Open(Bracket::Paren),
        inner,
        Step::Close(Bracket::Paren),
    ]
}

/// Push `Variant(Node { first: .., second: .., occ: .. })`, the shape every
/// nesting variant shares. The four names are the variant, the node struct
/// and the labels of its first two fields.
fn schedule_node<'a>(
    stack: &mut Vec<Step<'a>>,
    [variant, node, first_label, second_label]: [&'static str; 4],
    first: Step<'a>,
    second: Step<'a>,
    occ: &'a Integer,
) {
    schedule(
        stack,
        [
            Step::Text(variant),
            Step::Open(Bracket::Paren),
            Step::Text(node),
            Step::Open(Bracket::Brace),
            Step::Text(first_label),
            first,
            Step::Next,
            Step::Text(second_label),
            second,
            Step::Next,
            Step::Text("occ: "),
            Step::Leaf(occ),
            Step::Close(Bracket::Brace),
            Step::Close(Bracket::Paren),
        ],
    );
}

/// Write `depth` levels of the derived `Debug` alternate-mode indent.
fn indent(out: &mut dyn fmt::Write, depth: usize) -> fmt::Result {
    (0..depth).try_for_each(|_| out.write_str("    "))
}

/// A `fmt::Write` adaptor that follows every line break written through it
/// with `depth` levels of indent, as the derive's own nested formatter
/// does, without buffering the text.
struct Indented<'w> {
    out: &'w mut dyn fmt::Write,
    depth: usize,
}

impl fmt::Write for Indented<'_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let mut lines = text.split('\n');
        if let Some(first) = lines.next() {
            self.out.write_str(first)?;
        }
        lines.try_for_each(|line| {
            self.out.write_str("\n")?;
            indent(self.out, self.depth)?;
            self.out.write_str(line)
        })
    }
}

/// `none` or a present value of one declared payload type.
#[derive(Clone)]
pub struct OptionValue {
    payload_type: ValueType,
    payload: Option<Value>,
    occ: Integer,
    drop_frame: Option<Box<crate::drop_queue::DropFrame<ValueChildren>>>,
}

impl OptionValue {
    /// `none` of `Option<payload_type>`.
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    pub fn none(payload_type: ValueType) -> Value {
        crate::value_funding::permitting(|funding| {
            Self::from_admitted_funded(payload_type, None, funding)
        })
    }

    /// Create an empty option through the original caller capability.
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    pub fn none_with_funding<E>(
        payload_type: ValueType,
        before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<Value, crate::ValueFundingError<E>> {
        Self::from_admitted_funded(
            payload_type,
            None,
            &mut crate::value_funding::Funding::new(before),
        )
    }

    /// A present payload, preserving the existing strict admission rule.
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    pub fn present(payload_type: ValueType, payload: Value) -> Result<Value, ConstructionRefusal> {
        crate::value_funding::permitting(|funding| {
            Self::present_funded(payload_type, payload, funding)
        })
    }

    /// Check and create a present option, separating the original construction
    /// refusal from callback/capacity/native allocation failure.
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    pub fn present_with_funding<E>(
        payload_type: ValueType,
        payload: Value,
        before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<Result<Value, ConstructionRefusal>, crate::ValueFundingError<E>> {
        Self::present_funded(
            payload_type,
            payload,
            &mut crate::value_funding::Funding::new(before),
        )
    }
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    fn present_funded<E>(
        payload_type: ValueType,
        payload: Value,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Result<Value, ConstructionRefusal>, crate::ValueFundingError<E>> {
        if !payload_type.admits_funded(&payload, funding)? {
            return Ok(Err(ConstructionRefusal {
                component: Component::Payload,
                cause: ConstructionCause::TypeMismatch,
            }));
        }
        Self::from_admitted_funded(payload_type, Some(payload), funding).map(Ok)
    }

    /// Move already-admitted option inputs without another admission check.
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    pub fn from_admitted(payload_type: ValueType, payload: Option<Value>) -> Value {
        crate::value_funding::permitting(|funding| {
            Self::from_admitted_funded(payload_type, payload, funding)
        })
    }

    /// Move already-admitted option inputs using the original capability.
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    pub fn from_admitted_with_funding<E>(
        payload_type: ValueType,
        payload: Option<Value>,
        before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<Value, crate::ValueFundingError<E>> {
        Self::from_admitted_funded(
            payload_type,
            payload,
            &mut crate::value_funding::Funding::new(before),
        )
    }
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    fn from_admitted_funded<E>(
        payload_type: ValueType,
        payload: Option<Value>,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Value, crate::ValueFundingError<E>> {
        let mut occ = funding.integer_units(1)?;
        if let Some(value) = &payload {
            let child = value.occ_funded(funding)?;
            occ = funding.add(&occ, &child)?;
        }
        value_arc_funded(
            Self {
                payload_type,
                payload,
                occ,
                drop_frame: None,
            },
            funding,
        )
        .map(Value::Option)
    }

    /// The declared payload type.
    pub fn payload_type(&self) -> &ValueType {
        &self.payload_type
    }

    /// The present payload, or `None` for `none`.
    pub fn payload(&self) -> Option<&Value> {
        self.payload.as_ref()
    }
}

impl FramedValue for OptionValue {
    #[implements("FR-418-AC-4", "FR-418-AC-5")]
    fn frame(&mut self) -> &mut Option<Box<crate::drop_queue::DropFrame<ValueChildren>>> {
        &mut self.drop_frame
    }
}
impl Drop for OptionValue {
    #[implements("FR-418-AC-4", "FR-418-AC-5")]
    fn drop(&mut self) {
        enqueue_children(
            &mut self.drop_frame,
            ValueChildren::Single(self.payload.take()),
        );
    }
}

/// Whether a declared field admits only a present value (`f: T`) or also
/// `absent` and explicit `null` (`f: T?`).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Presence {
    /// A field declared without `?`.
    Required,
    /// A field declared with `?`.
    Optional,
}

/// The state of one field slot.
#[derive(Clone, Debug)]
pub enum FieldValue {
    /// A present value.
    Present(Value),
    /// `absent`: the `?` field was omitted.
    Absent,
    /// Explicit `null`, distinct from `absent`.
    Null,
}

/// A declaration-owned named field. The kernel carries a member only as an
/// structural [`MemberId`]: `name` is retained solely as a
/// human-readable label for `Debug`/diagnostics, and no public semantic
/// dispatch here keys on it -- every
/// lookup, refusal component and slot match below keys on `member`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FieldDeclaration {
    member: MemberId,
    name: String,
    value_type: ValueType,
    presence: Presence,
}

impl FieldDeclaration {
    /// The field `member` (`name: value_type` or `name: value_type?`, where
    /// `name` is a display label only -- see the struct doc comment).
    pub fn new(
        member: MemberId,
        name: impl Into<String>,
        value_type: ValueType,
        presence: Presence,
    ) -> Self {
        Self {
            member,
            name: name.into(),
            value_type,
            presence,
        }
    }

    /// The structural member identity dispatch keys on.
    pub fn member(&self) -> &MemberId {
        &self.member
    }

    /// The field's human-readable label. Not used for dispatch.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The declared value type.
    pub fn value_type(&self) -> &ValueType {
        &self.value_type
    }

    /// Whether the field was declared with `?`.
    pub fn presence(&self) -> Presence {
        self.presence
    }
}

/// Construct a record from its declared `shape` (looked up by the caller's
/// own declaration registry -- not the kernel).
/// An omitted `?` field is `absent`.
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
pub fn record(
    shape: &[FieldDeclaration],
    declaration: NodeKey,
    fields: Vec<(MemberId, FieldValue)>,
) -> Result<Value, ConstructionRefusal> {
    crate::value_funding::permitting(|funding| record_funded(shape, declaration, fields, funding))
}

/// Construct declaration-ordered record slots with native caller admission.
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
pub fn record_with_funding<E>(
    shape: &[FieldDeclaration],
    declaration: NodeKey,
    fields: Vec<(MemberId, FieldValue)>,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Result<Value, ConstructionRefusal>, crate::ValueFundingError<E>> {
    record_funded(
        shape,
        declaration,
        fields,
        &mut crate::value_funding::Funding::new(before),
    )
}
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
fn record_funded<E>(
    shape: &[FieldDeclaration],
    declaration: NodeKey,
    fields: Vec<(MemberId, FieldValue)>,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<Result<Value, ConstructionRefusal>, crate::ValueFundingError<E>> {
    match fill_slots_funded(shape, fields, funding)? {
        Ok(slots) => composite_funded(declaration, slots, funding).map(Ok),
        Err(error) => Ok(Err(error)),
    }
}

/// Construct a tuple of exactly the declared arity.
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
pub fn tuple(
    shape: &[ValueType],
    declaration: NodeKey,
    positions: Vec<Value>,
) -> Result<Value, ConstructionRefusal> {
    crate::value_funding::permitting(|funding| tuple_funded(shape, declaration, positions, funding))
}

/// Construct a tuple through native admission, retaining arity/type refusal.
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
pub fn tuple_with_funding<E>(
    shape: &[ValueType],
    declaration: NodeKey,
    positions: Vec<Value>,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Result<Value, ConstructionRefusal>, crate::ValueFundingError<E>> {
    tuple_funded(
        shape,
        declaration,
        positions,
        &mut crate::value_funding::Funding::new(before),
    )
}
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11", "FR-418-AC-13")]
fn tuple_funded<E>(
    shape: &[ValueType],
    declaration: NodeKey,
    positions: Vec<Value>,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<Result<Value, ConstructionRefusal>, crate::ValueFundingError<E>> {
    funding.work(1)?;
    if shape.len() != positions.len() {
        return Ok(refuse(
            Component::Value,
            ConstructionCause::WrongArity {
                declared: shape.len(),
                supplied: positions.len(),
            },
        ));
    }
    for (position, (value_type, value)) in shape.iter().zip(&positions).enumerate() {
        funding.work(1)?;
        if !value_type.admits_funded(value, funding)? {
            return Ok(refuse(
                Component::Position(position),
                ConstructionCause::TypeMismatch,
            ));
        }
    }
    let mut slots = funding.vector::<FieldValue>(crate::ValueRetention::Kept, positions.len())?;
    for value in positions {
        funding.work(1)?;
        slots.push(FieldValue::Present(value));
    }
    composite_funded(declaration, slots, funding).map(Ok)
}

/// Evaluate a record value expression against its declared `shape`. Every
/// construction refusal is decided before any field expression runs. Field
/// expressions then run in declaration order, whatever the source order; the
/// first one that does not complete becomes the outcome and no later one
/// runs. A completed record charges `composite.result-retain`.
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
pub fn evaluate_record(
    shape: &[FieldDeclaration],
    declaration: NodeKey,
    fields: Vec<(MemberId, FieldExpression<'_>)>,
    meter: &mut Meter,
) -> Result<Outcome<Value>, ConstructionRefusal> {
    let mut supplied = match_members(shape, fields)?;
    let mut plan = Vec::with_capacity(shape.len());
    for (index, field) in shape.iter().enumerate() {
        let expression = supplied.get_mut(index).and_then(Option::take);
        let component = || Component::Field(field.member.clone());
        match (&expression, field.presence) {
            (None, Presence::Required) => {
                return refuse(component(), ConstructionCause::MissingField);
            }
            (Some(FieldExpression::Null), Presence::Required) => {
                return refuse(component(), ConstructionCause::NullForRequiredField);
            }
            (None | Some(FieldExpression::Null | FieldExpression::Evaluate(_)), _) => {}
        }
        plan.push((field, expression));
    }
    let mut slots = Vec::with_capacity(plan.len());
    for (field, expression) in plan {
        let slot = match expression {
            None => FieldValue::Absent,
            Some(FieldExpression::Null) => FieldValue::Null,
            Some(FieldExpression::Evaluate(expression)) => {
                match admitted(&field.value_type, expression(meter)) {
                    Ok(value) => FieldValue::Present(value),
                    Err(stop) => return Ok(Outcome::from_stop(Err(stop))),
                }
            }
        };
        slots.push(slot);
    }
    Ok(retain_composite(
        composite(declaration, slots.into_boxed_slice()),
        meter,
    ))
}

/// Evaluate a tuple call `T(e, ...)` against its declared `shape`: the arity
/// is checked first, then the arguments run in position order under the
/// first-stopped rule, then a completed tuple charges
/// `composite.result-retain`.
pub fn evaluate_tuple(
    shape: &[ValueType],
    declaration: NodeKey,
    positions: Vec<Deferred<'_>>,
    meter: &mut Meter,
) -> Result<Outcome<Value>, ConstructionRefusal> {
    if shape.len() != positions.len() {
        return refuse(
            Component::Value,
            ConstructionCause::WrongArity {
                declared: shape.len(),
                supplied: positions.len(),
            },
        );
    }
    let mut slots = Vec::with_capacity(shape.len());
    for (value_type, expression) in shape.iter().zip(positions) {
        match admitted(value_type, expression(meter)) {
            Ok(value) => slots.push(FieldValue::Present(value)),
            Err(stop) => return Ok(Outcome::from_stop(Err(stop))),
        }
    }
    Ok(retain_composite(
        composite(declaration, slots.into_boxed_slice()),
        meter,
    ))
}

/// A deferred expression: it runs only when construction reaches it.
pub type Deferred<'a> = Box<dyn FnOnce(&mut Meter) -> Outcome<Value> + 'a>;

/// A completed, undefined or refused result from one Cursor-routed callback.
/// Admission failures are errors and never use Meter's `Incomplete` variant.
#[doc(hidden)]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CursorValueOutcome<T> {
    /// The callback produced a value.
    Completed(T),
    /// The callback's expression has no mathematical value.
    Undefined(Undefined),
    /// The callback's value is defined but refused by its checked operation.
    Refused(Refusal),
}

/// A typed stop from Cursor-routed composite evaluation.
#[doc(hidden)]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CursorEvaluationError<E> {
    /// A preflight denial or cancellation before a grant committed.
    Preflight(PreflightStop),
    /// A denial or cancellation while committing a grant.
    Admission(AdmissionResult),
    /// Caller-owned allocation or capacity policy refused a native request.
    Funding(E),
    /// A native allocation or representable-capacity request failed.
    Physical(crate::ValueFundingError<Infallible>),
    /// Construction data was inconsistent with the declared shape.
    Construction(ConstructionRefusal),
    /// A size, capacity or stream ordinal did not fit its counter type.
    SizeOverflow,
}

/// A deferred expression that shares the caller's one Cursor and native
/// funding callback. The callback reports Completed/Undefined/Refused without
/// carrying Meter-era `Incomplete` evidence.
#[doc(hidden)]
pub type CursorDeferred<'a, E> = Box<
    dyn FnOnce(
            &mut Cursor<'_>,
            &mut dyn FnMut(crate::ValueFundingRequest) -> Result<(), E>,
        ) -> Result<CursorValueOutcome<Value>, CursorEvaluationError<E>>
        + 'a,
>;

/// A deferred record field in the Cursor accounting schedule.
#[doc(hidden)]
pub enum CursorFieldExpression<'a, E> {
    /// Evaluate this field only when declaration-order construction reaches it.
    Evaluate(CursorDeferred<'a, E>),
    /// Construct explicit `null`.
    Null,
}

/// A record field in a record value expression. Omitting a `?` field
/// constructs `absent`.
pub enum FieldExpression<'a> {
    /// `f: e`.
    Evaluate(Deferred<'a>),
    /// `f: null`.
    Null,
}

impl core::fmt::Debug for FieldExpression<'_> {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Evaluate(_) => formatter.write_str("Evaluate(..)"),
            Self::Null => formatter.write_str("Null"),
        }
    }
}

/// The completed value of a deferred expression, which a checked program
/// guarantees is a member of `value_type`.
fn admitted(value_type: &ValueType, outcome: Outcome<Value>) -> Result<Value, Stop> {
    let value = outcome.into_stop()?;
    if value_type.admits(&value) {
        Ok(value)
    } else {
        Err(Stop::Refused(Refusal::CheckedInvariant {
            cause: CheckedInvariantCause::DeferredResultNotAdmitted,
        }))
    }
}

enum CursorFundingPolicy<E> {
    Caller(E),
    Cancelled(CancellationStatus),
    Cursor(CursorEvaluationError<E>),
}

fn cursor_cancellation(cursor: &mut Cursor<'_>) -> Option<CancellationStatus> {
    cursor
        .observe_cancellation()
        .map(|record| CancellationStatus {
            policy: record.policy,
            cause: record.cause,
            paid: record.paid,
        })
}

fn order_rational_pairs_on_cursor<E>(
    pairs: &[(&Rational, &Rational)],
    shared: &RefCell<&mut Cursor<'_>>,
    provider_owns_cursor: &Cell<bool>,
    next_pending: &mut impl FnMut(u64) -> EventDescriptor,
    funding: &mut crate::value_funding::Funding<'_, CursorFundingPolicy<E>>,
) -> Result<alloc::vec::Vec<core::cmp::Ordering>, CursorEvaluationError<E>> {
    let grants = crate::rational::RationalOrderV2Schedule::for_pairs(pairs)
        .ok()
        .and_then(|schedule| schedule.grants_unretained())
        .ok_or(CursorEvaluationError::SizeOverflow)?;
    let next_ordinal = shared
        .borrow()
        .pending()
        .stream_ordinal
        .checked_add(grants)
        .ok_or(CursorEvaluationError::SizeOverflow)?;
    let terminal_pending = next_pending(next_ordinal);
    let mut reservation = crate::value_funding::NumericReservation {
        funding,
        failure: None,
    };
    let previous = provider_owns_cursor.replace(true);
    let result = crate::rational::order_pairs_unretained_v2(
        pairs,
        &mut shared.borrow_mut(),
        terminal_pending,
        &mut reservation,
    );
    provider_owns_cursor.set(previous);
    match result {
        Ok(orderings) => Ok(orderings),
        Err(crate::RationalV2Error::Kernel(crate::RationalReserveError::Reserve(error))) => {
            let funding_error = reservation
                .finish::<()>(Err(error))
                .expect_err("the rational reservation error is retained");
            Err(map_cursor_funding_error(funding_error))
        }
        Err(crate::RationalV2Error::Admission(stopped)) => {
            Err(CursorEvaluationError::Admission(stopped))
        }
        Err(crate::RationalV2Error::Preflight(stopped)) => {
            Err(CursorEvaluationError::Preflight(stopped))
        }
        Err(crate::RationalV2Error::CancellationObserved) => {
            if let Some(status) = cursor_cancellation(&mut shared.borrow_mut()) {
                Err(CursorEvaluationError::Preflight(PreflightStop::Cancelled(
                    status,
                )))
            } else {
                Err(CursorEvaluationError::SizeOverflow)
            }
        }
        Err(
            crate::RationalV2Error::ZeroDenominator(_)
            | crate::RationalV2Error::SizeOverflow
            | crate::RationalV2Error::Kernel(crate::RationalReserveError::ZeroDenominator(_))
            | crate::RationalV2Error::CapacityBoundExceeded,
        ) => Err(CursorEvaluationError::SizeOverflow),
    }
}

fn map_cursor_funding_error<E>(
    error: crate::ValueFundingError<CursorFundingPolicy<E>>,
) -> CursorEvaluationError<E> {
    match error {
        crate::ValueFundingError::Policy(CursorFundingPolicy::Caller(error)) => {
            CursorEvaluationError::Funding(error)
        }
        crate::ValueFundingError::Policy(CursorFundingPolicy::Cancelled(status)) => {
            CursorEvaluationError::Preflight(PreflightStop::Cancelled(status))
        }
        crate::ValueFundingError::Policy(CursorFundingPolicy::Cursor(error)) => error,
        crate::ValueFundingError::Allocation { requested } => {
            CursorEvaluationError::Physical(crate::ValueFundingError::Allocation { requested })
        }
        crate::ValueFundingError::Capacity { requested } => {
            CursorEvaluationError::Physical(crate::ValueFundingError::Capacity { requested })
        }
    }
}

fn map_decimal_cancelled<E>(shared: &RefCell<&mut Cursor<'_>>) -> CursorEvaluationError<E> {
    match cursor_cancellation(&mut shared.borrow_mut()) {
        Some(status) => CursorEvaluationError::Preflight(PreflightStop::Cancelled(status)),
        None => CursorEvaluationError::SizeOverflow,
    }
}

fn map_physical_funding_error<E>(
    error: crate::ValueFundingError<Infallible>,
) -> CursorEvaluationError<E> {
    match error {
        crate::ValueFundingError::Allocation { requested } => {
            CursorEvaluationError::Physical(crate::ValueFundingError::Allocation { requested })
        }
        crate::ValueFundingError::Capacity { requested } => {
            CursorEvaluationError::Physical(crate::ValueFundingError::Capacity { requested })
        }
        crate::ValueFundingError::Policy(never) => match never {},
    }
}

fn map_integer_reserve_error<E>(
    error: crate::integer::IntegerReserveError,
) -> CursorEvaluationError<E> {
    match error {
        crate::integer::IntegerReserveError::Allocation { requested } => {
            CursorEvaluationError::Physical(crate::ValueFundingError::Allocation { requested })
        }
        crate::integer::IntegerReserveError::Denied => CursorEvaluationError::SizeOverflow,
    }
}

fn map_integer_stop<E>(
    error: crate::IntegerV2Error,
    shared: &RefCell<&mut Cursor<'_>>,
) -> CursorEvaluationError<E> {
    match error {
        crate::IntegerV2Error::Preflight(stopped) => CursorEvaluationError::Preflight(stopped),
        crate::IntegerV2Error::Admission(stopped) => CursorEvaluationError::Admission(stopped),
        crate::IntegerV2Error::CancellationObserved => map_decimal_cancelled(shared),
        crate::IntegerV2Error::Kernel(error) => map_integer_reserve_error(error),
        _ => CursorEvaluationError::SizeOverflow,
    }
}

fn map_rational_stop<E>(
    error: crate::RationalV2Error,
    shared: &RefCell<&mut Cursor<'_>>,
) -> CursorEvaluationError<E> {
    match error {
        crate::RationalV2Error::Preflight(stopped) => CursorEvaluationError::Preflight(stopped),
        crate::RationalV2Error::Admission(stopped) => CursorEvaluationError::Admission(stopped),
        crate::RationalV2Error::CancellationObserved => map_decimal_cancelled(shared),
        crate::RationalV2Error::Kernel(crate::RationalReserveError::Reserve(error)) => {
            map_integer_reserve_error(error)
        }
        _ => CursorEvaluationError::SizeOverflow,
    }
}

fn map_decimal_order_stop<E>(
    error: crate::decimal_order::DecimalOrderV2Error,
    shared: &RefCell<&mut Cursor<'_>>,
) -> CursorEvaluationError<E> {
    match error {
        crate::decimal_order::DecimalOrderV2Error::Preflight(stopped) => {
            CursorEvaluationError::Preflight(stopped)
        }
        crate::decimal_order::DecimalOrderV2Error::Admission(stopped) => {
            CursorEvaluationError::Admission(stopped)
        }
        crate::decimal_order::DecimalOrderV2Error::CancellationObserved => {
            map_decimal_cancelled(shared)
        }
        crate::decimal_order::DecimalOrderV2Error::Kernel(error) => {
            map_integer_reserve_error(error)
        }
        crate::decimal_order::DecimalOrderV2Error::Physical(error) => {
            map_physical_funding_error(error)
        }
        _ => CursorEvaluationError::SizeOverflow,
    }
}

fn map_decimal_membership_error<E>(
    error: crate::decimal::DecimalV2Error,
    shared: &RefCell<&mut Cursor<'_>>,
) -> CursorEvaluationError<E> {
    match error {
        crate::decimal::DecimalV2Error::Preflight(stopped) => {
            CursorEvaluationError::Preflight(stopped)
        }
        crate::decimal::DecimalV2Error::Admission(stopped) => {
            CursorEvaluationError::Admission(stopped)
        }
        crate::decimal::DecimalV2Error::IntegerSeam(
            crate::IntegerSeamV2Error::Preflight(stopped),
        ) => CursorEvaluationError::Preflight(stopped),
        crate::decimal::DecimalV2Error::IntegerSeam(
            crate::IntegerSeamV2Error::Admission(stopped),
        ) => CursorEvaluationError::Admission(stopped),
        crate::decimal::DecimalV2Error::IntegerSeam(
            crate::IntegerSeamV2Error::CancellationObserved,
        )
        | crate::decimal::DecimalV2Error::IntegerPower(
            crate::IntegerPowV2Error::CancellationObserved,
        )
        | crate::decimal::DecimalV2Error::RationalNormalization(
            crate::RationalV2Error::CancellationObserved,
        ) => map_decimal_cancelled(shared),
        crate::decimal::DecimalV2Error::IntegerPower(
            crate::IntegerPowV2Error::Preflight(stopped),
        )
        | crate::decimal::DecimalV2Error::RationalNormalization(
            crate::RationalV2Error::Preflight(stopped),
        ) => CursorEvaluationError::Preflight(stopped),
        crate::decimal::DecimalV2Error::IntegerPower(
            crate::IntegerPowV2Error::Admission(stopped),
        )
        | crate::decimal::DecimalV2Error::RationalNormalization(
            crate::RationalV2Error::Admission(stopped),
        ) => CursorEvaluationError::Admission(stopped),
        crate::decimal::DecimalV2Error::IntegerArithmetic(error) => {
            map_integer_stop(error, shared)
        }
        crate::decimal::DecimalV2Error::IntegerDivision(error) => match error {
            crate::DivisionV2Error::Preflight(stopped) => {
                CursorEvaluationError::Preflight(stopped)
            }
            crate::DivisionV2Error::Admission(stopped) => {
                CursorEvaluationError::Admission(stopped)
            }
            crate::DivisionV2Error::PhysicalInteger(error) => {
                map_integer_reserve_error(error)
            }
            crate::DivisionV2Error::PhysicalValue(error) => {
                map_physical_funding_error(error)
            }
            _ => CursorEvaluationError::SizeOverflow,
        },
        crate::decimal::DecimalV2Error::NumericOrdering(error) => match error {
            crate::OrderNumbersV2Error::Integer(error) => map_integer_stop(error, shared),
            crate::OrderNumbersV2Error::Rational(error) => map_rational_stop(error, shared),
            crate::OrderNumbersV2Error::Decimal(error) => map_decimal_order_stop(error, shared),
            crate::OrderNumbersV2Error::Physical(error) => map_physical_funding_error(error),
        },
        crate::decimal::DecimalV2Error::Physical(crate::ValueFundingError::Allocation {
            requested,
        }) => CursorEvaluationError::Physical(crate::ValueFundingError::Allocation { requested }),
        crate::decimal::DecimalV2Error::Physical(crate::ValueFundingError::Capacity {
            requested,
        }) => CursorEvaluationError::Physical(crate::ValueFundingError::Capacity { requested }),
        crate::decimal::DecimalV2Error::Physical(crate::ValueFundingError::Policy(never)) => {
            match never {}
        }
        crate::decimal::DecimalV2Error::IntegerPower(crate::IntegerPowV2Error::Kernel(error)) => {
            map_integer_reserve_error(error)
        }
        crate::decimal::DecimalV2Error::RationalNormalization(
            crate::RationalV2Error::Kernel(crate::RationalReserveError::Reserve(error)),
        )
        | crate::decimal::DecimalV2Error::IntegerSeam(
            crate::IntegerSeamV2Error::Kernel(error),
        ) => map_integer_reserve_error(error),
        _ => CursorEvaluationError::SizeOverflow,
    }
}

fn cursor_grant<E>(
    cursor: &mut Cursor<'_>,
    next_pending: &mut impl FnMut(u64) -> EventDescriptor,
    kind: EventKind,
    phase_block: Option<u64>,
    work: u64,
    results: u64,
    sizes: Vec<SizeIncrement>,
) -> Result<(), CursorEvaluationError<E>> {
    let pending = cursor.pending().clone();
    let next_ordinal = pending
        .stream_ordinal
        .checked_add(1)
        .ok_or(CursorEvaluationError::SizeOverflow)?;
    let event = EventDescriptor {
        kind,
        stream_ordinal: pending.stream_ordinal,
        phase_block,
        locus: pending.locus,
    };
    let next = next_pending(next_ordinal);
    let token = match cursor.preflight(GrantRequest {
        event,
        next_pending: next,
        work,
        results,
        projection: 0,
        sizes,
    }) {
        PreflightOutcome::Ready(token) => token,
        PreflightOutcome::Stopped(stop) => return Err(CursorEvaluationError::Preflight(stop)),
    };
    match cursor.commit(token) {
        AdmissionResult::Granted(_) => Ok(()),
        stopped => Err(CursorEvaluationError::Admission(stopped)),
    }
}

fn pregrant_composite_capacity<E>(
    cursor: &mut Cursor<'_>,
    next_pending: &mut impl FnMut(u64) -> EventDescriptor,
    next_block: &mut u64,
    bytes: usize,
    force_bulk: bool,
) -> Result<(), CursorEvaluationError<E>> {
    const CAPACITY_BLOCK_BYTES: usize = 512;
    if !force_bulk && bytes <= CAPACITY_BLOCK_BYTES {
        return Ok(());
    }
    let blocks = bytes.div_ceil(CAPACITY_BLOCK_BYTES);
    for _ in 0..blocks {
        let block = *next_block;
        *next_block = next_block
            .checked_add(1)
            .ok_or(CursorEvaluationError::SizeOverflow)?;
        cursor_grant(
            cursor,
            next_pending,
            EventKind::BulkCapacity(BulkPhase::CompositeCapacity),
            Some(block),
            1,
            0,
            Vec::new(),
        )?;
    }
    Ok(())
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn pregrant_composite_compute<E>(
    cursor: &mut Cursor<'_>,
    next_pending: &mut impl FnMut(u64) -> EventDescriptor,
    next_block: &mut u64,
    updates: usize,
) -> Result<(), CursorEvaluationError<E>> {
    const UPDATES_PER_BLOCK: usize = 256;
    for _ in 0..updates.div_ceil(UPDATES_PER_BLOCK) {
        let block = *next_block;
        *next_block = next_block
            .checked_add(1)
            .ok_or(CursorEvaluationError::SizeOverflow)?;
        cursor_grant(
            cursor,
            next_pending,
            EventKind::BulkCompute(BulkPhase::CompositePrepare),
            Some(block),
            1,
            0,
            Vec::new(),
        )?;
    }
    Ok(())
}

enum ValueAdmissionTask<'a> {
    Value(&'a ValueType, &'a Value),
    Entries(&'a MapType, &'a [(Value, Value)], usize, bool),
}

// Canonical units describe fixed logical bounds, not host layouts. The slot
// bound covers two independent slot vectors, at 128 canonical bytes
// per slot in each vector. The task bound covers two handles, index, tag and
// flags with room for target alignment. The header bound covers the
// CompositeValue Arc block and its drop frame. Native layouts are checked
// against these fixed limits before their corresponding reserve can happen.
const COMPOSITE_SLOT_CAPACITY_BYTES: usize = 256;
const COMPOSITE_HEADER_CAPACITY_BYTES: usize = 320;
const VALUE_ADMISSION_TASK_CAPACITY_BYTES: usize = 64;

fn canonical_composite_layout_fits(
    field_value_bytes: usize,
    task_bytes: usize,
    header_bytes: usize,
    declaration_key_bytes: usize,
) -> bool {
    field_value_bytes <= COMPOSITE_SLOT_CAPACITY_BYTES / 2
        && task_bytes <= VALUE_ADMISSION_TASK_CAPACITY_BYTES
        && header_bytes <= COMPOSITE_HEADER_CAPACITY_BYTES
        && declaration_key_bytes <= 64
}

fn integer_compare_updates(bits: u64, comparisons: usize) -> Option<usize> {
    let limbs = usize::try_from(bits.div_ceil(32)).ok()?;
    comparisons.checked_mul(1_usize.checked_add(limbs)?)
}

fn poll_bound_census<E>(
    shared: &RefCell<&mut Cursor<'_>>,
    index: usize,
) -> Result<(), CursorEvaluationError<E>> {
    if index % 256 == 0 {
        if let Some(status) = cursor_cancellation(&mut shared.borrow_mut()) {
            return Err(CursorEvaluationError::Preflight(PreflightStop::Cancelled(
                status,
            )));
        }
    }
    Ok(())
}

fn unit_comparison_work_bound_on_cursor<E>(
    unit: &UnitId,
    shared: &RefCell<&mut Cursor<'_>>,
) -> Result<Option<(usize, u64)>, CursorEvaluationError<E>> {
    let Some(terms) = unit.compound_terms() else {
        return Ok(unit.comparison_work_bound());
    };
    let mut work = 1_usize;
    let mut bits = 0_u64;
    for (index, (node, exponent)) in terms.iter().enumerate() {
        poll_bound_census(shared, index)?;
        let exponent_bits = exponent.magnitude_bits();
        let exponent_work = match usize::try_from(exponent_bits.div_ceil(32))
            .ok()
            .and_then(|limbs| 1_usize.checked_add(limbs))
        {
            Some(work) => work,
            None => return Ok(None),
        };
        let Some(next) = work
            .checked_add(2)
            .and_then(|work| work.checked_add(node.comparison_work_bound()?))
            .and_then(|work| work.checked_add(exponent_work))
        else {
            return Ok(None);
        };
        work = next;
        bits = bits.max(exponent_bits);
    }
    Ok(Some((work, bits)))
}

fn bounded_quantity_work_bound_on_cursor<E>(
    bounded: &BoundedQuantityType,
    shared: &RefCell<&mut Cursor<'_>>,
) -> Result<Option<(usize, u64)>, CursorEvaluationError<E>> {
    let Some((mut work, mut bits)) = unit_comparison_work_bound_on_cursor(bounded.unit(), shared)?
    else {
        return Ok(None);
    };
    for (index, bound) in [bounded.min(), bounded.max()].into_iter().enumerate() {
        poll_bound_census(shared, index)?;
        if let Some(bound) = bound {
            let magnitude_bits = bound.magnitude().max_part_bits();
            let magnitude_work = integer_compare_updates(magnitude_bits, 2)
                .ok_or(CursorEvaluationError::SizeOverflow)?;
            let Some((unit_work, unit_bits)) =
                unit_comparison_work_bound_on_cursor(bound.unit(), shared)?
            else {
                return Ok(None);
            };
            let Some(next) = work
                .checked_add(1)
                .and_then(|work| work.checked_add(magnitude_work))
                .and_then(|work| work.checked_add(unit_work))
            else {
                return Ok(None);
            };
            work = next;
            bits = bits.max(magnitude_bits).max(unit_bits);
        }
    }
    Ok(Some((work, bits)))
}

fn shallow_comparison_work_bound_on_cursor<E>(
    value_type: &ValueType,
    shared: &RefCell<&mut Cursor<'_>>,
) -> Result<Option<(usize, u64)>, CursorEvaluationError<E>> {
    match value_type {
        ValueType::Quantity(unit) => {
            Ok(unit_comparison_work_bound_on_cursor(unit, shared)?.and_then(|(work, bits)| {
                Some((work.checked_add(1)?, bits))
            }))
        }
        ValueType::BoundedQuantity(bounded) => {
            Ok(bounded_quantity_work_bound_on_cursor(bounded, shared)?.and_then(
                |(work, bits)| Some((work.checked_add(1)?, bits)),
            ))
        }
        ValueType::CarriedQuantity(carried) => {
            let Some((unit_work, unit_bits)) =
                unit_comparison_work_bound_on_cursor(carried.unit(), shared)?
            else {
                return Ok(None);
            };
            let (carrier_comparisons, carrier_bits) = match carried.carrier() {
                crate::QuantityCarrier::Decimal(domain) => (
                    2,
                    domain.lower().magnitude_bits().max(domain.upper().magnitude_bits()),
                ),
                crate::QuantityCarrier::Integer { domain, .. } => (
                    2,
                    domain.lower().magnitude_bits().max(domain.upper().magnitude_bits()),
                ),
                crate::QuantityCarrier::Rational(domain) => {
                    let bits = domain
                        .numerator()
                        .lower()
                        .magnitude_bits()
                        .max(domain.numerator().upper().magnitude_bits())
                        .max(domain.denominator().lower().magnitude_bits())
                        .max(domain.denominator().upper().magnitude_bits());
                    (4, bits)
                }
            };
            let Some(carrier_work) = integer_compare_updates(carrier_bits, carrier_comparisons)
                .and_then(|work| work.checked_add(1))
            else {
                return Ok(None);
            };
            Ok(Some((
                unit_work
                    .checked_add(carrier_work)
                    .and_then(|work| work.checked_add(1))
                    .ok_or(CursorEvaluationError::SizeOverflow)?,
                unit_bits.max(carrier_bits),
            )))
        }
        ValueType::Enum(shape) => {
            let Some(mut work) = shape.comparison_census_count().checked_add(2) else {
                return Ok(None);
            };
            for (index, variant) in shape.variants().enumerate() {
                poll_bound_census(shared, index)?;
                let Some(variant_work) = variant.comparison_work_bound() else {
                    return Ok(None);
                };
                let Some(next) = work.checked_add(variant_work) else {
                    return Ok(None);
                };
                work = next;
            }
            Ok(Some((work, 0)))
        }
        _ => Ok(value_type.shallow_comparison_work_bound()),
    }
}

fn value_membership_envelope_on_cursor<E>(
    declared: &ValueType,
    value: &Value,
    shared: &RefCell<&mut Cursor<'_>>,
) -> Result<Option<(usize, u64)>, CursorEvaluationError<E>> {
    let mut updates = 0_usize;
    let mut bits = 0_u64;
    let mut add_unit = |unit: &UnitId| -> Result<bool, CursorEvaluationError<E>> {
        let Some((work, unit_bits)) = unit_comparison_work_bound_on_cursor(unit, shared)? else {
            return Ok(false);
        };
        let Some(next) = updates.checked_add(work) else {
            return Ok(false);
        };
        updates = next;
        bits = bits.max(unit_bits);
        Ok(true)
    };
    match (declared, value) {
        (ValueType::Int(interval), Value::Integer(value)) => {
            bits = interval
                .lower()
                .magnitude_bits()
                .max(interval.upper().magnitude_bits())
                .max(value.magnitude_bits());
            let Some(work) = integer_compare_updates(bits, 2) else {
                return Ok(None);
            };
            updates = work;
        }
        (ValueType::Rational(domain), Value::Rational(value)) => {
            let endpoints = domain
                .numerator()
                .lower()
                .magnitude_bits()
                .max(domain.numerator().upper().magnitude_bits())
                .max(domain.denominator().lower().magnitude_bits())
                .max(domain.denominator().upper().magnitude_bits());
            bits = endpoints.max(value.max_part_bits());
            let Some(work) = integer_compare_updates(bits, 4) else {
                return Ok(None);
            };
            updates = work;
        }
        (ValueType::Enum(shape), Value::Enum(member)) => {
            let Some(member_work) = member.variant().comparison_work_bound() else {
                return Ok(None);
            };
            let Some(work) = member_work.checked_mul(shape.comparison_census_count()) else {
                return Ok(None);
            };
            updates = work;
        }
        (ValueType::Quantity(_), Value::Quantity(value))
        | (ValueType::BoundedQuantity(_), Value::Quantity(value)) => {
            if !add_unit(value.unit())? {
                return Ok(None);
            }
        }
        (ValueType::Composite(_), Value::Composite(value)) => {
            let Some(work) = value.declaration().comparison_work_bound() else {
                return Ok(None);
            };
            updates = work;
        }
        (ValueType::Composite(_), Value::Union(value)) => {
            let Some(work) = value.declaration().comparison_work_bound() else {
                return Ok(None);
            };
            updates = work;
        }
        (ValueType::Reference(_), Value::Reference(value)) => {
            let Some(work) = value.object_type().comparison_work_bound() else {
                return Ok(None);
            };
            updates = work;
        }
        _ => {}
    }
    Ok(Some((updates, bits)))
}

/// Extra work/size read from the returned payload while checking its
/// declared domain. The declaration-only bound remains in
/// `shallow_comparison_work_bound`; this covers the value-owned operands.
#[cfg(test)]
fn value_membership_envelope(
    declared: &ValueType,
    value: &Value,
) -> Option<(usize, u64)> {
    let mut updates = 0_usize;
    let mut bits = 0_u64;
    let mut add_unit = |unit: &UnitId| -> Option<()> {
        let (work, unit_bits) = unit.comparison_work_bound()?;
        updates = updates.checked_add(work)?;
        bits = bits.max(unit_bits);
        Some(())
    };
    match (declared, value) {
        (ValueType::Int(interval), Value::Integer(value)) => {
            bits = interval
                .lower()
                .magnitude_bits()
                .max(interval.upper().magnitude_bits())
                .max(value.magnitude_bits());
            updates = integer_compare_updates(bits, 2)?;
        }
        (ValueType::Rational(domain), Value::Rational(value)) => {
            let endpoints = domain
                .numerator()
                .lower()
                .magnitude_bits()
                .max(domain.numerator().upper().magnitude_bits())
                .max(domain.denominator().lower().magnitude_bits())
                .max(domain.denominator().upper().magnitude_bits());
            bits = endpoints.max(value.max_part_bits());
            updates = integer_compare_updates(bits, 4)?;
        }
        (ValueType::Enum(shape), Value::Enum(member)) => {
            updates = member
                .variant()
                .comparison_work_bound()?
                .checked_mul(shape.variants.len())?;
        }
        (ValueType::Quantity(_unit), Value::Quantity(value)) => add_unit(value.unit())?,
        (ValueType::BoundedQuantity(_), Value::Quantity(value)) => add_unit(value.unit())?,
        (ValueType::Composite(_), Value::Composite(value)) => {
            updates = value.declaration().comparison_work_bound()?;
        }
        (ValueType::Composite(_), Value::Union(value)) => {
            updates = value.declaration().comparison_work_bound()?;
        }
        (ValueType::Reference(_), Value::Reference(value)) => {
            updates = value.object_type().comparison_work_bound()?;
        }
        _ => {}
    }
    Some((updates, bits))
}

/// Census compound-unit edge counts without walking their cached term bounds.
/// The S grant for these counts must precede `comparison_work_bound` scans.
fn value_membership_unit_edges(declared: &ValueType, value: &Value) -> Option<u64> {
    match (declared, value) {
        (ValueType::Quantity(_), Value::Quantity(value))
        | (ValueType::BoundedQuantity(_), Value::Quantity(value)) => {
            u64::try_from(value.unit().comparison_census_count()).ok()
        }
        _ => Some(0),
    }
}

#[derive(Default)]
struct TypeComparisonEnvelope {
    occurrences: u64,
    unit_edges: u64,
    updates: usize,
    bits: u64,
}

fn add_type_chain_envelope<E>(
    mut value_type: &ValueType,
    shared: &RefCell<&mut Cursor<'_>>,
    envelope: &mut TypeComparisonEnvelope,
) -> Result<(), CursorEvaluationError<E>> {
    loop {
        let (occurrences, edges) = value_type
            .comparison_census_counts()
            .ok_or(CursorEvaluationError::SizeOverflow)?;
        envelope.occurrences = envelope
            .occurrences
            .checked_add(occurrences)
            .ok_or(CursorEvaluationError::SizeOverflow)?;
        envelope.unit_edges = envelope
            .unit_edges
            .checked_add(edges)
            .ok_or(CursorEvaluationError::SizeOverflow)?;
        let (updates, bits) = shallow_comparison_work_bound_on_cursor(value_type, shared)?
            .ok_or(CursorEvaluationError::SizeOverflow)?;
        envelope.updates = envelope
            .updates
            .checked_add(updates)
            .ok_or(CursorEvaluationError::SizeOverflow)?;
        envelope.bits = envelope.bits.max(bits);

        value_type = match value_type {
            ValueType::Option(payload) => payload,
            ValueType::Collection(collection) => collection.element(),
            ValueType::Map(map) => {
                // Map keys are sibling branches in the descriptor, but their
                // bounds join the same whole-chain envelope as map values.
                let (occurrences, edges) = map
                    .key()
                    .comparison_census_counts()
                    .ok_or(CursorEvaluationError::SizeOverflow)?;
                envelope.occurrences = envelope
                    .occurrences
                    .checked_add(occurrences)
                    .ok_or(CursorEvaluationError::SizeOverflow)?;
                envelope.unit_edges = envelope
                    .unit_edges
                    .checked_add(edges)
                    .ok_or(CursorEvaluationError::SizeOverflow)?;
                let (updates, bits) = shallow_comparison_work_bound_on_cursor(map.key(), shared)?
                    .ok_or(CursorEvaluationError::SizeOverflow)?;
                envelope.updates = envelope
                    .updates
                    .checked_add(updates)
                    .ok_or(CursorEvaluationError::SizeOverflow)?;
                envelope.bits = envelope.bits.max(bits);
                map.values()
            }
            _ => break,
        };
    }
    Ok(())
}

fn preflight_type_node<E>(
    left: &ValueType,
    right: Option<&ValueType>,
    actual_value: Option<&Value>,
    shared: &RefCell<&mut Cursor<'_>>,
    next_pending: &mut impl FnMut(u64) -> EventDescriptor,
    _next_capacity_block: &mut u64,
    next_prepare_block: &mut u64,
) -> Result<(), CursorEvaluationError<E>> {
    let mut type_envelope = TypeComparisonEnvelope::default();
    if matches!(left, ValueType::Map(_))
        || right.is_some_and(|right| matches!(right, ValueType::Map(_)))
    {
        add_type_chain_envelope(left, shared, &mut type_envelope)?;
        if let Some(right) = right {
            add_type_chain_envelope(right, shared, &mut type_envelope)?;
        }
    } else {
        let (occurrences, edges) = left
            .comparison_census_counts()
            .ok_or(CursorEvaluationError::SizeOverflow)?;
        type_envelope.occurrences = occurrences;
        type_envelope.unit_edges = edges;
        let (updates, bits) = match (left, actual_value) {
            (ValueType::BoundedQuantity(bounded), Some(Value::Quantity(_))) => {
                unit_comparison_work_bound_on_cursor(bounded.unit(), shared)?
                    .ok_or(CursorEvaluationError::SizeOverflow)?
            }
            _ => shallow_comparison_work_bound_on_cursor(left, shared)?
                .ok_or(CursorEvaluationError::SizeOverflow)?,
        };
        type_envelope.updates = updates;
        type_envelope.bits = bits;
        if let Some(right) = right {
            let (occurrences, edges) = right
                .comparison_census_counts()
                .ok_or(CursorEvaluationError::SizeOverflow)?;
            type_envelope.occurrences = type_envelope
                .occurrences
                .checked_add(occurrences)
                .ok_or(CursorEvaluationError::SizeOverflow)?;
            type_envelope.unit_edges = type_envelope
                .unit_edges
                .checked_add(edges)
                .ok_or(CursorEvaluationError::SizeOverflow)?;
            let (updates, bits) = shallow_comparison_work_bound_on_cursor(right, shared)?
                .ok_or(CursorEvaluationError::SizeOverflow)?;
            type_envelope.updates = type_envelope
                .updates
                .checked_add(updates)
                .ok_or(CursorEvaluationError::SizeOverflow)?;
            type_envelope.bits = type_envelope.bits.max(bits);
        }
    }
    let actual_unit_edges = match actual_value {
        Some(value) => value_membership_unit_edges(left, value)
            .ok_or(CursorEvaluationError::SizeOverflow)?,
        None => 0,
    };
    let census_occurrences = type_envelope.occurrences;
    let census_edges = type_envelope
        .unit_edges
        .checked_add(actual_unit_edges)
        .ok_or(CursorEvaluationError::SizeOverflow)?;
    let census_size = usize::try_from(census_occurrences)
        .ok()
        .and_then(|count| {
            usize::try_from(census_edges)
                .ok()
                .and_then(|edges| count.checked_add(edges))
        })
        .ok_or(CursorEvaluationError::SizeOverflow)?;
    let actual_envelope = match actual_value {
        Some(value) => value_membership_envelope_on_cursor(left, value, shared)?
            .ok_or(CursorEvaluationError::SizeOverflow)?,
        None => (0, 0),
    };
    let updates = type_envelope
        .updates
        .checked_add(actual_envelope.0)
        .ok_or(CursorEvaluationError::SizeOverflow)?;
    let bits = type_envelope.bits.max(actual_envelope.1);
    let mut census_sizes = Vec::new();
    if census_occurrences != 0 {
        census_sizes.push(SizeIncrement {
            kind: LimitKind::ValueOccurrences,
            amount: census_occurrences,
        });
    }
    if census_edges != 0 {
        census_sizes.push(SizeIncrement {
            kind: LimitKind::UnitEdges,
            amount: census_edges,
        });
    }
    if !census_sizes.is_empty() {
        cursor_grant(
            &mut shared.borrow_mut(),
            next_pending,
            EventKind::ScalarSize,
            None,
            0,
            0,
            census_sizes,
        )?;
    }
    if bits != 0 {
        cursor_grant(
            &mut shared.borrow_mut(),
            next_pending,
            EventKind::ScalarSize,
            None,
            0,
            0,
            alloc::vec![SizeIncrement {
                kind: LimitKind::IntegerBits,
                amount: bits,
            }],
        )?;
    }
    if census_size > 256 {
        pregrant_composite_compute(
            &mut shared.borrow_mut(),
            next_pending,
            next_prepare_block,
            census_size,
        )?;
    }
    if updates > 256 {
        pregrant_composite_compute(
            &mut shared.borrow_mut(),
            next_pending,
            next_prepare_block,
            updates,
        )?;
    }
    cursor_grant(
        &mut shared.borrow_mut(),
        next_pending,
        EventKind::CollectionVisit,
        None,
        1,
        0,
        Vec::new(),
    )?;
    Ok(())
}

fn member_copy_capacity_bound(member: &MemberId) -> Option<usize> {
    let name_bytes = member.member().len();
    match member.owner() {
        // Node owners are shared Arc handles, so only the copied member name
        // needs retained capacity.
        MemberOwner::Node(_) => Some(name_bytes),
        MemberOwner::Effective(identity) => {
            if core::mem::size_of::<crate::identity::OriginalDeclarationKey>() > 64 {
                return None;
            }
            let depth = identity.owner_chain().len();
            let work_bound = member.comparison_work_bound()?;
            let non_text = depth
                .checked_mul(3)?
                .checked_add(name_bytes)?
                .checked_add(2)?;
            let text_bytes = work_bound.checked_sub(non_text)?;
            // OriginalDeclarationKey has two owned strings. Sixty-four
            // canonical bytes cover its array slot independent of host ABI.
            depth
                .checked_mul(64)?
                .checked_add(text_bytes)?
                .checked_add(name_bytes)
        }
    }
}

fn copy_member_sliced<E>(
    member: &MemberId,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<MemberId, crate::ValueFundingError<E>> {
    let prior_slice = funding.slice;
    funding.slice = Some(256);
    let copied = member.copy_funded(funding);
    funding.slice = prior_slice;
    copied
}

/// Admit a returned field value against its type. Map task capacity is bounded
/// by twice the cached occurrence count: one value task per occurrence and at
/// most one additional map task per map root and per key/value occurrence.
/// Each task pop is the canonical
/// structural visit and commits before the task is inspected.
fn admits_on_cursor<E>(
    value_type: &ValueType,
    value: &Value,
    shared: &RefCell<&mut Cursor<'_>>,
    provider_owns_cursor: &Cell<bool>,
    next_pending: &mut impl FnMut(u64) -> EventDescriptor,
    next_capacity_block: &mut u64,
    next_prepare_block: &mut u64,
    funding: &mut crate::value_funding::Funding<'_, CursorFundingPolicy<E>>,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<bool, CursorEvaluationError<E>> {
    if let Some(status) = cursor_cancellation(&mut shared.borrow_mut()) {
        return Err(CursorEvaluationError::Preflight(PreflightStop::Cancelled(
            status,
        )));
    }
    let occurrences = value
        .stored_occurrences()
        .ok_or(CursorEvaluationError::SizeOverflow)?;
    let task_count = if matches!((value_type, value), (ValueType::Map(_), Value::Map(_))) {
        occurrences
            .checked_mul(2)
            .ok_or(CursorEvaluationError::SizeOverflow)?
    } else {
        1
    };
    let task_count =
        usize::try_from(task_count).map_err(|_| CursorEvaluationError::SizeOverflow)?;
    let task_bytes = task_count
        .checked_mul(VALUE_ADMISSION_TASK_CAPACITY_BYTES)
        .ok_or(CursorEvaluationError::SizeOverflow)?;
    let native_task_bytes = task_count
        .checked_mul(core::mem::size_of::<ValueAdmissionTask<'_>>())
        .ok_or(CursorEvaluationError::SizeOverflow)?;
    if core::mem::size_of::<ValueAdmissionTask<'_>>() > VALUE_ADMISSION_TASK_CAPACITY_BYTES
        || native_task_bytes > task_bytes
    {
        return Err(CursorEvaluationError::SizeOverflow);
    }
    pregrant_composite_capacity(
        &mut shared.borrow_mut(),
        next_pending,
        next_capacity_block,
        task_bytes,
        false,
    )?;
    let mut tasks = funding
        .vector::<ValueAdmissionTask<'_>>(crate::ValueRetention::Temporary, task_count)
        .map_err(map_cursor_funding_error)?;
    tasks.push(ValueAdmissionTask::Value(value_type, value));

    while let Some(task) = tasks.pop() {
        match task {
            ValueAdmissionTask::Value(ValueType::Map(declared), Value::Map(map)) => {
                let actual_type = ValueType::Map(Arc::new(map.map_type().clone()));
                let declared_type = ValueType::Map(Arc::new((**declared).clone()));
                preflight_type_node(
                    &actual_type,
                    Some(&declared_type),
                    Some(value),
                    shared,
                    next_pending,
                    next_capacity_block,
                    next_prepare_block,
                )?;
                funding.work(1).map_err(map_cursor_funding_error)?;
                let map_type_equal = map
                    .map_type()
                    .same_outer_funded(declared, funding)
                    .map_err(map_cursor_funding_error)?
                    && map
                        .map_type()
                        .values()
                        .equal_funded(declared.values(), funding)
                        .map_err(map_cursor_funding_error)?;
                if !map_type_equal
                    || !u64::try_from(map.entries().len())
                        .ok()
                        .is_some_and(|count| {
                            declared
                                .bound()
                                .is_none_or(|bound| bound.violation(count).is_none())
                        })
                {
                    return Ok(false);
                }
                funding
                    .push(
                        &mut tasks,
                        ValueAdmissionTask::Entries(declared, map.entries(), 0, false),
                    )
                    .map_err(map_cursor_funding_error)?;
            }
            ValueAdmissionTask::Value(declared, value) => {
                preflight_type_node(
                    declared,
                    None,
                    Some(value),
                    shared,
                    next_pending,
                    next_capacity_block,
                    next_prepare_block,
                )?;
                funding.work(1).map_err(map_cursor_funding_error)?;
                let admitted = match (declared, value) {
                    (ValueType::Option(payload), Value::Option(option)) => {
                        let mut visit = |left: &ValueType, right: &ValueType| {
                            preflight_type_node(
                                left,
                                Some(right),
                                None,
                                shared,
                                next_pending,
                                next_capacity_block,
                                next_prepare_block,
                            )
                            .map_err(|error| {
                                crate::ValueFundingError::Policy(CursorFundingPolicy::Cursor(error))
                            })
                        };
                        option
                            .payload_type()
                            .equal_funded_with_visit(payload, funding, &mut visit)
                            .map_err(map_cursor_funding_error)?
                    }
                    (ValueType::Collection(declared), Value::Collection(collection)) => {
                        if !collection
                            .collection_type()
                            .same_outer_funded(declared, funding)
                            .map_err(map_cursor_funding_error)?
                        {
                            false
                        } else {
                            let mut visit = |left: &ValueType, right: &ValueType| {
                                preflight_type_node(
                                    left,
                                    Some(right),
                                    None,
                                    shared,
                                    next_pending,
                                    next_capacity_block,
                                    next_prepare_block,
                                )
                                .map_err(|error| {
                                    crate::ValueFundingError::Policy(CursorFundingPolicy::Cursor(
                                        error,
                                    ))
                                })
                            };
                            let same = collection
                                .collection_type()
                                .element()
                                .equal_funded_with_visit(declared.element(), funding, &mut visit)
                                .map_err(map_cursor_funding_error)?;
                            if !same
                                || declared.kind()
                                    == crate::collection::CollectionKind::Sequence
                            {
                                same
                            } else {
                                let count = u64::try_from(collection.elements().len())
                                    .map_err(|_| CursorEvaluationError::SizeOverflow)?;
                                cursor_grant(
                                    &mut shared.borrow_mut(),
                                    next_pending,
                                    EventKind::ScalarSize,
                                    None,
                                    0,
                                    0,
                                    vec![SizeIncrement {
                                        kind: LimitKind::ValueOccurrences,
                                        amount: count,
                                    }],
                                )?;
                                if count > 256 {
                                    pregrant_composite_compute(
                                        &mut shared.borrow_mut(),
                                        next_pending,
                                        next_prepare_block,
                                        usize::try_from(count)
                                            .map_err(|_| CursorEvaluationError::SizeOverflow)?,
                                    )?;
                                }
                                let mut valid = true;
                                for (index, element) in collection.elements().iter().enumerate() {
                                    if index % 256 == 0 {
                                        if let Some(status) =
                                            cursor_cancellation(&mut shared.borrow_mut())
                                        {
                                            return Err(CursorEvaluationError::Preflight(
                                                PreflightStop::Cancelled(status),
                                            ));
                                        }
                                    }
                                    cursor_grant(
                                        &mut shared.borrow_mut(),
                                        next_pending,
                                        EventKind::CollectionVisit,
                                        None,
                                        1,
                                        0,
                                        Vec::new(),
                                    )?;
                                    if matches!(element, Value::UnavailableSequenceOccurrence) {
                                        valid = false;
                                        break;
                                    }
                                }
                                valid
                            }
                        }
                    }
                    (ValueType::BoundedQuantity(bounded), Value::Quantity(quantity)) => {
                        if !quantity
                            .unit()
                            .equal_funded(bounded.unit(), funding)
                            .map_err(map_cursor_funding_error)?
                        {
                            false
                        } else {
                            let placeholder = quantity.magnitude();
                            let mut pairs = [(placeholder, placeholder); 2];
                            let mut pair_count = 0;
                            for bound in [bounded.min(), bounded.max()].into_iter().flatten() {
                                pairs[pair_count] = (quantity.magnitude(), bound.magnitude());
                                pair_count += 1;
                            }
                            if pair_count == 0 {
                                true
                            } else {
                                let orderings = order_rational_pairs_on_cursor(
                                    &pairs[..pair_count],
                                    shared,
                                    provider_owns_cursor,
                                    next_pending,
                                    funding,
                                )?;
                                let mut admitted = true;
                                let mut at = 0;
                                if bounded.min().is_some() {
                                    admitted &= orderings[at].is_ge();
                                    at += 1;
                                }
                                if bounded.max().is_some() {
                                    admitted &= orderings[at].is_le();
                                }
                                admitted
                            }
                        }
                    }
                    (ValueType::Decimal(declared), Value::Decimal(decimal)) => {
                        let previous = provider_owns_cursor.replace(true);
                        let result = crate::decimal::decimal_type_contains_v2_with_funding(
                            declared,
                            decimal,
                            &mut shared.borrow_mut(),
                            &mut *next_pending,
                            before,
                        );
                        provider_owns_cursor.set(previous);
                        match result {
                            Ok(admitted) => admitted,
                            Err(crate::V2Funded::Funding(error)) => {
                                return Err(CursorEvaluationError::Funding(error));
                            }
                            Err(crate::V2Funded::Accounting(error)) => {
                                return Err(map_decimal_membership_error(error, shared));
                            }
                        }
                    }
                    _ => declared
                        .admits_leaf_funded(value, funding)
                        .map_err(map_cursor_funding_error)?,
                };
                if !admitted {
                    return Ok(false);
                }
            }
            ValueAdmissionTask::Entries(declared, entries, at, mapped) => {
                cursor_grant(
                    &mut shared.borrow_mut(),
                    next_pending,
                    EventKind::CollectionVisit,
                    None,
                    1,
                    0,
                    Vec::new(),
                )?;
                if let Some((key, value)) = entries.get(at) {
                    funding
                        .push(
                            &mut tasks,
                            ValueAdmissionTask::Entries(
                                declared,
                                entries,
                                if mapped { at + 1 } else { at },
                                !mapped,
                            ),
                        )
                        .map_err(map_cursor_funding_error)?;
                    funding
                        .push(
                            &mut tasks,
                            ValueAdmissionTask::Value(
                                if mapped {
                                    declared.values()
                                } else {
                                    declared.key()
                                },
                                if mapped { value } else { key },
                            ),
                        )
                        .map_err(map_cursor_funding_error)?;
                }
            }
        }
    }
    Ok(true)
}

/// Evaluate a record through the caller's shared accounting cursor.
///
/// Matching is streamed over the owned input vector, so the route does not
/// build a second member-index or declaration plan. Deferred callbacks run in
/// declaration order and stop at the first undefined, refused or failed
/// callback. The checked field type is admitted immediately after its callback.
/// A completed record commits one `ResultRetention` event with S and R equal
/// to its occurrence count, before allocating the retained result slots or
/// composite Arc.
#[doc(hidden)]
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
pub fn evaluate_record_v2_with_funding<'a, E>(
    shape: &[FieldDeclaration],
    declaration: NodeKey,
    mut fields: Vec<(MemberId, CursorFieldExpression<'a, E>)>,
    cursor: &mut Cursor<'_>,
    mut next_pending: impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<CursorValueOutcome<Value>, CursorEvaluationError<E>> {
    let shared = RefCell::new(&mut *cursor);
    if let Some(status) = cursor_cancellation(&mut shared.borrow_mut()) {
        return Err(CursorEvaluationError::Preflight(PreflightStop::Cancelled(
            status,
        )));
    }

    let native_header_bytes = value_arc_layout::<CompositeValue>()
        .ok()
        .and_then(|layout| {
            layout.size().checked_add(core::mem::size_of::<
                crate::drop_queue::DropFrame<ValueChildren>,
            >())
        })
        .unwrap_or(usize::MAX);
    if !canonical_composite_layout_fits(
        core::mem::size_of::<FieldValue>(),
        core::mem::size_of::<ValueAdmissionTask<'_>>(),
        native_header_bytes,
        core::mem::size_of::<crate::identity::OriginalDeclarationKey>(),
    ) {
        return Err(CursorEvaluationError::SizeOverflow);
    }
    let slot_bytes = shape
        .len()
        .checked_mul(COMPOSITE_SLOT_CAPACITY_BYTES)
        .ok_or(CursorEvaluationError::SizeOverflow)?;
    let result_capacity_bytes = slot_bytes
        .checked_add(COMPOSITE_HEADER_CAPACITY_BYTES)
        .ok_or(CursorEvaluationError::SizeOverflow)?;

    // Admit the caller-provided shape and field vector sizes before the
    // bounded O(n) census of their cached identity comparison bounds.
    let sizing_occurrences = u64::try_from(shape.len())
        .ok()
        .and_then(|shape| {
            u64::try_from(fields.len())
                .ok()
                .and_then(|fields| shape.checked_add(fields))
        })
        .ok_or(CursorEvaluationError::SizeOverflow)?;
    cursor_grant(
        &mut shared.borrow_mut(),
        &mut next_pending,
        EventKind::ScalarSize,
        None,
        0,
        0,
        vec![SizeIncrement {
            kind: LimitKind::ValueOccurrences,
            amount: sizing_occurrences,
        }],
    )?;

    let mut next_capacity_block = 0_u64;
    let mut next_prepare_block = 0_u64;
    let census_size = shape
        .len()
        .checked_add(fields.len())
        .ok_or(CursorEvaluationError::SizeOverflow)?;
    let census_is_bulk = census_size > 256;
    let mut census_capacity_blocks = 0_usize;
    if census_is_bulk {
        pregrant_composite_capacity(
            &mut shared.borrow_mut(),
            &mut next_pending,
            &mut next_capacity_block,
            result_capacity_bytes,
            true,
        )?;
        census_capacity_blocks = result_capacity_bytes.div_ceil(512);
        pregrant_composite_compute(
            &mut shared.borrow_mut(),
            &mut next_pending,
            &mut next_prepare_block,
            census_size,
        )?;
    }

    let mut shape_identity_bound = 0_usize;
    let mut refusal_copy_capacity = 0_usize;
    let mut refusal_copy_work = 0_usize;
    for (index, field) in shape.iter().enumerate() {
        if index % 256 == 0 {
            if let Some(status) = cursor_cancellation(&mut shared.borrow_mut()) {
                return Err(CursorEvaluationError::Preflight(PreflightStop::Cancelled(
                    status,
                )));
            }
        }
        shape_identity_bound = shape_identity_bound
            .checked_add(
                field
                    .member
                    .comparison_work_bound()
                    .ok_or(CursorEvaluationError::SizeOverflow)?,
            )
            .ok_or(CursorEvaluationError::SizeOverflow)?;
        if field.presence == Presence::Required {
            refusal_copy_capacity = refusal_copy_capacity.max(
                member_copy_capacity_bound(&field.member)
                    .ok_or(CursorEvaluationError::SizeOverflow)?,
            );
            refusal_copy_work = refusal_copy_work.max(
                field
                    .member
                    .comparison_work_bound()
                    .ok_or(CursorEvaluationError::SizeOverflow)?,
            );
        }
    }
    let mut input_identity_bound = 0_usize;
    for (index, (member, _)) in fields.iter().enumerate() {
        if index % 256 == 0 {
            if let Some(status) = cursor_cancellation(&mut shared.borrow_mut()) {
                return Err(CursorEvaluationError::Preflight(PreflightStop::Cancelled(
                    status,
                )));
            }
        }
        input_identity_bound = input_identity_bound
            .checked_add(
                member
                    .comparison_work_bound()
                    .ok_or(CursorEvaluationError::SizeOverflow)?,
            )
            .ok_or(CursorEvaluationError::SizeOverflow)?;
    }
    let n = shape.len();
    let m = fields.len();
    let shape_factor = m
        .checked_mul(3)
        .ok_or(CursorEvaluationError::SizeOverflow)?;
    let input_factor = n
        .checked_mul(3)
        .and_then(|count| count.checked_add(m.saturating_sub(1)))
        .ok_or(CursorEvaluationError::SizeOverflow)?;
    let comparison_updates = shape_identity_bound
        .checked_mul(shape_factor)
        .and_then(|bound| {
            input_identity_bound
                .checked_mul(input_factor)
                .and_then(|input| bound.checked_add(input))
        })
        .and_then(|bound| bound.checked_add(refusal_copy_work))
        .ok_or(CursorEvaluationError::SizeOverflow)?;
    let capacity_bytes = result_capacity_bytes
        .checked_add(refusal_copy_capacity)
        .ok_or(CursorEvaluationError::SizeOverflow)?;
    let prepare_is_bulk = comparison_updates > 256 || capacity_bytes > 512;
    if prepare_is_bulk {
        let required_capacity_blocks = capacity_bytes.div_ceil(512);
        let additional_capacity_blocks =
            required_capacity_blocks.saturating_sub(census_capacity_blocks);
        let additional_capacity_bytes = additional_capacity_blocks
            .checked_mul(512)
            .ok_or(CursorEvaluationError::SizeOverflow)?;
        pregrant_composite_capacity(
            &mut shared.borrow_mut(),
            &mut next_pending,
            &mut next_capacity_block,
            additional_capacity_bytes,
            true,
        )?;
    }
    if comparison_updates > 256 {
        pregrant_composite_compute(
            &mut shared.borrow_mut(),
            &mut next_pending,
            &mut next_prepare_block,
            comparison_updates,
        )?;
    }
    let before_cell = RefCell::new(before);
    let provider_owns_cursor = Cell::new(false);
    let mut policy = |request| {
        if !provider_owns_cursor.get() {
            if let Some(status) = cursor_cancellation(&mut shared.borrow_mut()) {
                return Err(CursorFundingPolicy::Cancelled(status));
            }
        }
        (**before_cell.borrow_mut())(request).map_err(CursorFundingPolicy::Caller)
    };
    let mut temporary_slots = crate::value_funding::Funding::new(&mut policy)
        .vector::<FieldValue>(crate::ValueRetention::Temporary, shape.len())
        .map_err(map_cursor_funding_error)?;

    // Preserve match_members' source-order refusal precedence without an
    // allocated by-member worklist: undeclared and duplicate inputs are
    // checked in supplied order, then required/null fields in declaration
    // order. Every actual structural identity comparison is one visit.
    {
        let mut funding = crate::value_funding::Funding::new(&mut policy);
        for supplied_index in 0..fields.len() {
            // One canonical visit accounts for consuming this constructor
            // input slot. Identity comparisons below are funded byte work,
            // not additional collection visits.
            cursor_grant(
                &mut shared.borrow_mut(),
                &mut next_pending,
                EventKind::CollectionVisit,
                None,
                1,
                0,
                Vec::new(),
            )?;
            let member = &fields[supplied_index].0;
            let mut declared = false;
            for field in shape {
                if field
                    .member
                    .same_funded(member, &mut funding)
                    .map_err(map_cursor_funding_error)?
                {
                    declared = true;
                    break;
                }
            }
            if !declared {
                let member = fields.swap_remove(supplied_index).0;
                return Err(CursorEvaluationError::Construction(ConstructionRefusal {
                    component: Component::Field(member),
                    cause: ConstructionCause::UndeclaredField,
                }));
            }
            for previous in &fields[..supplied_index] {
                if previous
                    .0
                    .same_funded(member, &mut funding)
                    .map_err(map_cursor_funding_error)?
                {
                    let member = fields.swap_remove(supplied_index).0;
                    return Err(CursorEvaluationError::Construction(ConstructionRefusal {
                        component: Component::Field(member),
                        cause: ConstructionCause::DuplicateField,
                    }));
                }
            }
        }
        for field in shape {
            if let Some(status) = cursor_cancellation(&mut shared.borrow_mut()) {
                return Err(CursorEvaluationError::Preflight(PreflightStop::Cancelled(
                    status,
                )));
            }
            let mut expression = None;
            for (member, candidate) in &fields {
                if field
                    .member
                    .same_funded(member, &mut funding)
                    .map_err(map_cursor_funding_error)?
                {
                    expression = Some(matches!(candidate, CursorFieldExpression::Null));
                    break;
                }
            }
            match (expression, field.presence) {
                (None, Presence::Required) => {
                    let member = copy_member_sliced(&field.member, &mut funding)
                        .map_err(map_cursor_funding_error)?;
                    return Err(CursorEvaluationError::Construction(ConstructionRefusal {
                        component: Component::Field(member),
                        cause: ConstructionCause::MissingField,
                    }));
                }
                (Some(true), Presence::Required) => {
                    let member = copy_member_sliced(&field.member, &mut funding)
                        .map_err(map_cursor_funding_error)?;
                    return Err(CursorEvaluationError::Construction(ConstructionRefusal {
                        component: Component::Field(member),
                        cause: ConstructionCause::NullForRequiredField,
                    }));
                }
                _ => {}
            }
        }
    }

    let mut occurrences = 1_u64;
    for field in shape {
        let mut selected = None;
        {
            let mut funding = crate::value_funding::Funding::new(&mut policy);
            for (index, (member, _)) in fields.iter().enumerate() {
                if field
                    .member
                    .same_funded(member, &mut funding)
                    .map_err(map_cursor_funding_error)?
                {
                    selected = Some(index);
                    break;
                }
            }
        }
        let slot = match selected {
            None => FieldValue::Absent,
            Some(index) => {
                let (_, expression) = fields.swap_remove(index);
                match expression {
                    CursorFieldExpression::Null => FieldValue::Null,
                    CursorFieldExpression::Evaluate(expression) => {
                        let outcome =
                            expression(&mut shared.borrow_mut(), &mut **before_cell.borrow_mut())?;
                        if let Some(status) = cursor_cancellation(&mut shared.borrow_mut()) {
                            return Err(CursorEvaluationError::Preflight(
                                PreflightStop::Cancelled(status),
                            ));
                        }
                        let value = match outcome {
                            CursorValueOutcome::Completed(value) => value,
                            CursorValueOutcome::Undefined(reason) => {
                                return Ok(CursorValueOutcome::Undefined(reason));
                            }
                            CursorValueOutcome::Refused(reason) => {
                                return Ok(CursorValueOutcome::Refused(reason));
                            }
                        };
                        let admitted = {
                            let mut funding = crate::value_funding::Funding::new(&mut policy);
                            let mut forwarded_before = |request| {
                                (**before_cell.borrow_mut())(request)
                            };
                            admits_on_cursor(
                                &field.value_type,
                                &value,
                                &shared,
                                &provider_owns_cursor,
                                &mut next_pending,
                                &mut next_capacity_block,
                                &mut next_prepare_block,
                                &mut funding,
                                &mut forwarded_before,
                            )?
                        };
                        if !admitted {
                            return Ok(CursorValueOutcome::Refused(Refusal::CheckedInvariant {
                                cause: CheckedInvariantCause::DeferredResultNotAdmitted,
                            }));
                        }
                        occurrences = occurrences
                            .checked_add(
                                value
                                    .stored_occurrences()
                                    .ok_or(CursorEvaluationError::SizeOverflow)?,
                            )
                            .ok_or(CursorEvaluationError::SizeOverflow)?;
                        FieldValue::Present(value)
                    }
                }
            }
        };
        let mut funding = crate::value_funding::Funding::new(&mut policy);
        funding.work(1).map_err(map_cursor_funding_error)?;
        temporary_slots.push(slot);
        funding.wrote();
    }

    cursor_grant(
        &mut shared.borrow_mut(),
        &mut next_pending,
        EventKind::ResultRetention,
        None,
        0,
        occurrences,
        vec![SizeIncrement {
            kind: LimitKind::ValueOccurrences,
            amount: occurrences,
        }],
    )?;

    let mut funding = crate::value_funding::Funding::new(&mut policy);
    let mut slots = funding
        .vector::<FieldValue>(crate::ValueRetention::Kept, shape.len())
        .map_err(map_cursor_funding_error)?;
    for slot in temporary_slots {
        funding.work(1).map_err(map_cursor_funding_error)?;
        slots.push(slot);
        funding.wrote();
    }
    let occ = funding
        .integer_units(occurrences)
        .map_err(map_cursor_funding_error)?;
    let composite = CompositeValue {
        declaration,
        slots,
        occ,
        drop_frame: None,
    };
    value_arc_funded(composite, &mut funding)
        .map(Value::Composite)
        .map(CursorValueOutcome::Completed)
        .map_err(map_cursor_funding_error)
}

/// Charge `composite.result-retain` with `occ(result)`, then expose it.
/// `pub`, not `pub(crate)`: a caller's name-keyed record/tuple evaluation
/// and expression evaluator build composites outside this crate and charge the same point
/// through this one function.
pub fn retain_composite(value: Value, meter: &mut Meter) -> Outcome<Value> {
    Outcome::from_stop(retain_composite_stop(value, meter))
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
fn retain_composite_stop(value: Value, meter: &mut Meter) -> Result<Value, Stop> {
    crate::value_funding::permitting(|funding| {
        crate::scalar_funding::split(retain_composite_funded(value, meter, funding))
    })
}

/// Retain an existing composite under the original semantic meter and funding.
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
pub fn retain_composite_with_funding<E>(
    value: Value,
    meter: &mut Meter,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Outcome<Value>, crate::ValueFundingError<E>> {
    crate::scalar_funding::finish(retain_composite_funded(
        value,
        meter,
        &mut crate::value_funding::Funding::new(before),
    ))
}
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
fn retain_composite_funded<E>(
    value: Value,
    meter: &mut Meter,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<Value, crate::scalar_funding::Failure<E>> {
    let occ = value.occ_funded(funding)?;
    let size = funding.copy_integer(&occ)?;
    Meter::charge_funded(
        meter,
        Charge::new(ChargePoint::CompositeResultRetain)
            .exact_size_funded(LimitKind::ValueOccurrences, size, funding)?
            .exact_results(occ),
        funding,
    )?;
    Ok(value)
}

/// Where a construction refusal originates.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum Component {
    /// The composite value as a whole (its declaration or arity).
    Value,
    /// A named record field or object attribute, by its opaque member
    /// identity. No public semantic dispatch depends on
    /// display text.
    Field(MemberId),
    /// A zero-based tuple position.
    Position(usize),
    /// A zero-based collection occurrence in source order.
    Element(usize),
    /// An option payload.
    Payload,
}

/// Why a construction is refused.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ConstructionCause {
    /// A required field is omitted.
    MissingField,
    /// A supplied field is not declared.
    UndeclaredField,
    /// A field is supplied twice.
    DuplicateField,
    /// `null` is supplied for a required field.
    NullForRequiredField,
    /// A tuple call has another argument count than its declared arity.
    WrongArity {
        /// Declared arity.
        declared: usize,
        /// Supplied arguments.
        supplied: usize,
    },
    /// A value that is not a member of the declared type.
    TypeMismatch,
    /// No caller-authenticated schema admission authority was supplied.
    MissingAdmissionAuthority,
    /// An ordered set contains a repeated member.
    DuplicateMember,
    /// UUID text is not lowercase ASCII `8-4-4-4-12` hexadecimal.
    UuidNoncanonical,
    /// A clock-place reference text does not meet the five canonical `place/v2` encoding
    /// rules of FR-415.
    PlaceIdNoncanonical,
    /// Timestamp text is not canonical signed ASCII decimal.
    TimestampNoncanonical,
    /// Canonical Timestamp text is outside the signed `i128` range.
    TimestampOutOfDomain,
}

/// A typed construction refusal at its originating component.
#[derive(Clone, Debug, Eq, Hash, PartialEq, thiserror::Error)]
#[error("construction refused at {component:?}: {cause:?}")]
pub struct ConstructionRefusal {
    /// The originating component.
    pub component: Component,
    /// The typed cause.
    pub cause: ConstructionCause,
}

fn refuse<T>(component: Component, cause: ConstructionCause) -> Result<T, ConstructionRefusal> {
    Err(ConstructionRefusal { component, cause })
}

/// Index supplied entries by declared member, refusing an undeclared or
/// repeated member.
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
fn match_members<T>(
    declared: &[FieldDeclaration],
    supplied: Vec<(MemberId, T)>,
) -> Result<Vec<Option<T>>, ConstructionRefusal> {
    crate::value_funding::permitting(|funding| match_members_funded(declared, supplied, funding))
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11", "FR-418-AC-13")]
fn match_members_funded<T, E>(
    declared: &[FieldDeclaration],
    supplied: Vec<(MemberId, T)>,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<Result<Vec<Option<T>>, ConstructionRefusal>, crate::ValueFundingError<E>> {
    let mut by_member =
        funding.vector::<Option<T>>(crate::ValueRetention::Temporary, declared.len())?;
    for _ in declared {
        funding.work(1)?;
        by_member.push(None);
    }
    for (member, entry) in supplied {
        funding.work(1)?;
        let mut position = None;
        for (index, field) in declared.iter().enumerate() {
            funding.work(1)?;
            if field.member.same_funded(&member, funding)? {
                position = Some(index);
                break;
            }
        }
        let Some(index) = position else {
            return Ok(refuse(
                Component::Field(member),
                ConstructionCause::UndeclaredField,
            ));
        };
        funding.work(1)?;
        if by_member[index].is_some() {
            return Ok(refuse(
                Component::Field(member),
                ConstructionCause::DuplicateField,
            ));
        }
        by_member[index] = Some(entry);
    }
    Ok(Ok(by_member))
}

/// Declaration-ordered slots of a record from supplied fields.
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
pub fn fill_slots(
    declared: &[FieldDeclaration],
    supplied: Vec<(MemberId, FieldValue)>,
) -> Result<Box<[FieldValue]>, ConstructionRefusal> {
    crate::value_funding::permitting(|funding| fill_slots_funded(declared, supplied, funding))
        .map(Vec::into_boxed_slice)
}
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11", "FR-418-AC-13")]
fn fill_slots_funded<E>(
    declared: &[FieldDeclaration],
    supplied: Vec<(MemberId, FieldValue)>,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<Result<Vec<FieldValue>, ConstructionRefusal>, crate::ValueFundingError<E>> {
    let mut by_member = match match_members_funded(declared, supplied, funding)? {
        Ok(entries) => entries,
        Err(error) => return Ok(Err(error)),
    };
    let mut slots = funding.vector::<FieldValue>(crate::ValueRetention::Kept, declared.len())?;
    for (index, field) in declared.iter().enumerate() {
        funding.work(1)?;
        let slot = by_member
            .get_mut(index)
            .and_then(Option::take)
            .unwrap_or(FieldValue::Absent);
        let cause = match (&slot, field.presence) {
            (FieldValue::Absent, Presence::Required) => Some(ConstructionCause::MissingField),
            (FieldValue::Null, Presence::Required) => Some(ConstructionCause::NullForRequiredField),
            (FieldValue::Present(value), _) => {
                if field.value_type.admits_funded(value, funding)? {
                    None
                } else {
                    Some(ConstructionCause::TypeMismatch)
                }
            }
            _ => None,
        };
        if let Some(cause) = cause {
            return Ok(refuse(
                Component::Field(field.member.copy_funded(funding)?),
                cause,
            ));
        }
        slots.push(slot);
    }
    Ok(Ok(slots))
}

/// Count every present slot through the native numeric owner.
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
fn slots_occ_funded<E>(
    slots: &[FieldValue],
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<Integer, crate::ValueFundingError<E>> {
    let mut occ = funding.integer_units(1)?;
    for slot in slots {
        funding.work(1)?;
        if let FieldValue::Present(value) = slot {
            let child = value.occ_funded(funding)?;
            occ = funding.add(&occ, &child)?;
        }
    }
    Ok(occ)
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
fn composite(declaration: NodeKey, slots: Box<[FieldValue]>) -> Value {
    crate::value_funding::permitting(|funding| {
        composite_funded(declaration, slots.into_vec(), funding)
    })
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
pub(crate) fn composite_funded<E>(
    declaration: NodeKey,
    slots: Vec<FieldValue>,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<Value, crate::ValueFundingError<E>> {
    let occ = slots_occ_funded(&slots, funding)?;
    value_arc_funded(
        CompositeValue {
            declaration,
            slots,
            occ,
            drop_frame: None,
        },
        funding,
    )
    .map(Value::Composite)
}

/// Move already-admitted boxed slots, preserving the original public shape.
#[implements("FR-418-AC-9")]
pub fn from_admitted_slots(declaration: NodeKey, slots: Box<[FieldValue]>) -> Value {
    composite(declaration, slots)
}

/// Move the original boxed slots without a shrink/copy allocation, admitting
/// count work, drop metadata and the native shared-node block before action.
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
pub fn from_admitted_slots_with_funding<E>(
    declaration: NodeKey,
    slots: Box<[FieldValue]>,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Value, crate::ValueFundingError<E>> {
    composite_funded(
        declaration,
        slots.into_vec(),
        &mut crate::value_funding::Funding::new(before),
    )
}

/// A record or tuple value.
#[derive(Clone)]
pub struct CompositeValue {
    declaration: NodeKey,
    slots: Vec<FieldValue>,
    occ: Integer,
    drop_frame: Option<Box<crate::drop_queue::DropFrame<ValueChildren>>>,
}

impl CompositeValue {
    /// The declaration node key.
    pub fn declaration(&self) -> &NodeKey {
        &self.declaration
    }

    /// Field or position states in declaration order.
    pub fn slots(&self) -> &[FieldValue] {
        &self.slots
    }
}

impl FramedValue for CompositeValue {
    #[implements("FR-418-AC-4", "FR-418-AC-5")]
    fn frame(&mut self) -> &mut Option<Box<crate::drop_queue::DropFrame<ValueChildren>>> {
        &mut self.drop_frame
    }
}
impl Drop for CompositeValue {
    #[implements("FR-418-AC-4", "FR-418-AC-5")]
    fn drop(&mut self) {
        enqueue_children(
            &mut self.drop_frame,
            ValueChildren::Slots(core::mem::take(&mut self.slots)),
        );
    }
}

impl Ord for EnumShape {
    #[implements("FR-418-AC-1")]
    fn cmp(&self, other: &Self) -> core::cmp::Ordering {
        crate::value_funding::permitting(|funding| self.compare_funded(other, funding))
    }
}
impl PartialOrd for EnumShape {
    #[implements("FR-418-AC-1")]
    fn partial_cmp(&self, other: &Self) -> Option<core::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl PartialEq for EnumShape {
    #[implements("FR-418-AC-1")]
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl core::hash::Hash for EnumShape {
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        core::hash::Hash::hash(&self.ordered, state);
        core::hash::Hash::hash(&self.variants, state);
    }
}

impl fmt::Debug for OptionValue {
    #[implements("FR-262-AC-2")]
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("OptionValue")
            .field("payload_type", &self.payload_type)
            .field("payload", &self.payload)
            .field("occ", &self.occ)
            .finish()
    }
}

impl fmt::Debug for CompositeValue {
    #[implements("FR-262-AC-2")]
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CompositeValue")
            .field("declaration", &self.declaration)
            .field("slots", &self.slots)
            .field("occ", &self.occ)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use alloc::borrow::ToOwned;

    use ix_trace_rs::trace;

    use super::*;
    use crate::accounting::ScalarLimits;
    use crate::accounting_v2::{Counter, EventLocus, SelectedAccount};
    use crate::location::{Location, Origin, Role};

    fn uuid(text: &str) -> Value {
        Value::Uuid(Uuid::from_canonical_text(text).expect("canonical UUID"))
    }

    fn timestamp(text: &str) -> Value {
        Value::Timestamp(Timestamp::from_canonical_text(text).expect("canonical Timestamp"))
    }

    fn cursor_descriptor(
        kind: EventKind,
        ordinal: u64,
        phase_block: Option<u64>,
    ) -> EventDescriptor {
        EventDescriptor {
            kind,
            stream_ordinal: ordinal,
            phase_block,
            locus: EventLocus::Checked(Location::new(
                NodeKey::fixture(1),
                Origin::new(Role::from("expression"), 0),
            )),
        }
    }

    fn cursor_limits(work: u64, results: u64, occurrences: u64) -> ScalarLimits {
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
            result_units: results,
            projection_bytes: u64::MAX,
        }
    }

    fn admitted_text_for_test(payload: &crate::text::TextPayload, text_type: &TextType) -> Text {
        let input_bytes = payload.as_str().len() as u64;
        let normalized_bound = if text_type.profile() == crate::text::TextProfile::Nfc {
            input_bytes * crate::native_text::MAX_DECOMPOSITION_EXPANSION
        } else {
            0
        };
        let (capacity_blocks, work_blocks) = if normalized_bound == 0 {
            (0, 0)
        } else {
            let p = normalized_bound.next_power_of_two();
            let capacity = 8 * (2 * p - 1) + 4 * normalized_bound;
            let envelope = 32 * (input_bytes + normalized_bound + 1).pow(2);
            (capacity.div_ceil(512), envelope.div_ceil(256))
        };
        let next_ordinal = 2 + capacity_blocks + work_blocks + u64::from(normalized_bound != 0);
        let first = cursor_descriptor(EventKind::ScalarSize, 0, None);
        let mut account = SelectedAccount::new(cursor_limits(u64::MAX, u64::MAX, u64::MAX), first)
            .expect("test account");
        crate::text::admit_text_v2(
            payload.clone(),
            text_type,
            &mut account.cursor(),
            cursor_descriptor(EventKind::Span, next_ordinal, None),
        )
        .expect("Text admission")
        .completed()
        .expect("Text is in its declared range")
    }

    fn cursor_record_first_event(fields: usize) -> EventDescriptor {
        let _ = fields;
        cursor_descriptor(EventKind::ScalarSize, 0, None)
    }

    #[test]
    fn cursor_record_canonical_layout_bounds_cover_native_reserves() {
        assert!(core::mem::size_of::<FieldValue>() <= COMPOSITE_SLOT_CAPACITY_BYTES / 2);
        assert!(
            core::mem::size_of::<ValueAdmissionTask<'_>>() <= VALUE_ADMISSION_TASK_CAPACITY_BYTES
        );
        let header = value_arc_layout::<CompositeValue>()
            .expect("composite Arc layout fits")
            .size()
            .checked_add(core::mem::size_of::<
                crate::drop_queue::DropFrame<ValueChildren>,
            >())
            .expect("header size fits");
        assert!(
            header <= COMPOSITE_HEADER_CAPACITY_BYTES,
            "native Arc and drop-frame requests need {header} bytes"
        );
        assert!(core::mem::size_of::<crate::identity::OriginalDeclarationKey>() <= 64);
        assert!(!canonical_composite_layout_fits(
            COMPOSITE_SLOT_CAPACITY_BYTES / 2 + 1,
            VALUE_ADMISSION_TASK_CAPACITY_BYTES,
            COMPOSITE_HEADER_CAPACITY_BYTES,
            64,
        ));
        assert!(!canonical_composite_layout_fits(
            COMPOSITE_SLOT_CAPACITY_BYTES / 2,
            VALUE_ADMISSION_TASK_CAPACITY_BYTES + 1,
            COMPOSITE_HEADER_CAPACITY_BYTES,
            64,
        ));
        assert!(!canonical_composite_layout_fits(
            COMPOSITE_SLOT_CAPACITY_BYTES / 2,
            VALUE_ADMISSION_TASK_CAPACITY_BYTES,
            COMPOSITE_HEADER_CAPACITY_BYTES + 1,
            64,
        ));
        assert!(!canonical_composite_layout_fits(
            COMPOSITE_SLOT_CAPACITY_BYTES / 2,
            VALUE_ADMISSION_TASK_CAPACITY_BYTES,
            COMPOSITE_HEADER_CAPACITY_BYTES,
            65,
        ));
    }

    fn cursor_one_field_prepare_work(member: &MemberId) -> u64 {
        let updates = member
            .comparison_work_bound()
            .expect("fixture identity bound fits")
            .checked_mul(7)
            .expect("one-field comparison envelope fits");
        if updates > 256 {
            1 + u64::try_from(updates.div_ceil(256)).expect("block count fits")
        } else {
            0
        }
    }

    #[trace("TC-927", "FR-379-AC-8")]
    #[test]
    fn retained_bytes_accounts_nested_storage_and_occurrences() {
        let mut string = String::with_capacity(96);
        string.push_str("leaf");
        let string_capacity = string.capacity();
        assert_eq!(
            Value::String(string).retained_bytes(),
            core::mem::size_of::<Value>().saturating_add(string_capacity)
        );

        let mut bytes = Vec::with_capacity(128);
        bytes.extend_from_slice(b"payload");
        let byte_capacity = bytes.capacity();
        assert_eq!(
            Value::Bytes(bytes).retained_bytes(),
            core::mem::size_of::<Value>().saturating_add(byte_capacity)
        );

        let integer = Integer::from_big(num_bigint::BigInt::from(1_u8) << 200_u32);
        let cold = Value::Integer(integer.clone()).retained_bytes();
        let _ = integer.as_big();
        let warm = Value::Integer(integer).retained_bytes();
        assert!(warm > cold, "the retained BigInt image must be counted");

        let payload = crate::text::TextPayload::from_source_literal("payload", "source spelling");
        let text_type = TextType::new(0, 100, crate::text::TextProfile::UnicodeScalars)
            .expect("nonempty bounds");
        let text = admitted_text_for_test(&payload, &text_type);
        assert!(
            text.retained_storage().is_none(),
            "UnicodeScalars aliases the admitted payload"
        );
        let expected_text_bytes = core::mem::size_of::<Value>()
            .saturating_add(text.payload().retained_bytes());
        let text_bytes = Value::Text(text).retained_bytes();
        assert_eq!(text_bytes, expected_text_bytes);

        let declaration = NodeKey::fixture(9);
        let inner_type = crate::collection::CollectionType::new(
            crate::collection::CollectionKind::Sequence,
            ValueType::String,
            None,
        );
        let strings = crate::collection::from_admitted(
            inner_type,
            vec![Value::String(String::from("shared"))],
        );
        let member =
            UnionMember::from_admitted(declaration.clone(), "Case").expect("nonempty union member");
        let union = UnionValue::from_admitted(member, vec![strings]);
        let composites = crate::collection::from_admitted(
            crate::collection::CollectionType::new(
                crate::collection::CollectionKind::Sequence,
                ValueType::Composite(declaration.clone()),
                None,
            ),
            vec![union],
        );
        let shared = from_admitted_slots(
            declaration.clone(),
            vec![FieldValue::Present(composites)].into_boxed_slice(),
        );
        let shared_heap = shared.retained_bytes() - core::mem::size_of::<Value>();
        let outer_type = crate::collection::CollectionType::new(
            crate::collection::CollectionKind::Sequence,
            ValueType::Composite(declaration),
            None,
        );
        let one = crate::collection::from_admitted(outer_type.clone(), vec![shared.clone()]);
        let two =
            crate::collection::from_admitted(outer_type, vec![shared.clone(), shared.clone()]);
        assert_eq!(
            two.retained_bytes() - one.retained_bytes(),
            core::mem::size_of::<Value>() + shared_heap,
            "a shared Arc child is conservatively counted at each occurrence"
        );

        let mut shallow = Value::String(String::from("leaf"));
        for _ in 0..5_000 {
            shallow = OptionValue::from_admitted(ValueType::String, Some(shallow));
        }
        let shallow_bytes = shallow.retained_bytes();
        let mut deep = shallow;
        for _ in 0..5_000 {
            deep = OptionValue::from_admitted(ValueType::String, Some(deep));
        }
        let deep_bytes = deep.retained_bytes();
        assert!(deep_bytes > shallow_bytes);
        assert!(
            deep_bytes < shallow_bytes.saturating_mul(2),
            "doubling nested depth should stay linear: {shallow_bytes} -> {deep_bytes}"
        );

        assert_eq!(retained_capacity_bytes::<Value>(usize::MAX), usize::MAX);
    }

    #[trace("FR-418-AC-13")]
    #[test]
    fn copied_byte_value_keeps_its_initialization_and_stops_before_physical_reserve() {
        let source = Value::Bytes(vec![1, 2, 3]);
        let kept = crate::ValueFundingRequest::InitializePayload {
            retention: crate::ValueRetention::Kept,
            initialized_bytes: 3,
        };
        let mut requests = Vec::new();
        let copied = source
            .copy_funded(&mut crate::value_funding::Funding::new(&mut |request| {
                requests.push(request);
                Ok::<_, &'static str>(())
            }))
            .unwrap();
        assert!(matches!(copied, Value::Bytes(ref bytes) if bytes == &[1, 2, 3]));
        let init = requests
            .iter()
            .position(|request| *request == kept)
            .expect("returned byte buffer is kept");
        assert_eq!(
            requests[init + 1..]
                .iter()
                .find_map(|request| match request {
                    crate::ValueFundingRequest::Reserve { bytes } => Some(*bytes),
                    _ => None,
                }),
            Some(3),
            "physical capacity permission remains its own request"
        );

        let mut denied_prefix = Vec::new();
        let denied = source.copy_funded(&mut crate::value_funding::Funding::new(&mut |request| {
            denied_prefix.push(request);
            if request == kept {
                Err("kept-byte denial")
            } else {
                Ok(())
            }
        }));
        assert!(matches!(
            denied,
            Err(crate::ValueFundingError::Policy("kept-byte denial"))
        ));
        assert_eq!(denied_prefix, requests[..=init]);
    }

    /// Native types admit their own payload and reject existing and crossed kinds.
    #[trace("TC-918", "FR-370-AC-1", "FR-370-AC-5")]
    #[test]
    fn native_type_admission_has_no_alias() {
        let uuid = uuid("00112233-4455-6677-8899-aabbccddeeff");
        let timestamp = timestamp("1");
        assert!(ValueType::Uuid.admits(&uuid));
        assert!(ValueType::Timestamp.admits(&timestamp));
        assert!(!ValueType::Uuid.admits(&timestamp));
        assert!(!ValueType::Timestamp.admits(&uuid));
        assert!(!ValueType::Integer.admits(&timestamp));
        assert!(!ValueType::Uuid.admits(&Value::Integer(Integer::one())));
        assert!(!ValueType::Timestamp.admits(&Value::Integer(Integer::one())));
        let text_type =
            TextType::new(0, 10, crate::text::TextProfile::UnicodeScalars).expect("bounds");
        let text = admitted_text_for_test(
            &crate::text::TextPayload::from_utf8(b"hi").expect("UTF-8"),
            &text_type,
        );
        let text = Value::Text(text);
        assert!(!ValueType::Uuid.admits(&text));
        assert!(!ValueType::Timestamp.admits(&text));
        assert!(ValueType::Text(text_type).admits(&text));
        let object_type = EffectiveId::fixture(6);
        let reference = Value::Reference(ObjectReference::new(
            crate::identity::UniverseId::fixture(5),
            object_type.clone(),
            crate::identity::ObjectId::new("o-1").expect("non-empty"),
        ));
        assert!(!ValueType::Uuid.admits(&reference));
        assert!(!ValueType::Timestamp.admits(&reference));
        assert!(ValueType::Reference(object_type).admits(&reference));
    }

    /// FR-149-AC-23/24: Bytes and JsonObject are distinct admitted scalar kinds.
    #[trace("FSpec-FR-149-AC-23", "FSpec-FR-149-AC-24")]
    #[test]
    #[cfg(feature = "json-object")]
    fn bytes_and_json_object_admission_is_kind_specific() {
        let bytes = Value::Bytes(vec![0x00, 0xff]);
        let json_object =
            Value::JsonObject(JsonObject::from_json_text("{\"a\":1}").expect("valid JSON value"));

        assert!(ValueType::Bytes.admits(&bytes));
        assert!(ValueType::JsonObject.admits(&json_object));
        assert!(!ValueType::Bytes.admits(&json_object));
        assert!(!ValueType::JsonObject.admits(&bytes));
        assert!(!ValueType::String.admits(&bytes));
        assert!(!ValueType::Bytes.admits(&Value::String("00ff".to_owned())));
        assert_eq!(ValueType::Bytes, ValueType::Bytes.clone());
        assert_ne!(ValueType::Bytes, ValueType::JsonObject);
        assert_eq!(bytes.occ(), Integer::one());
        assert_eq!(json_object.occ(), Integer::one());
    }

    /// TC-992: String is an unbounded scalar-sequence leaf distinct from
    /// profile-bounded Text and from the canonical UUID spelling.
    #[trace("TC-992", "FR-056-AC-23")]
    #[test]
    fn native_string_admission_and_display_are_distinct_from_text() {
        let value = Value::String("e\u{301}".to_owned());
        let text_type =
            TextType::new(0, 8, crate::text::TextProfile::Nfc).expect("valid text bounds");
        let text = admitted_text_for_test(
            &crate::text::TextPayload::from_utf8("e\u{301}".as_bytes()).expect("UTF-8"),
            &text_type,
        );

        assert!(ValueType::String.admits(&value));
        assert!(!ValueType::String.admits(&Value::Text(text.clone())));
        assert!(!ValueType::Text(text_type).admits(&value));
        assert_eq!(format!("{:?}", ValueType::String), "String");
        assert_eq!(format!("{:?}", value), format!("String({:?})", "e\u{301}"),);
        assert_eq!(text.retained(), "é");
    }

    /// String also follows the iterative Debug path when nested.
    #[trace("TC-992", "FR-056-AC-23")]
    #[test]
    fn nested_native_string_debug_matches_the_derived_format() {
        let value = from_admitted_slots(
            NodeKey::fixture(9),
            vec![FieldValue::Present(Value::String("e\u{301}".to_owned()))].into_boxed_slice(),
        );

        let compact = format!("{value:?}");
        assert!(compact.starts_with("Composite(CompositeValue { declaration: NodeKey("));
        assert!(compact.contains(&format!("slots: [Present(String({:?}))]", "e\u{301}")));
        assert!(compact.ends_with("occ: Integer(2) })"));
        let alternate = format!("{value:#?}");
        assert!(alternate.contains(&format!(
            "String(\n                    {:?},\n                )",
            "e\u{301}"
        )));
        assert!(alternate.contains("occ: Integer(\n            2,\n        )"));
    }

    /// Every existing value kind remains distinct from both new native kinds.
    #[trace("TC-918", "FR-370-AC-3", "FR-370-AC-5")]
    #[test]
    fn native_mixed_kind_plans_refuse_in_both_orders() {
        use crate::outcome::CheckedInvariantCause;

        let key = NodeKey::fixture(9);
        let half = Rational::new(Integer::one(), Integer::from(2_i64)).expect("nonzero");
        let text_type =
            TextType::new(0, 10, crate::text::TextProfile::UnicodeScalars).expect("bounds");
        let text = admitted_text_for_test(
            &crate::text::TextPayload::from_utf8(b"hi").expect("UTF-8"),
            &text_type,
        );
        let others = vec![
            Value::Boolean(true),
            Value::Integer(Integer::one()),
            Value::Rational(half.clone()),
            Value::Decimal(Decimal::new(Integer::one(), 0)),
            Value::Float(IeeeValue::binary64(0x3ff0_0000_0000_0000)),
            Value::Quantity(Quantity::new(half, UnitId::declared(key.clone()))),
            Value::Text(text),
            Value::Enum(EnumMember::new(VariantId::fixture(3), 0)),
            Value::Population(PopulationId::fixture(4)),
            OptionValue::none(ValueType::option(ValueType::Boolean)),
            from_admitted_slots(key, vec![FieldValue::Absent].into_boxed_slice()),
            crate::collection::from_admitted(
                CollectionType::new(
                    crate::collection::CollectionKind::Set,
                    ValueType::Boolean,
                    None,
                ),
                vec![],
            ),
            Value::Reference(ObjectReference::new(
                crate::identity::UniverseId::fixture(5),
                EffectiveId::fixture(6),
                crate::identity::ObjectId::new("o-1").expect("non-empty"),
            )),
        ];
        let native = [uuid("00112233-4455-6677-8899-aabbccddeeff"), timestamp("1")];
        for left in &native {
            for right in native.iter().chain(others.iter()) {
                if core::mem::discriminant(left) == core::mem::discriminant(right) {
                    continue;
                }
                for (first, second) in [(left, right), (right, left)] {
                    assert_eq!(
                        crate::equality::plan_equality(first, second),
                        Err(Refusal::CheckedInvariant {
                            cause: CheckedInvariantCause::ValueKindMismatch,
                        })
                    );
                    assert_eq!(crate::key::compare_keys(first, second), None);
                }
            }
        }
    }

    /// Both native leaves use the same one-pair plan and charges as Boolean.
    #[trace("TC-918", "FR-370-AC-2", "FR-370-AC-5")]
    #[test]
    fn native_equality_uses_boolean_leaf_schedule() {
        let pairs = [
            (Value::Boolean(true), Value::Boolean(false)),
            (
                uuid("00000000-0000-0000-0000-000000000000"),
                uuid("ffffffff-ffff-ffff-ffff-ffffffffffff"),
            ),
            (timestamp("-1"), timestamp("1")),
        ];
        let mut baseline = None;
        for (left, right) in pairs {
            let plan = crate::equality::plan_equality(&left, &right).expect("same kind");
            assert_eq!(plan.pair_events(), &Integer::one());
            let mut meter = generous_meter();
            assert!(
                !crate::equality::planned_equality(&left, &right, &mut meter)
                    .completed()
                    .expect("charged comparison")
            );
            let charges = equality_counters(&meter);
            if let Some(expected) = baseline {
                assert_eq!(charges, expected);
            } else {
                baseline = Some(charges);
            }
        }
        let mut boolean_meter = generous_meter();
        assert!(
            crate::equality::planned_equality(
                &Value::Boolean(true),
                &Value::Boolean(true),
                &mut boolean_meter,
            )
            .completed()
            .expect("charged Boolean control")
        );
        let equal_boolean_charges = equality_counters(&boolean_meter);
        assert_eq!(equal_boolean_charges, (4, 1, 5, 1));
        for value in [uuid("00000000-0000-0000-0000-000000000000"), timestamp("0")] {
            let plan = crate::equality::plan_equality(&value, &value).expect("same kind");
            assert_eq!(plan.pair_events(), &Integer::one());
            let mut meter = generous_meter();
            assert!(
                crate::equality::planned_equality(&value, &value, &mut meter)
                    .completed()
                    .expect("charged comparison")
            );
            assert_eq!(equality_counters(&meter), equal_boolean_charges);
        }
    }

    /// Native keys order canonical ASCII payloads and set visiting order is stable.
    #[trace("TC-918", "FR-370-AC-4", "FR-370-AC-5")]
    #[test]
    fn native_keys_order_canonical_content_and_sets() {
        use core::cmp::Ordering;
        let pairs = [
            (timestamp("10"), timestamp("2")),
            (timestamp("-1"), timestamp("-2")),
            (
                uuid("00000000-0000-0000-0000-000000000000"),
                uuid("ffffffff-ffff-ffff-ffff-ffffffffffff"),
            ),
        ];
        for (left, right) in pairs {
            assert_eq!(
                crate::key::compare_keys(&left, &right),
                Some(Ordering::Less)
            );
            assert_eq!(
                crate::key::compare_keys(&right, &left),
                Some(Ordering::Greater)
            );
            assert_eq!(
                crate::key::compare_keys(&left, &left),
                Some(Ordering::Equal)
            );
        }
        let set_type = CollectionType::new(
            crate::collection::CollectionKind::Set,
            ValueType::Timestamp,
            None,
        );
        let first = crate::collection::form(
            &set_type,
            vec![timestamp("2"), timestamp("10")],
            &mut generous_meter(),
        )
        .completed()
        .expect("formed set");
        let reversed = crate::collection::form(
            &set_type,
            vec![timestamp("10"), timestamp("2")],
            &mut generous_meter(),
        )
        .completed()
        .expect("formed set");
        assert_eq!(
            crate::key::compare_keys(&first, &reversed),
            Some(Ordering::Equal)
        );
        let Value::Collection(set) = first else {
            panic!("set value")
        };
        let actual: Vec<_> = set
            .elements()
            .iter()
            .map(|value| match value {
                Value::Timestamp(value) => value.nanoseconds(),
                _ => panic!("Timestamp member"),
            })
            .collect();
        assert_eq!(actual, [10, 2]);
    }

    /// Existing admitted leaves and nested forms retain their equality and keys.
    #[trace("TC-918", "FR-370-AC-5")]
    #[test]
    fn existing_kind_controls_remain_admitted_and_keyed() {
        let text_type =
            TextType::new(0, 10, crate::text::TextProfile::UnicodeScalars).expect("bounds");
        let text = admitted_text_for_test(
            &crate::text::TextPayload::from_utf8(b"hi").expect("UTF-8"),
            &text_type,
        );
        let object_type = EffectiveId::fixture(6);
        let reference = ObjectReference::new(
            crate::identity::UniverseId::fixture(5),
            object_type.clone(),
            crate::identity::ObjectId::new("o-1").expect("non-empty"),
        );
        let option_type = ValueType::option(ValueType::Boolean);
        let set_type = CollectionType::new(
            crate::collection::CollectionKind::Set,
            ValueType::Boolean,
            None,
        );
        let controls = [
            (
                ValueType::Boolean,
                Value::Boolean(true),
                Integer::one(),
                (4, 1, 5, 1),
            ),
            (
                ValueType::Integer,
                Value::Integer(Integer::one()),
                Integer::one(),
                (4, 1, 5, 1),
            ),
            (
                ValueType::Text(text_type),
                Value::Text(text),
                Integer::one(),
                (4, 1, 5, 1),
            ),
            (
                ValueType::Reference(object_type),
                Value::Reference(reference),
                Integer::one(),
                (4, 1, 5, 1),
            ),
            (
                option_type.clone(),
                OptionValue::none(ValueType::Boolean),
                Integer::one(),
                (4, 1, 5, 1),
            ),
            (
                ValueType::collection(set_type.clone()),
                crate::collection::from_admitted(set_type, vec![Value::Boolean(true)]),
                Integer::from(2_i64),
                (5, 2, 8, 1),
            ),
        ];
        for (value_type, value, expected_occ, expected_charges) in controls {
            assert!(value_type.admits(&value));
            assert_eq!(value.occ(), expected_occ);
            assert_eq!(
                crate::key::compare_keys(&value, &value),
                Some(core::cmp::Ordering::Equal)
            );
            let mut meter = generous_meter();
            assert!(
                crate::equality::planned_equality(&value, &value, &mut meter)
                    .completed()
                    .expect("charged comparison")
            );
            assert_eq!(equality_counters(&meter), expected_charges);
        }
    }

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

    /// Admission count, maximum value occurrence size, work, and retained result units.
    fn equality_counters(meter: &Meter) -> (u64, u64, u64, u64) {
        (
            meter.admission_count(),
            meter.consumed(LimitKind::ValueOccurrences),
            meter.consumed(LimitKind::WorkUnits),
            meter.consumed(LimitKind::ResultUnits),
        )
    }

    /// Trace: FR-369-AC-2
    #[test]
    fn deferred_record_field_outside_its_type_reports_exact_cause() {
        let member = MemberId::fixture(1);
        let shape = [FieldDeclaration::new(
            member.clone(),
            "count",
            ValueType::Integer,
            Presence::Required,
        )];
        let fields = vec![(
            member.clone(),
            FieldExpression::Evaluate(Box::new(|_| Outcome::Completed(Value::Boolean(true)))),
        )];
        let outcome = evaluate_record(&shape, NodeKey::fixture(2), fields, &mut generous_meter())
            .expect("field shape is valid before deferred evaluation");
        assert!(matches!(
            outcome,
            Outcome::Refused(Refusal::CheckedInvariant {
                cause: CheckedInvariantCause::DeferredResultNotAdmitted,
            })
        ));
    }

    /// Trace: FR-369-AC-2
    #[test]
    fn deferred_tuple_position_outside_its_type_reports_exact_cause() {
        let positions: Vec<Deferred<'_>> =
            vec![Box::new(|_| Outcome::Completed(Value::Boolean(true)))];
        let outcome = evaluate_tuple(
            &[ValueType::Integer],
            NodeKey::fixture(2),
            positions,
            &mut generous_meter(),
        )
        .expect("arity is valid before deferred evaluation");
        assert!(matches!(
            outcome,
            Outcome::Refused(Refusal::CheckedInvariant {
                cause: CheckedInvariantCause::DeferredResultNotAdmitted,
            })
        ));
    }

    /// `ValueType::Boolean` admits only `Value::Boolean`, refusing
    /// a value of another kind.
    #[test]
    fn admits_checks_the_matching_variant_only() {
        assert!(ValueType::Boolean.admits(&Value::Boolean(true)));
        assert!(!ValueType::Boolean.admits(&Value::Integer(Integer::one())));
    }

    /// TC-297 (FR-089-AC-6): kernel `admits` refuses every population pair;
    /// the declared-maximum comparison is the caller layer's.
    #[trace("TC-297", "FR-089-AC-6")]
    #[test]
    fn admits_refuses_a_population_pair() {
        assert!(
            !ValueType::Population(Some(5)).admits(&Value::Population(PopulationId::fixture(1)))
        );
    }

    /// an `Enum` shape admits a `Value::Enum` of a variant it
    /// contains at the variant's own rank, and refuses one it does not
    /// contain.
    ///
    /// Also FR-088-AC-11: admission checks the whole `(VariantId, rank)` pair,
    /// not membership alone.
    #[trace("TC-409", "FR-088-AC-11")]
    #[test]
    fn enum_shape_admits_only_its_own_variants() {
        let in_shape = VariantId::new(NodeKey::fixture(1), "Case").unwrap();
        let out_of_shape = VariantId::new(NodeKey::fixture(2), "Case").unwrap();
        let shape = ValueType::Enum(EnumShape::new(false, [in_shape.clone()]));
        assert!(shape.admits(&Value::Enum(EnumMember::new(in_shape.clone(), 0))));
        assert!(!shape.admits(&Value::Enum(EnumMember::new(out_of_shape, 0))));
        assert!(!ValueType::Boolean.admits(&Value::Enum(EnumMember::new(in_shape, 0))));
    }

    /// A well-formed variant paired with the *wrong*
    /// rank is refused just as surely as an unknown variant -- admission
    /// checks the whole `(VariantId, rank)` pair against the shape's own
    /// ranked list, not membership alone.
    ///
    /// Also TC-409 step 3 (FR-088-AC-11): a value that pairs a known
    /// `VariantId` with the wrong rank is refused at admission.
    #[trace("TC-409", "FR-088-AC-11")]
    #[test]
    fn admits_refuses_a_known_variant_at_the_wrong_rank() {
        let first = VariantId::fixture(1);
        let second = VariantId::fixture(2);
        let shape = ValueType::Enum(EnumShape::new(true, [first.clone(), second.clone()]));
        assert!(shape.admits(&Value::Enum(EnumMember::new(first.clone(), 0))));
        assert!(shape.admits(&Value::Enum(EnumMember::new(second.clone(), 1))));
        assert!(!shape.admits(&Value::Enum(EnumMember::new(first, 1))));
        assert!(!shape.admits(&Value::Enum(EnumMember::new(second, 0))));
    }

    /// The shape's own rank lookup is exactly the variant's index in
    /// the canonical list the caller supplied, and an unranked (unknown)
    /// variant resolves to `None`, never a panic or a fabricated rank.
    ///
    /// Also TC-409 steps 1 and 2 (FR-088-AC-11): rank is the canonical-list
    /// position.
    #[trace("TC-409", "FR-088-AC-11")]
    #[test]
    fn enum_shape_rank_matches_canonical_position() {
        let a = VariantId::fixture(1);
        let b = VariantId::fixture(2);
        let c = VariantId::fixture(3);
        let shape = EnumShape::new(true, [a.clone(), b.clone()]);
        assert_eq!(shape.rank(&a), Some(0));
        assert_eq!(shape.rank(&b), Some(1));
        assert_eq!(shape.rank(&c), None);
        assert!(shape.is_ordered());
        assert_eq!(shape.variants().collect::<Vec<_>>(), [&a, &b]);
    }

    /// Form the kernel set of `members` over `shape` and return the visited
    /// variants' ranks, in visiting order.
    fn set_visiting_ranks(shape: &EnumShape, members: &[VariantId]) -> Vec<u32> {
        use crate::accounting::ScalarLimits;
        use crate::collection::{CollectionKind, CollectionType, form_collection};

        let mut meter = Meter::new(ScalarLimits {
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
        });
        let collection_type =
            CollectionType::new(CollectionKind::Set, ValueType::Enum(shape.clone()), None);
        let occurrences = members
            .iter()
            .map(|variant| {
                let rank = shape.rank(variant).expect("a variant of the shape");
                Value::Enum(EnumMember::new(variant.clone(), rank))
            })
            .collect();
        let value = form_collection(&collection_type, occurrences, &mut meter)
            .expect("every member is admitted")
            .completed()
            .expect("the set forms");
        let Value::Collection(set) = value else {
            panic!("a collection value");
        };
        set.elements()
            .iter()
            .map(|element| match element {
                Value::Enum(member) => member.rank(),
                other => panic!("an enum member, found {other:?}"),
            })
            .collect()
    }

    /// A set of an ordered enum's values visits them in declaration order,
    /// and a set of an unordered enum's values in its canonical (case
    /// identifier) order, whatever the structural order of the variants and whatever
    /// order they were formed in. Two shapes whose variants differ in
    /// identity but not in rank and order give the same ranks and the same
    /// visiting order.
    #[trace("TC-409", "FR-088-AC-11")]
    #[test]
    fn a_set_visits_enum_values_in_canonical_rank_order() {
        // Declared order `b`, `a`, `c`; structural names order `a`, `c`, `b`.
        let (a, b, c) = (
            VariantId::fixture(1),
            VariantId::fixture(3),
            VariantId::fixture(2),
        );
        let ordered = EnumShape::new(true, [b.clone(), a.clone(), c.clone()]);
        assert_eq!(
            [ordered.rank(&b), ordered.rank(&a), ordered.rank(&c)],
            [Some(0), Some(1), Some(2)]
        );
        assert_eq!(
            set_visiting_ranks(&ordered, &[c.clone(), a.clone(), b.clone()]),
            [0, 1, 2]
        );
        let visited: Vec<VariantId> = {
            let ranks = set_visiting_ranks(&ordered, &[c.clone(), a.clone(), b.clone()]);
            ranks
                .iter()
                .map(|rank| ordered.variants().nth(*rank as usize).unwrap().clone())
                .collect()
        };
        assert_eq!(visited, [b.clone(), a.clone(), c.clone()]);

        // Unordered: canonical list `a`, `b`, `c`.
        let unordered = EnumShape::new(false, [a.clone(), b.clone(), c.clone()]);
        assert_eq!(
            set_visiting_ranks(&unordered, &[c.clone(), b.clone(), a.clone()]),
            [0, 1, 2]
        );
        let visited: Vec<VariantId> =
            set_visiting_ranks(&unordered, &[c.clone(), b.clone(), a.clone()])
                .iter()
                .map(|rank| unordered.variants().nth(*rank as usize).unwrap().clone())
                .collect();
        assert_eq!(visited, [a, b, c]);

        // A second shape with other variant identities at the same positions.
        let (x, y, z) = (
            VariantId::fixture(9),
            VariantId::fixture(8),
            VariantId::fixture(7),
        );
        let renamed = EnumShape::new(true, [x.clone(), y.clone(), z.clone()]);
        assert_eq!(
            [renamed.rank(&x), renamed.rank(&y), renamed.rank(&z)],
            [Some(0), Some(1), Some(2)]
        );
        assert_eq!(set_visiting_ranks(&renamed, &[z, x, y]), [0, 1, 2]);
    }

    /// building a record with a missing required field is refused
    /// at that field, before any other field is inspected.
    #[trace("QSpec-TC-188", "QSpec-FR-143-AC-4")]
    #[test]
    fn record_refuses_a_missing_required_field() {
        let member = MemberId::fixture(2);
        let shape = vec![FieldDeclaration::new(
            member.clone(),
            "count",
            ValueType::Integer,
            Presence::Required,
        )];
        let err = record(&shape, NodeKey::fixture(1), vec![]).unwrap_err();
        assert_eq!(err.component, Component::Field(member));
        assert_eq!(err.cause, ConstructionCause::MissingField);
    }

    /// a tuple built with the declared position count and types
    /// completes, and `occ` counts the tuple itself plus its one integer
    /// position.
    #[test]
    fn tuple_of_declared_arity_and_types_completes() {
        let shape = vec![ValueType::Integer];
        let value = tuple(
            &shape,
            NodeKey::fixture(1),
            vec![Value::Integer(Integer::one())],
        )
        .unwrap();
        assert_eq!(value.occ(), Integer::one().add(&Integer::one()));
    }

    /// a tuple call with the wrong argument count is refused with
    /// the declared and supplied counts named.
    #[trace("QSpec-TC-188", "QSpec-FR-143-AC-4")]
    #[test]
    fn tuple_wrong_arity_names_both_counts() {
        let shape = vec![ValueType::Integer, ValueType::Boolean];
        let err = tuple(
            &shape,
            NodeKey::fixture(1),
            vec![Value::Integer(Integer::one())],
        )
        .unwrap_err();
        assert_eq!(
            err.cause,
            ConstructionCause::WrongArity {
                declared: 2,
                supplied: 1,
            }
        );
    }

    /// `fill_slots` fills a present field and, for an
    /// omitted optional field, `Absent`, both in declaration order
    /// regardless of supplied order (`fill_slots` was previously only
    /// exercised indirectly, through `record`'s missing-required-field
    /// refusal path).
    #[test]
    fn fill_slots_fills_present_and_absent_in_declaration_order() {
        let count = MemberId::fixture(1);
        let label = MemberId::fixture(2);
        let shape = vec![
            FieldDeclaration::new(
                count.clone(),
                "count",
                ValueType::Integer,
                Presence::Required,
            ),
            FieldDeclaration::new(
                label,
                "label",
                ValueType::Text(
                    TextType::new(0, 10, crate::text::TextProfile::UnicodeScalars).unwrap(),
                ),
                Presence::Optional,
            ),
        ];
        let slots = fill_slots(
            &shape,
            vec![(count, FieldValue::Present(Value::Integer(Integer::one())))],
        )
        .unwrap();
        assert!(matches!(slots[0], FieldValue::Present(Value::Integer(_))));
        assert!(matches!(slots[1], FieldValue::Absent));
    }

    /// `evaluate_record` runs a deferred field expression
    /// and completes with `composite.result-retain` charged (`evaluate_record`
    /// had no test before this; `record`/`tuple`'s tests exercise only the
    /// non-deferred constructors).
    #[test]
    fn evaluate_record_completes_from_a_deferred_field() {
        let count = MemberId::fixture(1);
        let shape = vec![FieldDeclaration::new(
            count.clone(),
            "count",
            ValueType::Integer,
            Presence::Required,
        )];
        let mut meter = generous_meter();
        let fields: Vec<(MemberId, FieldExpression<'_>)> = vec![(
            count,
            FieldExpression::Evaluate(Box::new(|_meter| {
                Outcome::Completed(Value::Integer(Integer::one()))
            })),
        )];
        let outcome = evaluate_record(&shape, NodeKey::fixture(2), fields, &mut meter)
            .expect("declared fields match");
        let value = outcome.completed().expect("charges available");
        assert_eq!(value.occ(), Integer::one().add(&Integer::one()));
    }

    /// Cursor record callbacks share one stream, preserve declaration order,
    /// and retain only after the callback and type check have completed.
    #[trace("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    #[test]
    fn cursor_record_runs_deferred_field_and_retains_once() {
        let member = MemberId::fixture(1);
        let shape = [FieldDeclaration::new(
            member.clone(),
            "flag",
            ValueType::Boolean,
            Presence::Required,
        )];
        let mut account = SelectedAccount::new(
            cursor_limits(u64::MAX, u64::MAX, u64::MAX),
            cursor_record_first_event(shape.len()),
        )
        .expect("valid cursor");
        let mut cursor = account.cursor();
        let mut requests = Vec::new();
        let mut before = |request| {
            requests.push(request);
            Ok::<(), Infallible>(())
        };
        let fields = vec![(
            member,
            CursorFieldExpression::Evaluate(Box::new(|_cursor, _before| {
                Ok(CursorValueOutcome::Completed(Value::Boolean(true)))
            })),
        )];
        let outcome = evaluate_record_v2_with_funding(
            &shape,
            NodeKey::fixture(2),
            fields,
            &mut cursor,
            |ordinal| cursor_descriptor(EventKind::Span, ordinal, None),
            &mut before,
        )
        .expect("cursor evaluation succeeds");
        let CursorValueOutcome::Completed(Value::Composite(value)) = outcome else {
            panic!("record callback should complete");
        };
        assert!(matches!(
            value.slots(),
            [FieldValue::Present(Value::Boolean(true))]
        ));
        assert_eq!(value.occ, Integer::from(2_u64));
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(2));
        let capacity_bytes =
            shape.len() * COMPOSITE_SLOT_CAPACITY_BYTES + COMPOSITE_HEADER_CAPACITY_BYTES;
        let capacity_blocks = if capacity_bytes > 512 {
            u64::try_from(capacity_bytes.div_ceil(512)).expect("block count fits")
        } else {
            0
        };
        let comparison_updates = shape[0]
            .member
            .comparison_work_bound()
            .expect("fixture bound fits")
            .checked_mul(6)
            .expect("fixture comparison envelope fits");
        let prepare_work = if comparison_updates > 256 || capacity_bytes > 512 {
            capacity_blocks.max(1)
                + u64::try_from(comparison_updates.div_ceil(256)).expect("block count fits")
        } else {
            0
        };
        assert_eq!(
            cursor.snapshot().consumed(LimitKind::WorkUnits),
            Some(prepare_work + 2)
        );
        assert_eq!(cursor.pending().stream_ordinal, prepare_work + 4);
        let native_slot_bytes = shape.len() * core::mem::size_of::<FieldValue>();
        assert_eq!(
            requests
                .iter()
                .filter(|request| {
                    matches!(request, crate::ValueFundingRequest::Reserve { bytes } if *bytes == native_slot_bytes)
                })
                .count(),
            2,
            "the two slot vectors each reserve one native slot per declaration"
        );
        let native_frame_bytes =
            core::mem::size_of::<crate::drop_queue::DropFrame<ValueChildren>>();
        let native_arc_bytes = value_arc_layout::<CompositeValue>()
            .expect("composite Arc layout is representable")
            .size();
        assert!(requests.iter().any(|request| {
            matches!(request, crate::ValueFundingRequest::Reserve { bytes } if *bytes == native_frame_bytes)
        }));
        assert!(requests.iter().any(|request| {
            matches!(request, crate::ValueFundingRequest::Reserve { bytes } if *bytes == native_arc_bytes)
        }));
        assert!(requests.iter().any(|request| matches!(
            request,
            crate::ValueFundingRequest::InitializePayload {
                retention: crate::ValueRetention::Temporary,
                ..
            }
        )));
    }

    /// Matching one supplied slot charges one structural visit regardless of
    /// how many declaration identities the streaming search compares.
    #[trace("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    #[test]
    fn cursor_record_counts_each_supplied_slot_once_at_the_boundary() {
        let shape = (0..8)
            .map(|index| {
                FieldDeclaration::new(
                    MemberId::fixture(index),
                    "optional",
                    ValueType::Boolean,
                    Presence::Optional,
                )
            })
            .collect::<Vec<_>>();
        let member = shape.last().expect("nonempty shape").member.clone();
        let mut account = SelectedAccount::new(
            cursor_limits(u64::MAX, u64::MAX, u64::MAX),
            cursor_record_first_event(shape.len()),
        )
        .expect("valid cursor");
        let mut cursor = account.cursor();
        let mut before = |_| Ok::<(), Infallible>(());
        let fields = vec![(
            member,
            CursorFieldExpression::Evaluate(Box::new(|_cursor, _before| {
                Ok(CursorValueOutcome::Completed(Value::Boolean(true)))
            })),
        )];
        let shape_bound = shape
            .iter()
            .map(|field| field.member.comparison_work_bound().expect("bound fits"))
            .sum::<usize>();
        let input_bound = shape
            .last()
            .unwrap()
            .member
            .comparison_work_bound()
            .unwrap();
        let updates = shape_bound * 3 + input_bound * (3 * shape.len());
        let capacity_bytes =
            shape.len() * COMPOSITE_SLOT_CAPACITY_BYTES + COMPOSITE_HEADER_CAPACITY_BYTES;
        let bulk = updates > 256 || capacity_bytes > 512;
        let capacity_blocks = if bulk {
            u64::try_from(capacity_bytes.div_ceil(512).max(1)).expect("block count fits")
        } else {
            0
        };
        let compute_blocks = if updates > 256 {
            u64::try_from(updates.div_ceil(256)).expect("block count fits")
        } else {
            0
        };

        evaluate_record_v2_with_funding(
            &shape,
            NodeKey::fixture(2),
            fields,
            &mut cursor,
            |ordinal| cursor_descriptor(EventKind::Span, ordinal, None),
            &mut before,
        )
        .expect("record succeeds");

        assert_eq!(
            cursor.snapshot().consumed(LimitKind::WorkUnits),
            Some(capacity_blocks + compute_blocks + 2)
        );
        assert_eq!(
            cursor.pending().stream_ordinal,
            4 + capacity_blocks + compute_blocks
        );
    }

    /// Result admission denies before the record allocates any retained slots,
    /// drop frame or Arc block; only temporary callback workspace precedes R.
    #[trace("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    #[test]
    fn cursor_record_result_denial_precedes_retained_allocations() {
        let member = MemberId::fixture(1);
        let shape = [FieldDeclaration::new(
            member.clone(),
            "flag",
            ValueType::Boolean,
            Presence::Required,
        )];
        let mut account = SelectedAccount::new(
            cursor_limits(u64::MAX, 1, u64::MAX),
            cursor_record_first_event(shape.len()),
        )
        .expect("valid cursor");
        let mut cursor = account.cursor();
        let mut requests = Vec::new();
        let mut before = |request| {
            requests.push(request);
            Ok::<(), Infallible>(())
        };
        let fields = vec![(
            member,
            CursorFieldExpression::Evaluate(Box::new(|_cursor, _before| {
                Ok(CursorValueOutcome::Completed(Value::Boolean(true)))
            })),
        )];
        let error = evaluate_record_v2_with_funding(
            &shape,
            NodeKey::fixture(2),
            fields,
            &mut cursor,
            |ordinal| cursor_descriptor(EventKind::Span, ordinal, None),
            &mut before,
        )
        .expect_err("R=2 exceeds the configured R=1");
        assert!(matches!(
            error,
            CursorEvaluationError::Admission(AdmissionResult::Denied(ref record))
                if record.denied.counter == Counter::Results
        ));
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
        assert!(!requests.iter().any(|request| matches!(
            request,
            crate::ValueFundingRequest::InitializePayload {
                retention: crate::ValueRetention::Kept,
                ..
            }
        )));
    }

    /// A required-field refusal copies its diagnostic member identity through
    /// caller funding instead of invoking the unmetered `Clone` implementation.
    #[trace("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    #[test]
    fn cursor_record_funds_required_field_refusal_identity() {
        let member = MemberId::fixture(1);
        let member_bytes = member.member().len();
        let shape = [FieldDeclaration::new(
            member,
            "required",
            ValueType::Boolean,
            Presence::Required,
        )];
        let mut account = SelectedAccount::new(
            cursor_limits(u64::MAX, u64::MAX, u64::MAX),
            cursor_record_first_event(shape.len()),
        )
        .expect("valid cursor");
        let mut cursor = account.cursor();
        let mut member_copy_requested = false;
        let mut before = |request| match request {
            crate::ValueFundingRequest::Reserve { bytes } if bytes == member_bytes => {
                member_copy_requested = true;
                Err("member copy denied")
            }
            _ => Ok(()),
        };

        assert!(matches!(
            evaluate_record_v2_with_funding(
                &shape,
                NodeKey::fixture(2),
                Vec::new(),
                &mut cursor,
                |ordinal| cursor_descriptor(EventKind::Span, ordinal, None),
                &mut before,
            ),
            Err(CursorEvaluationError::Funding("member copy denied"))
        ));
        assert!(member_copy_requested);
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
    }

    /// Long diagnostic names are copied in at most 256-byte funding slices;
    /// cancellation after the first slice is observed before the next.
    #[trace("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    #[test]
    fn cursor_record_required_identity_copy_polls_between_slices() {
        let member = MemberId::new(
            MemberOwner::Node(NodeKey::fixture(0)),
            alloc::format!("{}", "x".repeat(600)),
        )
        .unwrap();
        let shape = [FieldDeclaration::new(
            member,
            "required",
            ValueType::Boolean,
            Presence::Required,
        )];
        let cancel = crate::Cancel::new();
        let mut account = SelectedAccount::new(
            cursor_limits(u64::MAX, u64::MAX, u64::MAX),
            cursor_record_first_event(shape.len()),
        )
        .unwrap()
        .with_cancel(cancel.clone());
        let mut cursor = account.cursor();
        let chunks = RefCell::new(Vec::new());
        let mut before = |request| {
            if let crate::ValueFundingRequest::Work { units } = request {
                chunks.borrow_mut().push(units);
                if units == 256 {
                    cancel.cancel(crate::CancelCause::Deadline);
                }
            }
            Ok::<(), Infallible>(())
        };

        let error = evaluate_record_v2_with_funding(
            &shape,
            NodeKey::fixture(2),
            Vec::new(),
            &mut cursor,
            |ordinal| cursor_descriptor(EventKind::Span, ordinal, None),
            &mut before,
        )
        .expect_err("cancellation stops the required-name copy between slices");
        assert!(matches!(
            error,
            CursorEvaluationError::Preflight(PreflightStop::Cancelled(_))
        ));
        assert_eq!(chunks.borrow().iter().filter(|&&units| units == 256).count(), 1);
    }

    /// Missing-field refusal preflights identity capacity and work when there
    /// are no supplied fields, before copying the diagnostic identity.
    #[trace("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    #[test]
    fn cursor_record_missing_required_identity_capacity_is_preflighted() {
        let mut owner = EffectiveId::new(
            None,
            crate::identity::OriginalDeclarationKey::new("pkg", "root"),
        );
        for index in 0..8 {
            owner = EffectiveId::new(
                Some(owner),
                crate::identity::OriginalDeclarationKey::new(
                    "package",
                    alloc::format!("Node{index}"),
                ),
            );
        }
        let member = MemberId::new(MemberOwner::Effective(owner), "missing").unwrap();
        let shape = [FieldDeclaration::new(
            member,
            "missing",
            ValueType::Boolean,
            Presence::Required,
        )];
        let mut account = SelectedAccount::new(
            cursor_limits(2, u64::MAX, u64::MAX),
            cursor_record_first_event(0),
        )
        .expect("valid cursor");
        let mut cursor = account.cursor();
        let reserves = core::cell::RefCell::new(Vec::new());
        let mut before = |request| {
            if let crate::ValueFundingRequest::Reserve { bytes } = request {
                reserves.borrow_mut().push(bytes);
            }
            Ok::<(), Infallible>(())
        };

        let error = evaluate_record_v2_with_funding(
            &shape,
            NodeKey::fixture(2),
            Vec::new(),
            &mut cursor,
            |ordinal| cursor_descriptor(EventKind::Span, ordinal, None),
            &mut before,
        )
        .expect_err("diagnostic identity needs a third capacity block");
        assert!(matches!(
            error,
            CursorEvaluationError::Admission(AdmissionResult::Denied(record))
                if record.event.kind == EventKind::BulkCapacity(BulkPhase::CompositeCapacity)
                    && record.event.phase_block == Some(2)
        ));
        assert!(reserves.borrow().is_empty(), "identity copy did not start");
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(2));

        let member = shape[0].member.clone();
        let copy_capacity = member_copy_capacity_bound(&member).expect("copy capacity fits");
        let comparison_bound = member
            .comparison_work_bound()
            .expect("copy work bound fits");
        let combined_capacity =
            COMPOSITE_SLOT_CAPACITY_BYTES + COMPOSITE_HEADER_CAPACITY_BYTES + copy_capacity;
        let capacity_blocks = combined_capacity.div_ceil(512);
        let compute_blocks = (comparison_bound * 7).div_ceil(256);
        let mut account = SelectedAccount::new(
            cursor_limits(u64::MAX, u64::MAX, u64::MAX),
            cursor_record_first_event(1),
        )
        .expect("valid cursor");
        let mut cursor = account.cursor();
        let null_fields = vec![(member, CursorFieldExpression::Null)];
        let null_reserves = core::cell::RefCell::new(Vec::new());
        let mut before = |request| {
            if let crate::ValueFundingRequest::Reserve { bytes } = request {
                null_reserves.borrow_mut().push(bytes);
            }
            Ok::<(), Infallible>(())
        };
        let error = evaluate_record_v2_with_funding(
            &shape,
            NodeKey::fixture(2),
            null_fields,
            &mut cursor,
            |ordinal| cursor_descriptor(EventKind::Span, ordinal, None),
            &mut before,
        )
        .expect_err("required null remains a construction refusal");
        assert!(matches!(
            error,
            CursorEvaluationError::Construction(ConstructionRefusal {
                cause: ConstructionCause::NullForRequiredField,
                ..
            })
        ));
        assert_eq!(
            cursor.snapshot().consumed(LimitKind::WorkUnits),
            Some(u64::try_from(capacity_blocks + compute_blocks + 1).unwrap())
        );
        assert!(
            !null_reserves.borrow().is_empty(),
            "null diagnostic was funded"
        );
    }

    /// A wide shape pregrants all top-level capacity blocks before asking the
    /// native allocator for temporary slots or invoking a callback.
    #[trace("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    #[test]
    fn cursor_record_capacity_denial_precedes_workspace_allocation() {
        let shape = (0..32)
            .map(|index| {
                FieldDeclaration::new(
                    MemberId::fixture(index),
                    "optional",
                    ValueType::Boolean,
                    Presence::Optional,
                )
            })
            .collect::<Vec<_>>();
        let mut account = SelectedAccount::new(
            cursor_limits(0, u64::MAX, u64::MAX),
            cursor_descriptor(
                EventKind::BulkCapacity(BulkPhase::CompositeCapacity),
                0,
                Some(0),
            ),
        )
        .expect("valid cursor");
        let mut cursor = account.cursor();
        let mut requests = Vec::new();
        let mut before = |request| {
            requests.push(request);
            Ok::<(), Infallible>(())
        };
        let error = evaluate_record_v2_with_funding(
            &shape,
            NodeKey::fixture(2),
            Vec::new(),
            &mut cursor,
            |ordinal| cursor_descriptor(EventKind::Span, ordinal, None),
            &mut before,
        )
        .expect_err("the first capacity grant is denied");
        assert!(matches!(
            error,
            CursorEvaluationError::Admission(AdmissionResult::Denied(record))
                if record.event.kind == EventKind::BulkCapacity(BulkPhase::CompositeCapacity)
                    && record.event.phase_block == Some(0)
        ));
        assert!(
            requests.is_empty(),
            "allocation requests follow all capacity grants"
        );
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));
    }

    /// Callback stops preserve declaration order and prevent every later
    /// callback and the final result-retention grant.
    #[trace("FR-418-AC-2", "FR-418-AC-9")]
    #[test]
    fn cursor_record_stops_before_later_field_callbacks() {
        let first = MemberId::fixture(1);
        let second = MemberId::fixture(2);
        let shape = [
            FieldDeclaration::new(
                first.clone(),
                "first",
                ValueType::Boolean,
                Presence::Required,
            ),
            FieldDeclaration::new(
                second.clone(),
                "second",
                ValueType::Boolean,
                Presence::Required,
            ),
        ];
        let later_called = core::cell::Cell::new(false);
        let mut account = SelectedAccount::new(
            cursor_limits(u64::MAX, u64::MAX, u64::MAX),
            cursor_record_first_event(shape.len()),
        )
        .expect("valid cursor");
        let mut cursor = account.cursor();
        let mut before = |_| Ok::<(), Infallible>(());
        let fields = vec![
            (
                second,
                CursorFieldExpression::Evaluate(Box::new(|_cursor, _before| {
                    later_called.set(true);
                    Ok(CursorValueOutcome::Completed(Value::Boolean(true)))
                })),
            ),
            (
                first,
                CursorFieldExpression::Evaluate(Box::new(|_cursor, _before| {
                    Ok(CursorValueOutcome::Undefined(Undefined::DivisionByZero))
                })),
            ),
        ];
        let outcome = evaluate_record_v2_with_funding(
            &shape,
            NodeKey::fixture(2),
            fields,
            &mut cursor,
            |ordinal| cursor_descriptor(EventKind::Span, ordinal, None),
            &mut before,
        )
        .expect("undefined is an evaluation outcome");
        assert!(matches!(
            outcome,
            CursorValueOutcome::Undefined(Undefined::DivisionByZero)
        ));
        assert!(!later_called.get());
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
    }

    /// A map result's stored occurrence count bounds the task vector before
    /// allocation; capacity blocks precede one CollectionVisit per
    /// popped value or map-entry task.
    #[trace("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    #[test]
    fn cursor_record_admits_map_tasks_with_bounded_workspace() {
        let member = MemberId::fixture(1);
        let map_type =
            MapType::new(ValueType::String, ValueType::Boolean, None).expect("leaf map key type");
        let entries = (0..10)
            .map(|index| {
                (
                    Value::String(alloc::format!("key-{index}")),
                    Value::Boolean(true),
                )
            })
            .collect::<Vec<_>>();
        let map = crate::collection::from_admitted_map(map_type.clone(), entries)
            .expect("valid map value");
        let occurrences = map.stored_occurrences().expect("small occurrence count");
        let shape = [FieldDeclaration::new(
            member.clone(),
            "map",
            ValueType::map(map_type),
            Presence::Required,
        )];
        let mut account = SelectedAccount::new(
            cursor_limits(u64::MAX, u64::MAX, u64::MAX),
            cursor_record_first_event(shape.len()),
        )
        .expect("valid cursor");
        let mut cursor = account.cursor();
        let native_work = core::cell::Cell::new(0_u64);
        let native_reserves = core::cell::RefCell::new(Vec::new());
        let native_initializations = core::cell::RefCell::new(Vec::new());
        let mut before = |request| {
            match request {
                crate::ValueFundingRequest::Work { .. } => {
                    native_work.set(native_work.get() + 1);
                }
                crate::ValueFundingRequest::Reserve { bytes } => {
                    native_reserves.borrow_mut().push(bytes);
                }
                crate::ValueFundingRequest::InitializePayload {
                    initialized_bytes, ..
                } => native_initializations.borrow_mut().push(initialized_bytes),
                _ => {}
            }
            Ok::<(), Infallible>(())
        };
        let fields = vec![(
            member,
            CursorFieldExpression::Evaluate(Box::new(move |_cursor, _before| {
                Ok(CursorValueOutcome::Completed(map))
            })),
        )];
        let task_capacity = usize::try_from(occurrences * 2).expect("task count fits");
        let task_bytes = task_capacity * VALUE_ADMISSION_TASK_CAPACITY_BYTES;
        let native_task_bytes = task_capacity * core::mem::size_of::<ValueAdmissionTask<'_>>();
        let capacity_blocks =
            u64::try_from(task_bytes.div_ceil(512)).expect("capacity block count fits");
        let task_visits = occurrences * 2;
        let top_capacity_bytes =
            shape.len() * COMPOSITE_SLOT_CAPACITY_BYTES + COMPOSITE_HEADER_CAPACITY_BYTES;
        let top_capacity_blocks = if top_capacity_bytes > 512 {
            u64::try_from(top_capacity_bytes.div_ceil(512)).expect("block count fits")
        } else {
            0
        };
        let shape_bound = shape[0]
            .member
            .comparison_work_bound()
            .expect("fixture bound is representable");
        let input_bound = fields[0]
            .0
            .comparison_work_bound()
            .expect("fixture bound is representable");
        let comparison_updates = shape_bound * 3 + input_bound * 3;
        let bulk_prepare = comparison_updates > 256 || top_capacity_bytes > 512;
        let expected_prepare_work = if bulk_prepare {
            u64::from(top_capacity_blocks.max(1))
                + u64::try_from(comparison_updates.div_ceil(256)).expect("block count fits")
        } else {
            0
        };
        // The map's key and value type chains are preflighted in one summed
        // envelope, so their former separate visit grants are gone.
        let expected_work = expected_prepare_work + 1 + task_visits + capacity_blocks;
        let outcome = evaluate_record_v2_with_funding(
            &shape,
            NodeKey::fixture(2),
            fields,
            &mut cursor,
            |ordinal| cursor_descriptor(EventKind::Span, ordinal, None),
            &mut before,
        )
        .expect("map task walk is admitted");
        assert!(matches!(
            outcome,
            CursorValueOutcome::Completed(Value::Composite(_))
        ));
        assert_eq!(
            cursor.snapshot().consumed(LimitKind::WorkUnits),
            Some(expected_work)
        );
        assert!(native_work.get() > 0, "type and identity work is funded");
        assert!(native_reserves.borrow().contains(&native_task_bytes));
        assert!(native_task_bytes <= task_bytes);
        let native_slot_bytes = shape.len() * core::mem::size_of::<FieldValue>();
        assert!(native_slot_bytes <= shape.len() * COMPOSITE_SLOT_CAPACITY_BYTES / 2);
        assert!(
            native_reserves
                .borrow()
                .iter()
                .filter(|&&bytes| bytes == native_slot_bytes)
                .count()
                >= 2,
            "both actual slot-buffer reserve requests fit the canonical slot envelope"
        );
        assert!(native_initializations.borrow().contains(&native_slot_bytes));
        assert!(native_initializations.borrow().contains(&native_task_bytes));
        let native_header_bytes = value_arc_layout::<CompositeValue>()
            .expect("composite Arc layout fits")
            .size()
            + core::mem::size_of::<crate::drop_queue::DropFrame<ValueChildren>>();
        assert!(native_header_bytes <= COMPOSITE_HEADER_CAPACITY_BYTES);
        let native_arc_bytes = value_arc_layout::<CompositeValue>()
            .expect("composite Arc layout fits")
            .size();
        let native_drop_frame_bytes =
            core::mem::size_of::<crate::drop_queue::DropFrame<ValueChildren>>();
        assert!(native_reserves.borrow().contains(&native_arc_bytes));
        assert!(native_reserves.borrow().contains(&native_drop_frame_bytes));
        assert!(
            native_initializations
                .borrow()
                .contains(&native_drop_frame_bytes)
        );
        assert!(
            native_initializations
                .borrow()
                .iter()
                .all(|&bytes| bytes == native_slot_bytes
                    || bytes == native_task_bytes
                    || bytes == native_drop_frame_bytes
                    || bytes <= VALUE_ADMISSION_TASK_CAPACITY_BYTES),
            "each initialization request fits the canonical slot, task or header bound"
        );
        assert_eq!(
            cursor.snapshot().consumed(LimitKind::ResultUnits),
            Some(occurrences + 1)
        );
    }

    /// A map key's type bounds join its values chain before bulk selection.
    /// The key's enum census alone crosses the 256-update boundary.
    #[trace("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    #[test]
    fn map_key_type_work_selects_bulk_from_the_summed_envelope() {
        let variants = (0..160)
            .map(|index| {
                let declaration = NodeKey::new(
                    "map-key",
                    alloc::vec![crate::PathSegment::Text(format!("v{index:03}"))],
                    0,
                )
                .expect("declaration key");
                VariantId::new(declaration, "Case").expect("variant")
            })
            .collect::<Vec<_>>();
        let key_type = ValueType::Enum(EnumShape::new(false, variants));
        let map_type = MapType::new(key_type, ValueType::Boolean, None).expect("leaf map key");
        let left = ValueType::Map(Arc::new(map_type.clone()));
        let right = ValueType::Map(Arc::new(map_type));
        let mut account = SelectedAccount::new(
            cursor_limits(0, u64::MAX, u64::MAX),
            cursor_descriptor(EventKind::Span, 0, None),
        )
        .expect("test account");
        let mut cursor = account.cursor();
        let shared = RefCell::new(&mut cursor);
        let mut next_capacity_block = 0;
        let mut next_prepare_block = 0;
        let result: Result<(), CursorEvaluationError<Infallible>> = preflight_type_node(
            &left,
            Some(&right),
            None,
            &shared,
            &mut |ordinal| cursor_descriptor(EventKind::Span, ordinal, None),
            &mut next_capacity_block,
            &mut next_prepare_block,
        );

        let record = match result {
            Err(CursorEvaluationError::Preflight(PreflightStop::Denied(record)))
            | Err(CursorEvaluationError::Admission(AdmissionResult::Denied(record))) => record,
            other => panic!(
                "the key-only envelope must select a denied bulk compute grant: {other:?}"
            ),
        };
        assert_eq!(
            record.event.kind,
            EventKind::BulkCompute(BulkPhase::CompositePrepare)
        );
        assert_eq!(record.event.phase_block, Some(0));
        assert_eq!(record.denied.counter, Counter::Work);
    }

    /// Compute-driven census bulk still prepays the known 320-byte header
    /// capacity as block zero, even though that capacity alone is ordinary.
    #[trace("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    #[test]
    fn cursor_record_census_bulk_pregrants_capacity_before_compute() {
        let fields = (0..257)
            .map(|index| {
                (
                    MemberId::fixture(u8::try_from(index % 256).unwrap()),
                    CursorFieldExpression::Null,
                )
            })
            .collect();
        let mut account = SelectedAccount::new(
            cursor_limits(0, u64::MAX, u64::MAX),
            cursor_record_first_event(0),
        )
        .unwrap();
        let mut cursor = account.cursor();
        let mut before = |_| Ok::<(), Infallible>(());
        let error = evaluate_record_v2_with_funding(
            &[],
            NodeKey::fixture(2),
            fields,
            &mut cursor,
            |ordinal| cursor_descriptor(EventKind::Span, ordinal, None),
            &mut before,
        )
        .expect_err("compute bulk must first request its capacity block");
        assert!(matches!(
            error,
            CursorEvaluationError::Admission(AdmissionResult::Denied(ref record))
                if record.event.kind == EventKind::BulkCapacity(BulkPhase::CompositeCapacity)
                    && record.event.phase_block == Some(0)
        ));
    }

    /// A non-Sequence marker census is gated by occurrence size before any
    /// element is inspected.
    #[trace("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    #[test]
    fn cursor_record_collection_marker_census_size_gate_precedes_scan() {
        let collection_type = CollectionType::new(
            crate::collection::CollectionKind::Set,
            ValueType::Boolean,
            None,
        );
        let elements = (0..257)
            .map(|index| {
                if index == 256 {
                    Value::UnavailableSequenceOccurrence
                } else {
                    Value::Boolean(true)
                }
            })
            .collect();
        let value = crate::collection::from_admitted(collection_type.clone(), elements);
        let member = MemberId::fixture(1);
        let shape = [FieldDeclaration::new(
            member.clone(),
            "set",
            ValueType::collection(collection_type),
            Presence::Required,
        )];
        let mut limits = cursor_limits(u64::MAX, u64::MAX, u64::MAX);
        limits.value_occurrences = 256;
        let mut account = SelectedAccount::new(limits, cursor_record_first_event(1)).unwrap();
        let mut cursor = account.cursor();
        let mut before = |_| Ok::<(), Infallible>(());
        let fields = vec![(
            member,
            CursorFieldExpression::Evaluate(Box::new(move |_cursor, _before| {
                Ok(CursorValueOutcome::Completed(value))
            })),
        )];

        let error = evaluate_record_v2_with_funding(
            &shape,
            NodeKey::fixture(2),
            fields,
            &mut cursor,
            |ordinal| cursor_descriptor(EventKind::Span, ordinal, None),
            &mut before,
        )
        .expect_err("the 257-slot collection census exceeds the size limit");
        assert!(matches!(
            error,
            CursorEvaluationError::Preflight(PreflightStop::Denied(ref record))
                if record.event.kind == EventKind::ScalarSize
        ), "unexpected Decimal membership stop: {error:?}");
    }

    /// Empty maps still compare every node in the nested declared value type.
    /// Each node gets one CollectionVisit, and denial at the leaf stops before
    /// an entry task or result retention can occur.
    #[trace("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    #[test]
    fn cursor_record_visits_empty_map_nested_type_nodes_in_order() {
        let member = MemberId::fixture(1);
        let deep_value_type = ValueType::option(ValueType::option(ValueType::Boolean));
        let map_type =
            MapType::new(ValueType::String, deep_value_type, None).expect("leaf map key type");
        let map = crate::collection::from_admitted_map(map_type.clone(), Vec::new())
            .expect("empty map value");
        let shape = [FieldDeclaration::new(
            member.clone(),
            "map",
            ValueType::map(map_type),
            Presence::Required,
        )];
        let mut account = SelectedAccount::new(
            cursor_limits(
                cursor_one_field_prepare_work(&member) + 5,
                u64::MAX,
                u64::MAX,
            ),
            cursor_record_first_event(shape.len()),
        )
        .expect("valid cursor");
        let mut cursor = account.cursor();
        let mut before = |_| Ok::<(), Infallible>(());
        let fields = vec![(
            member,
            CursorFieldExpression::Evaluate(Box::new(move |_cursor, _before| {
                Ok(CursorValueOutcome::Completed(map))
            })),
        )];

        let error = evaluate_record_v2_with_funding(
            &shape,
            NodeKey::fixture(2),
            fields,
            &mut cursor,
            |ordinal| cursor_descriptor(EventKind::Span, ordinal, None),
            &mut before,
        )
        .expect_err("the sixth structural visit is denied");
        assert!(
            matches!(
                error,
                CursorEvaluationError::Admission(AdmissionResult::Denied(ref record))
                    if record.event.kind == EventKind::CollectionVisit
            ),
            "denial should be the next nested type visit: {error:?}"
        );
        assert_eq!(
            cursor.snapshot().consumed(LimitKind::WorkUnits),
            Some(cursor_one_field_prepare_work(&shape[0].member) + 5)
        );
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
    }

    /// A compute-triggered preparation plan grants canonical capacity first,
    /// even when its total capacity is below one 512-byte block.
    #[trace("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    #[test]
    fn cursor_record_identity_bulk_pregrants_small_capacity_before_compute() {
        let owner = NodeKey::try_new(
            alloc::string::String::from("pkg"),
            (0..5)
                .map(|index| crate::PathSegment::Text(alloc::format!("segment-{index}")))
                .collect(),
            0,
        )
        .expect("valid nested-path owner");
        let member =
            MemberId::new(crate::MemberOwner::Node(owner), "field").expect("nonempty field name");
        assert!(member.comparison_work_bound().expect("bound fits") * 6 > 256);
        let shape = [FieldDeclaration::new(
            member.clone(),
            "field",
            ValueType::Boolean,
            Presence::Required,
        )];
        let callback_called = core::cell::Cell::new(false);
        let mut account = SelectedAccount::new(
            cursor_limits(0, u64::MAX, u64::MAX),
            cursor_record_first_event(shape.len()),
        )
        .expect("valid cursor");
        let mut cursor = account.cursor();
        let mut before = |_| Ok::<(), Infallible>(());
        let fields = vec![(
            member,
            CursorFieldExpression::Evaluate(Box::new(|_cursor, _before| {
                callback_called.set(true);
                Ok(CursorValueOutcome::Completed(Value::Boolean(true)))
            })),
        )];

        let error = evaluate_record_v2_with_funding(
            &shape,
            NodeKey::fixture(2),
            fields,
            &mut cursor,
            |ordinal| cursor_descriptor(EventKind::Span, ordinal, None),
            &mut before,
        )
        .expect_err("compute threshold makes capacity the first bulk grant");
        assert!(matches!(
            error,
            CursorEvaluationError::Admission(AdmissionResult::Denied(record))
                if record.event.kind == EventKind::BulkCapacity(BulkPhase::CompositeCapacity)
                    && record.event.phase_block == Some(0)
        ));
        assert!(!callback_called.get());
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));
    }

    /// Numeric domain endpoints are size-gated before their structural visit
    /// or any funded limb comparison.
    #[trace("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    #[test]
    fn cursor_record_numeric_type_endpoint_size_gate_precedes_visit() {
        let endpoint = Integer::from_big(num_bigint::BigInt::from(1_u8) << 4096_u32);
        let bits = endpoint.magnitude_bits();
        let interval = IntegerInterval::new(endpoint.clone(), endpoint).unwrap();
        let map_type = MapType::new(ValueType::Int(interval), ValueType::Boolean, None).unwrap();
        let map = crate::collection::from_admitted_map(map_type.clone(), Vec::new()).unwrap();
        let member = MemberId::fixture(1);
        let shape = [FieldDeclaration::new(
            member.clone(),
            "map",
            ValueType::map(map_type),
            Presence::Required,
        )];
        let mut limits = cursor_limits(u64::MAX, u64::MAX, u64::MAX);
        limits.integer_bits = bits - 1;
        let mut account = SelectedAccount::new(limits, cursor_record_first_event(1)).unwrap();
        let mut cursor = account.cursor();
        let mut before = |_| Ok::<(), Infallible>(());
        let fields = vec![(
            member,
            CursorFieldExpression::Evaluate(Box::new(move |_cursor, _before| {
                Ok(CursorValueOutcome::Completed(map))
            })),
        )];

        let error = evaluate_record_v2_with_funding(
            &shape,
            NodeKey::fixture(2),
            fields,
            &mut cursor,
            |ordinal| cursor_descriptor(EventKind::Span, ordinal, None),
            &mut before,
        )
        .expect_err("one-short integer endpoint size gate denies");
        assert!(matches!(
            &error,
            CursorEvaluationError::Preflight(PreflightStop::Denied(record))
                if record.event.kind == EventKind::ScalarSize
        ), "unexpected Decimal membership stop: {error:?}");
        assert_eq!(
            cursor.snapshot().consumed(LimitKind::WorkUnits),
            Some(cursor_one_field_prepare_work(&shape[0].member) + 3)
        );
    }

    /// A returned integer's own width participates in the domain membership
    /// preflight even when the declared interval endpoints are small.
    #[trace("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    #[test]
    fn cursor_record_large_integer_value_size_gate_precedes_leaf_visit() {
        let integer = Integer::from_big(num_bigint::BigInt::from(1_u8) << 4096_u32);
        let bits = integer.magnitude_bits();
        let interval = IntegerInterval::new(Integer::from(0_i64), Integer::from(1_i64)).unwrap();
        let member = MemberId::fixture(1);
        let shape = [FieldDeclaration::new(
            member.clone(),
            "bounded",
            ValueType::Int(interval),
            Presence::Required,
        )];
        let mut limits = cursor_limits(u64::MAX, u64::MAX, u64::MAX);
        limits.integer_bits = bits - 1;
        let mut account = SelectedAccount::new(limits, cursor_record_first_event(1)).unwrap();
        let mut cursor = account.cursor();
        let mut before = |_| Ok::<(), Infallible>(());
        let fields = vec![(
            member.clone(),
            CursorFieldExpression::Evaluate(Box::new(move |_cursor, _before| {
                Ok(CursorValueOutcome::Completed(Value::Integer(integer)))
            })),
        )];

        let error = evaluate_record_v2_with_funding(
            &shape,
            NodeKey::fixture(2),
            fields,
            &mut cursor,
            |ordinal| cursor_descriptor(EventKind::Span, ordinal, None),
            &mut before,
        )
        .expect_err("returned value's one-short IntegerBits S gate denies");
        assert!(matches!(
            error,
            CursorEvaluationError::Preflight(PreflightStop::Denied(record))
                if record.event.kind == EventKind::ScalarSize
        ));
        assert_eq!(cursor.snapshot().consumed(LimitKind::IntegerBits), Some(0));
    }

    #[trace("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    #[test]
    fn cursor_record_decimal_membership_uses_decimal_cursor_size_gate() {
        let decimal = Decimal::new(Integer::from(123_i64), 0);
        let decimal_type = DecimalType::new(
            Integer::from(0_i64),
            Integer::from(200_i64),
            0,
            0,
            crate::RoundingMode::Exact,
        )
        .unwrap();
        let member = MemberId::fixture(1);
        let shape = [FieldDeclaration::new(
            member.clone(),
            "decimal",
            ValueType::Decimal(decimal_type),
            Presence::Required,
        )];
        let mut limits = cursor_limits(u64::MAX, u64::MAX, u64::MAX);
        limits.decimal_digits = 2;
        let mut account = SelectedAccount::new(limits, cursor_record_first_event(1)).unwrap();
        let mut cursor = account.cursor();
        let mut before = |_| Ok::<(), Infallible>(());
        let fields = vec![(
            member,
            CursorFieldExpression::Evaluate(Box::new(move |_cursor, _before| {
                Ok(CursorValueOutcome::Completed(Value::Decimal(decimal)))
            })),
        )];

        let error = evaluate_record_v2_with_funding(
            &shape,
            NodeKey::fixture(2),
            fields,
            &mut cursor,
            |ordinal| cursor_descriptor(EventKind::Span, ordinal, None),
            &mut before,
        )
        .expect_err("the Decimal cursor digit-size gate rejects a three-digit value");
        assert!(matches!(
            &error,
            CursorEvaluationError::Preflight(PreflightStop::Denied(record))
                if record.event.kind == EventKind::ScalarSize
        ), "unexpected Decimal membership stop: {error:?}");
    }

    #[trace("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    #[test]
    fn cursor_record_decimal_nested_integer_stop_keeps_denial_evidence() {
        let mut account = SelectedAccount::new(
            cursor_limits(0, u64::MAX, u64::MAX),
            cursor_record_first_event(1),
        )
        .unwrap();
        let mut cursor = account.cursor();
        let shared = RefCell::new(&mut cursor);
        let mut pending = |ordinal| cursor_descriptor(EventKind::Span, ordinal, None);
        let stopped = cursor_grant::<Infallible>(
            &mut shared.borrow_mut(),
            &mut pending,
            EventKind::BulkCompute(BulkPhase::CompositePrepare),
            Some(0),
            1,
            0,
            Vec::new(),
        )
        .expect_err("zero Work denies the nested integer operation");
        let CursorEvaluationError::Admission(stop) = stopped else {
            panic!("unexpected source stop: {stopped:?}");
        };

        let mapped = map_decimal_membership_error::<Infallible>(
            crate::decimal::DecimalV2Error::IntegerPower(
                crate::IntegerPowV2Error::Admission(stop.clone()),
            ),
            &shared,
        );
        assert_eq!(mapped, CursorEvaluationError::Admission(stop));

        let physical = map_decimal_membership_error::<Infallible>(
            crate::decimal::DecimalV2Error::IntegerPower(crate::IntegerPowV2Error::Kernel(
                crate::integer::IntegerReserveError::Allocation { requested: 4096 },
            )),
            &shared,
        );
        assert_eq!(
            physical,
            CursorEvaluationError::Physical(crate::ValueFundingError::Allocation {
                requested: 4096
            })
        );
    }

    /// Bounded quantity value checks use the provider's Rational order phases;
    /// a one-short first phase stops before an unretained cross product runs.
    #[trace("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    #[test]
    fn cursor_record_bounded_quantity_order_one_short_stops_at_rational_phase() {
        let unit = UnitId::declared(NodeKey::fixture(3));
        let min = Quantity::new(Rational::from_integer(Integer::from(0_i64)), unit.clone());
        let max = Quantity::new(Rational::from_integer(Integer::from(1_i64)), unit.clone());
        let bounded = ValueType::bounded_quantity(
            BoundedQuantityType::new(unit.clone(), Some(min.clone()), Some(max.clone())).unwrap(),
        );
        let magnitude = Rational::from_integer(Integer::from_big(
            num_bigint::BigInt::from(1_u8) << 4096_u32,
        ));
        let returned = Value::Quantity(Quantity::new(magnitude.clone(), unit.clone()));
        let member = MemberId::fixture(1);
        let top_capacity = COMPOSITE_SLOT_CAPACITY_BYTES
            .checked_add(COMPOSITE_HEADER_CAPACITY_BYTES)
            .and_then(|bytes| bytes.checked_add(member_copy_capacity_bound(&member)?))
            .expect("record capacity bound fits");
        let top_capacity_blocks = top_capacity.div_ceil(512);
        let top_updates = member
            .comparison_work_bound()
            .expect("fixture identity bound fits")
            .checked_mul(7)
            .expect("one-field comparison envelope fits");
        let top_compute_blocks = if top_updates > 256 {
            top_updates.div_ceil(256)
        } else {
            0
        };
        let (census_occurrences, census_edges) = bounded
            .comparison_census_counts()
            .expect("bounded quantity census fits");
        let actual_envelope = value_membership_envelope(&bounded, &returned)
            .expect("bounded quantity actual-value envelope fits");
        let actual_unit_edges = value_membership_unit_edges(&bounded, &returned)
            .expect("bounded quantity edge census fits");
        let census_size = usize::try_from(census_occurrences + census_edges + actual_unit_edges)
            .expect("bounded quantity census size fits");
        let census_compute_blocks = if census_size > 256 {
            census_size.div_ceil(256)
        } else {
            0
        };
        let declared_unit_work = match &bounded {
            ValueType::BoundedQuantity(bounded) => {
                bounded.unit().comparison_work_bound().unwrap().0
            }
            _ => unreachable!(),
        };
        let type_updates = declared_unit_work + actual_envelope.0;
        let type_compute_blocks = if type_updates > 256 {
            type_updates.div_ceil(256)
        } else {
            0
        };
        let pre_rational_work = top_capacity_blocks
            + top_compute_blocks
            + 1 // input slot CollectionVisit
            + census_compute_blocks
            + type_compute_blocks
            + 1; // leaf type CollectionVisit
        let schedule = crate::rational::RationalOrderV2Schedule::for_pairs(&[
            (&magnitude, min.magnitude()),
            (&magnitude, max.magnitude()),
        ])
        .expect("bounded magnitude ordering schedule fits");
        assert!(schedule.grants_unretained().unwrap() > 1);
        let shape = [FieldDeclaration::new(
            member.clone(),
            "bounded",
            bounded,
            Presence::Required,
        )];
        let mut limits = cursor_limits(
            u64::try_from(pre_rational_work).expect("pre-Rational work fits"),
            u64::MAX,
            u64::MAX,
        );
        limits.integer_bits = u64::MAX;
        let mut account = SelectedAccount::new(limits, cursor_record_first_event(1)).unwrap();
        let mut cursor = account.cursor();
        let mut before = |_| Ok::<(), Infallible>(());
        let fields = vec![(
            member,
            CursorFieldExpression::Evaluate(Box::new(move |_cursor, _before| {
                Ok(CursorValueOutcome::Completed(returned))
            })),
        )];

        let error = evaluate_record_v2_with_funding(
            &shape,
            NodeKey::fixture(2),
            fields,
            &mut cursor,
            |ordinal| cursor_descriptor(EventKind::Span, ordinal, None),
            &mut before,
        )
        .expect_err("the first Rational phase is one work unit short");
        assert!(matches!(
            error,
            CursorEvaluationError::Admission(AdmissionResult::Denied(ref record))
                if record.event.kind == EventKind::BulkCapacity(BulkPhase::MultiplyCapacity)
                    && record.event.phase_block == Some(0)
        ), "unexpected bounded-quantity stop: {error:?}");
    }

    #[trace("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    #[test]
    fn cursor_record_bounded_quantity_rational_order_uses_exact_terminal_ordinal() {
        let left = Rational::from_integer(Integer::from_big(
            num_bigint::BigInt::from(1_u8) << 4096_u32,
        ));
        let right = Rational::from_integer(Integer::from(1_i64));
        let pairs = [(&left, &right), (&left, &right)];
        let schedule = crate::rational::RationalOrderV2Schedule::for_pairs(&pairs)
            .expect("bounded quantity order schedule fits");
        let grants = schedule
            .grants_unretained()
            .expect("bulk order grant count fits");
        assert!(grants > 1);
        let mut account = SelectedAccount::new(
            cursor_limits(u64::MAX, u64::MAX, u64::MAX),
            cursor_descriptor(EventKind::ScalarSize, 0, None),
        )
        .unwrap();
        let mut cursor = account.cursor();
        let shared = RefCell::new(&mut cursor);
        let provider_owns_cursor = Cell::new(false);
        let mut pending_for = |ordinal| cursor_descriptor(EventKind::Span, ordinal, None);
        let mut policy = |_| Ok::<(), CursorFundingPolicy<Infallible>>(());
        let mut funding = crate::value_funding::Funding::new(&mut policy);

        let orderings = order_rational_pairs_on_cursor(
            &pairs,
            &shared,
            &provider_owns_cursor,
            &mut pending_for,
            &mut funding,
        )
        .expect("all provider phases are admitted");
        assert_eq!(orderings, [core::cmp::Ordering::Greater; 2]);
        drop(funding);
        drop(shared);
        assert_eq!(cursor.pending().stream_ordinal, grants);
    }

    #[trace("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    #[test]
    fn cursor_record_bounded_quantity_success_funds_native_work_and_continues_exactly() {
        let unit = UnitId::declared(NodeKey::fixture(3));
        let min = Quantity::new(Rational::from_integer(Integer::from(0_i64)), unit.clone());
        let magnitude = Rational::from_integer(Integer::from_big(
            num_bigint::BigInt::from(1_u8) << 4096_u32,
        ));
        let max = Quantity::new(magnitude.clone(), unit.clone());
        let bounded = ValueType::bounded_quantity(
            BoundedQuantityType::new(unit.clone(), Some(min.clone()), Some(max.clone())).unwrap(),
        );
        let returned = Value::Quantity(Quantity::new(magnitude.clone(), unit.clone()));
        let member = MemberId::fixture(1);
        let top_capacity = COMPOSITE_SLOT_CAPACITY_BYTES
            + COMPOSITE_HEADER_CAPACITY_BYTES
            + member_copy_capacity_bound(&member).unwrap();
        let top_capacity_blocks = top_capacity.div_ceil(512);
        let top_updates = member.comparison_work_bound().unwrap() * 7;
        let top_compute_blocks = if top_updates > 256 {
            top_updates.div_ceil(256)
        } else {
            0
        };
        let actual = value_membership_envelope(&bounded, &returned).unwrap();
        let unit_work = match &bounded {
            ValueType::BoundedQuantity(bounded) => {
                bounded.unit().comparison_work_bound().unwrap().0
            }
            _ => unreachable!(),
        };
        let type_updates = unit_work + actual.0;
        let type_compute_blocks = if type_updates > 256 {
            type_updates.div_ceil(256)
        } else {
            0
        };
        let schedule = crate::rational::RationalOrderV2Schedule::for_pairs(&[
            (&magnitude, min.magnitude()),
            (&magnitude, max.magnitude()),
        ])
        .expect("bounded quantity order schedule fits");
        let rational_grants = usize::try_from(schedule.grants_unretained().unwrap())
            .expect("Rational grant count fits");
        let expected_ordinal = 1
            + top_capacity_blocks
            + top_compute_blocks
            + 1 // input slot visit
            + type_compute_blocks
            + 1 // type-node visit
            + rational_grants
            + 1; // result retention

        let shape = [FieldDeclaration::new(
            member.clone(),
            "bounded",
            bounded,
            Presence::Required,
        )];
        let mut account = SelectedAccount::new(
            cursor_limits(u64::MAX, u64::MAX, u64::MAX),
            cursor_record_first_event(1),
        )
        .unwrap();
        let mut cursor = account.cursor();
        let mut native_requests = Vec::new();
        let mut before = |request| {
            native_requests.push(request);
            Ok::<(), Infallible>(())
        };
        let fields = vec![(
            member,
            CursorFieldExpression::Evaluate(Box::new(move |_cursor, _before| {
                Ok(CursorValueOutcome::Completed(returned))
            })),
        )];

        let outcome = evaluate_record_v2_with_funding(
            &shape,
            NodeKey::fixture(2),
            fields,
            &mut cursor,
            |ordinal| cursor_descriptor(EventKind::Span, ordinal, None),
            &mut before,
        )
        .expect("bounded quantity callback succeeds");
        assert!(matches!(outcome, CursorValueOutcome::Completed(Value::Composite(_))));
        assert!(native_requests.iter().any(|request| {
            matches!(
                request,
                crate::ValueFundingRequest::Reserve { .. }
                    | crate::ValueFundingRequest::InitializeInteger { .. }
            )
        }));
        assert_eq!(cursor.pending().stream_ordinal, expected_ordinal as u64);
    }

    /// Returned Option descriptors are visited recursively; a large numeric
    /// endpoint is size-gated before its leaf CollectionVisit.
    #[trace("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    #[test]
    fn cursor_record_option_domain_leaf_size_gate_precedes_leaf_visit() {
        let endpoint = Integer::from_big(num_bigint::BigInt::from(1_u8) << 2048_u32);
        let bits = endpoint.magnitude_bits();
        let interval = IntegerInterval::new(endpoint.clone(), endpoint).unwrap();
        let inner = ValueType::option(ValueType::Int(interval));
        let declared = ValueType::option(inner.clone());
        let value = OptionValue::none(inner);
        let member = MemberId::fixture(1);
        let shape = [FieldDeclaration::new(
            member.clone(),
            "nested",
            declared,
            Presence::Required,
        )];
        let mut limits = cursor_limits(u64::MAX, u64::MAX, u64::MAX);
        limits.integer_bits = bits - 1;
        let mut account = SelectedAccount::new(limits, cursor_record_first_event(1)).unwrap();
        let mut cursor = account.cursor();
        let mut before = |_| Ok::<(), Infallible>(());
        let fields = vec![(
            member,
            CursorFieldExpression::Evaluate(Box::new(move |_cursor, _before| {
                Ok(CursorValueOutcome::Completed(value))
            })),
        )];

        let error = evaluate_record_v2_with_funding(
            &shape,
            NodeKey::fixture(2),
            fields,
            &mut cursor,
            |ordinal| cursor_descriptor(EventKind::Span, ordinal, None),
            &mut before,
        )
        .expect_err("nested Option integer endpoint size gate denies");
        assert!(matches!(
            error,
            CursorEvaluationError::Preflight(PreflightStop::Denied(record))
                if record.event.kind == EventKind::ScalarSize
                    && record.event.phase_block.is_none()
        ));
        assert_eq!(cursor.snapshot().consumed(LimitKind::IntegerBits), Some(0));
    }

    /// Enum variant identity census is size-gated before a bounded census and
    /// before the enum's CollectionVisit/comparison work.
    #[trace("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    #[test]
    fn cursor_record_enum_variant_census_one_short_stops_before_visit() {
        let variants = (0..4)
            .map(|index| {
                VariantId::new(NodeKey::fixture(index), alloc::format!("case-{index}")).unwrap()
            })
            .collect::<Vec<_>>();
        let variant_count = u64::try_from(variants.len()).expect("variant count fits");
        let map_type = MapType::new(
            ValueType::Enum(EnumShape::new(false, variants)),
            ValueType::Boolean,
            None,
        )
        .unwrap();
        let map = crate::collection::from_admitted_map(map_type.clone(), Vec::new()).unwrap();
        let member = MemberId::fixture(1);
        let shape = [FieldDeclaration::new(
            member.clone(),
            "map",
            ValueType::map(map_type),
            Presence::Required,
        )];
        let mut limits = cursor_limits(u64::MAX, u64::MAX, 2 * variant_count - 1);
        limits.value_occurrences = 2 * variant_count - 1;
        let mut account = SelectedAccount::new(limits, cursor_record_first_event(1)).unwrap();
        let mut cursor = account.cursor();
        let mut before = |_| Ok::<(), Infallible>(());
        let fields = vec![(
            member,
            CursorFieldExpression::Evaluate(Box::new(move |_cursor, _before| {
                Ok(CursorValueOutcome::Completed(map))
            })),
        )];

        let error = evaluate_record_v2_with_funding(
            &shape,
            NodeKey::fixture(2),
            fields,
            &mut cursor,
            |ordinal| cursor_descriptor(EventKind::Span, ordinal, None),
            &mut before,
        )
        .expect_err("one-short enum census size denies");
        assert!(matches!(
            error,
            CursorEvaluationError::Preflight(PreflightStop::Denied(record))
                if record.event.kind == EventKind::ScalarSize
        ));
        assert_eq!(
            cursor.snapshot().consumed(LimitKind::WorkUnits),
            Some(cursor_one_field_prepare_work(&shape[0].member) + 3)
        );
    }

    /// Compound unit terms are size-gated before their term census and funded
    /// node/exponent comparisons.
    #[trace("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    #[test]
    fn cursor_record_compound_unit_census_one_short_stops_before_visit() {
        let term_count = 4_u64;
        let unit = crate::UnitId::compound(
            (0..term_count)
                .map(|index| (NodeKey::fixture(index as u8), Integer::from(1_u64)))
                .collect(),
        );
        let map_type = MapType::new(ValueType::Quantity(unit), ValueType::Boolean, None).unwrap();
        let map = crate::collection::from_admitted_map(map_type.clone(), Vec::new()).unwrap();
        let member = MemberId::fixture(1);
        let shape = [FieldDeclaration::new(
            member.clone(),
            "map",
            ValueType::map(map_type),
            Presence::Required,
        )];
        let mut limits = cursor_limits(u64::MAX, u64::MAX, u64::MAX);
        limits.unit_edges = term_count - 1;
        let mut account = SelectedAccount::new(limits, cursor_record_first_event(1)).unwrap();
        let mut cursor = account.cursor();
        let mut before = |_| Ok::<(), Infallible>(());
        let fields = vec![(
            member,
            CursorFieldExpression::Evaluate(Box::new(move |_cursor, _before| {
                Ok(CursorValueOutcome::Completed(map))
            })),
        )];

        let error = evaluate_record_v2_with_funding(
            &shape,
            NodeKey::fixture(2),
            fields,
            &mut cursor,
            |ordinal| cursor_descriptor(EventKind::Span, ordinal, None),
            &mut before,
        )
        .expect_err("one-short unit edge census size denies");
        assert!(matches!(
            error,
            CursorEvaluationError::Preflight(PreflightStop::Denied(record))
                if record.event.kind == EventKind::ScalarSize
        ));
        assert_eq!(
            cursor.snapshot().consumed(LimitKind::WorkUnits),
            Some(cursor_one_field_prepare_work(&shape[0].member) + 3)
        );
    }

    /// `evaluate_tuple` runs deferred positional
    /// expressions in position order and completes (`evaluate_tuple` had no
    /// test before this).
    #[test]
    fn evaluate_tuple_completes_from_deferred_positions() {
        let shape = vec![ValueType::Integer];
        let mut meter = generous_meter();
        let positions: Vec<Deferred<'_>> = vec![Box::new(|_meter| {
            Outcome::Completed(Value::Integer(Integer::one()))
        })];
        let outcome = evaluate_tuple(&shape, NodeKey::fixture(1), positions, &mut meter)
            .expect("declared arity matches");
        let value = outcome.completed().expect("charges available");
        assert_eq!(value.occ(), Integer::one().add(&Integer::one()));
    }

    /// The `Debug` parity fixtures. The first is a composite root holding
    /// every slot state, representative scalar variants, and every nesting variant,
    /// including a node inside a collection element inside an option
    /// payload. The second has an option root.
    fn debug_samples() -> [Value; 2] {
        let key = NodeKey::fixture(9);
        let boolean_sequence = CollectionType::new(
            crate::collection::CollectionKind::Sequence,
            ValueType::Boolean,
            None,
        );
        let collection = crate::collection::from_admitted(
            boolean_sequence.clone(),
            vec![Value::Boolean(true), Value::Boolean(false)],
        );
        let empty = crate::collection::from_admitted(boolean_sequence, vec![]);
        let present =
            OptionValue::from_admitted(ValueType::Integer, Some(Value::Integer(Integer::one())));
        let none = OptionValue::none(ValueType::option(ValueType::Boolean));
        let half = Rational::new(Integer::one(), Integer::from(2_i64)).expect("non-zero");
        let text_type =
            TextType::new(0, 10, crate::text::TextProfile::UnicodeScalars).expect("bounds");
        let text = admitted_text_for_test(
            &crate::text::TextPayload::from_utf8(b"hi").expect("utf-8"),
            &text_type,
        );
        let reference = ObjectReference::new(
            crate::identity::UniverseId::fixture(5),
            EffectiveId::fixture(6),
            crate::identity::ObjectId::new("o-1").expect("non-empty"),
        );
        let scalars = [
            Value::Rational(half.clone()),
            Value::Decimal(Decimal::new(Integer::from(125_i64), 2)),
            Value::Float(IeeeValue::binary64(0x3ff8_0000_0000_0000)),
            Value::Quantity(Quantity::new(half, UnitId::declared(key.clone()))),
            Value::Text(text),
            Value::Reference(reference),
            Value::Enum(EnumMember::new(VariantId::fixture(3), 0)),
            Value::Population(PopulationId::fixture(4)),
        ];
        let node_sequence = CollectionType::new(
            crate::collection::CollectionKind::Sequence,
            ValueType::Composite(key.clone()),
            None,
        );
        let leaf_node = from_admitted_slots(
            key.clone(),
            vec![FieldValue::Present(Value::Boolean(true))].into_boxed_slice(),
        );
        let nodes = crate::collection::from_admitted(node_sequence.clone(), vec![leaf_node]);
        let nested = OptionValue::from_admitted(ValueType::collection(node_sequence), Some(nodes));
        let mut slots = vec![
            FieldValue::Present(present),
            FieldValue::Absent,
            FieldValue::Null,
            FieldValue::Present(collection),
            FieldValue::Present(empty),
            FieldValue::Present(none),
            FieldValue::Present(nested.clone()),
        ];
        slots.extend(scalars.into_iter().map(FieldValue::Present));
        [from_admitted_slots(key, slots.into_boxed_slice()), nested]
    }

    /// `Debug` retains nesting, slot order and value-bearing fields without
    /// freezing a whole structural identity in an output snapshot.
    #[test]
    fn value_debug_preserves_structure_and_fields() {
        let [composite, option] = debug_samples();
        let compact = format!("{composite:?}");
        assert!(compact.starts_with("Composite(CompositeValue { declaration: NodeKey("));
        let slots = compact.find("slots: [Present(Option(").expect("first slot");
        let absent = compact
            .find("Absent, Null,")
            .expect("absent and null slots");
        let collection = compact
            .find("Present(Collection(")
            .expect("collection slot");
        assert!(slots < absent && absent < collection);
        assert!(compact.contains("elements: [Boolean(true), Boolean(false)]"));
        assert!(compact.contains("Present(Enum(EnumMember { variant: VariantId("));
        assert!(compact.contains("Present(Reference(ObjectReference { universe: UniverseId("));
        assert!(compact.ends_with("occ: Integer(20) })"));

        let alternate = format!("{composite:#?}");
        assert!(
            alternate
                .starts_with("Composite(\n    CompositeValue {\n        declaration: NodeKey(")
        );
        assert!(alternate.contains("            Absent,\n            Null,"));
        assert!(
            alternate
                .contains("                Collection(\n                    CollectionValue {")
        );
        assert!(
            alternate.ends_with("        occ: Integer(\n            20,\n        ),\n    },\n)")
        );

        let compact_option = format!("{option:?}");
        assert!(compact_option.starts_with("Option(OptionValue { payload_type: Collection("));
        assert!(compact_option.contains("payload: Some(Collection(CollectionValue {"));
        assert!(compact_option.ends_with("occ: Integer(4) })"));
        let alternate_option = format!("{option:#?}");
        assert!(alternate_option.starts_with("Option(\n    OptionValue {"));
        assert!(alternate_option.contains("payload: Some(\n            Collection("));
        assert!(
            alternate_option
                .ends_with("        occ: Integer(\n            4,\n        ),\n    },\n)")
        );
    }

    /// Levels of nesting in [`deep_value`]. A recursive walk spends at least
    /// one stack frame per level, so this many levels overflows the 512 KiB
    /// stack [`on_small_stack`] runs each walk on by a wide margin.
    const DEEP: usize = 100_000;

    /// A well-typed value `DEEP` levels deep that cycles through all three
    /// nesting variants: a record `Node { next: Option<Sequence<Node>> }`,
    /// whose declared types stay three levels deep however deep the value
    /// goes, so the depth is value depth and never type depth.
    fn deep_value() -> (ValueType, Value) {
        let node = NodeKey::fixture(7);
        let node_type = ValueType::Composite(node.clone());
        let sequence_type = CollectionType::new(
            crate::collection::CollectionKind::Sequence,
            node_type.clone(),
            None,
        );
        let mut value =
            from_admitted_slots(node.clone(), vec![FieldValue::Absent].into_boxed_slice());
        let mut level = 1;
        while level < DEEP {
            let sequence = crate::collection::from_admitted(sequence_type.clone(), vec![value]);
            let next = OptionValue::from_admitted(
                ValueType::collection(sequence_type.clone()),
                Some(sequence),
            );
            value = from_admitted_slots(
                node.clone(),
                vec![FieldValue::Present(next)].into_boxed_slice(),
            );
            level += 3;
        }
        (node_type, value)
    }

    /// Run `walk` on a thread with a 512 KiB stack, so a recursive walk
    /// overflows whatever stack size the test harness itself was given.
    fn on_small_stack(walk: impl FnOnce() + Send + 'static) {
        std::thread::Builder::new()
            .stack_size(512 * 1024)
            .spawn(walk)
            .expect("spawn the walk thread")
            .join()
            .expect("the walk completes without overflowing the stack");
    }

    /// A `fmt::Write` sink that counts opening and closing brackets, so
    /// formatting a deep value needs no buffer the size of its output.
    #[derive(Default)]
    struct BracketCount {
        open: usize,
        close: usize,
    }

    impl core::fmt::Write for BracketCount {
        fn write_str(&mut self, text: &str) -> core::fmt::Result {
            for byte in text.bytes() {
                match byte {
                    b'(' | b'{' | b'[' => self.open += 1,
                    b')' | b'}' | b']' => self.close += 1,
                    _ => {}
                }
            }
            Ok(())
        }
    }

    /// A value nested `DEEP` levels deep compares equal to its clone, and it
    /// and its clone drop, on a 512 KiB stack.
    #[trace("TC-735", "FR-262-AC-2")]
    #[test]
    fn a_deep_value_equals_its_clone_and_both_drop() {
        on_small_stack(|| {
            let (_, value) = deep_value();
            let clone = value.clone();
            assert_eq!(
                crate::key::compare_keys(&value, &clone),
                Some(core::cmp::Ordering::Equal)
            );
            drop(value);
            drop(clone);
        });
    }

    /// Dropping a value nested `DEEP` levels deep completes on a 512 KiB
    /// stack.
    #[trace("TC-735", "FR-262-AC-2")]
    #[test]
    fn a_deep_value_drops_on_a_small_stack() {
        on_small_stack(|| {
            let (_, value) = deep_value();
            drop(value);
        });
    }

    /// Dropping one handle to a shared deep value leaves the other handle's
    /// contents whole: the drop takes apart only nodes it owns alone.
    #[test]
    fn dropping_one_handle_leaves_a_shared_deep_value_whole() {
        on_small_stack(|| {
            let (_, value) = deep_value();
            let parent = from_admitted_slots(
                NodeKey::fixture(8),
                vec![FieldValue::Present(value.clone())].into_boxed_slice(),
            );
            let occ = value.occ();
            drop(parent);
            assert_eq!(value.occ(), occ);
            let Value::Composite(root) = &value else {
                panic!("the deep value is a composite");
            };
            assert!(matches!(
                root.slots(),
                [FieldValue::Present(Value::Option(_))]
            ));
        });
    }

    /// Formatting a value nested `DEEP` levels deep with `Debug` completes
    /// on a 512 KiB stack, and the output closes every level it opens.
    #[test]
    fn a_deep_value_debug_formats_on_a_small_stack() {
        on_small_stack(|| {
            let (_, value) = deep_value();
            let mut sink = BracketCount::default();
            core::fmt::write(&mut sink, format_args!("{value:?}")).expect("format");
            assert!(sink.open > DEEP);
            assert_eq!(sink.open, sink.close);
        });
    }

    /// `admits` decides a value nested `DEEP` levels deep on a 512 KiB stack:
    /// it reads the type the composite carries and never descends into it.
    #[test]
    fn a_deep_value_is_admitted_on_a_small_stack() {
        on_small_stack(|| {
            let (node_type, value) = deep_value();
            assert!(node_type.admits(&value));
            assert!(!ValueType::Boolean.admits(&value));
        });
    }

    /// Equality planning and evaluation compare two separately built values
    /// nested `DEEP` levels deep on a 512 KiB stack, and find them equal.
    #[test]
    fn deep_values_compare_equal_on_a_small_stack() {
        on_small_stack(|| {
            let (_, left) = deep_value();
            let (_, right) = deep_value();
            assert!(crate::equality::plan_equality(&left, &right).is_ok());
            let outcome = crate::equality::planned_equality(&left, &right, &mut generous_meter());
            assert_eq!(outcome.completed(), Some(true));
        });
    }

    /// The canonical key orders two separately built values nested `DEEP`
    /// levels deep on a 512 KiB stack, and finds them equal.
    #[test]
    fn deep_values_compare_keys_on_a_small_stack() {
        on_small_stack(|| {
            let (_, left) = deep_value();
            let (_, right) = deep_value();
            assert_eq!(
                crate::key::compare_keys(&left, &right),
                Some(core::cmp::Ordering::Equal)
            );
        });
    }

    /// A well-typed value `levels` deep whose declared type is as deep as
    /// the value: levels alternate between `Option` and a `Sequence`, and
    /// each level declares its payload type by cloning the type of the level
    /// below it, as an admitting caller does.
    fn deep_typed_value(levels: usize) -> (ValueType, Value) {
        let mut value_type = ValueType::Integer;
        let mut value = Value::Integer(Integer::one());
        for level in 0..levels {
            if level % 2 == 0 {
                value = OptionValue::from_admitted(value_type.clone(), Some(value));
                value_type = ValueType::option(value_type);
            } else {
                let sequence_type = CollectionType::new(
                    crate::collection::CollectionKind::Sequence,
                    value_type,
                    None,
                );
                value = crate::collection::from_admitted(sequence_type.clone(), vec![value]);
                value_type = ValueType::collection(sequence_type);
            }
        }
        (value_type, value)
    }

    /// The number of distinct type nodes (`Option` and `Collection` links)
    /// the declared types inside `value` own, counted by allocation
    /// identity. A node already counted ends its chain's walk, so the count
    /// is linear in what is allocated.
    fn type_nodes(value: &Value) -> usize {
        let mut seen = std::collections::HashSet::new();
        let mut count_chain = |start: &ValueType| {
            let mut link = Some(start);
            while let Some(current) = link {
                link = match current {
                    ValueType::Option(payload) => seen
                        .insert(Arc::as_ptr(payload) as usize)
                        .then_some(&**payload),
                    ValueType::Collection(collection) => seen
                        .insert(Arc::as_ptr(collection) as usize)
                        .then(|| collection.element()),
                    _ => None,
                };
            }
        };
        let mut level = Some(value);
        while let Some(current) = level {
            level = match current {
                Value::Option(option) => {
                    count_chain(option.payload_type());
                    option.payload()
                }
                Value::Collection(collection) => {
                    count_chain(collection.collection_type().element());
                    collection.elements().first()
                }
                _ => None,
            };
        }
        seen.len()
    }

    /// A value `2N` levels deep, declared with types `2N` deep, holds about
    /// twice the type nodes of a value `N` deep: payload types are shared,
    /// not copied per level, so memory is linear in the value.
    #[trace("TC-735", "FR-262-AC-3")]
    #[test]
    fn type_nodes_grow_linearly_with_value_depth() {
        let small = type_nodes(&deep_typed_value(1_000).1);
        let large = type_nodes(&deep_typed_value(2_000).1);
        assert!(small >= 990, "{small}");
        assert!(large <= 2 * small + 2, "{large} nodes at 2N, {small} at N");
    }

    /// FR-262-AC-3: a recursive value `DEEP` levels deep, declared with
    /// types `DEEP` deep, is built, admitted, cloned, compared, hashed,
    /// formatted and dropped on a 512 KiB stack.
    #[trace("TC-735", "FR-262-AC-3")]
    #[test]
    fn a_deep_value_with_deep_types_is_admitted_in_linear_memory() {
        on_small_stack(|| {
            use core::hash::{Hash, Hasher};
            let (value_type, value) = deep_typed_value(DEEP);
            assert!(value_type.admits(&value));
            assert!(type_nodes(&value) <= 2 * DEEP);

            let clone = value_type.clone();
            assert!(clone == value_type);
            let mut left = std::collections::hash_map::DefaultHasher::new();
            let mut right = std::collections::hash_map::DefaultHasher::new();
            value_type.hash(&mut left);
            clone.hash(&mut right);
            assert_eq!(left.finish(), right.finish());

            let mut sink = BracketCount::default();
            core::fmt::write(&mut sink, format_args!("{value_type:?}")).expect("format");
            assert!(sink.open >= DEEP);
            assert_eq!(sink.open, sink.close);

            // `value` holds a share of every level, `value_type` and `clone`
            // share the whole chain: the last holder to drop must detach the
            // rest of it, so this order exercises a shared-in-the-middle drop.
            drop(value);
            drop(value_type);
            drop(clone);
        });
    }
}
