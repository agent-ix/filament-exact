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
//!   zero-based canonical rank, so ordering (`crate::key::compare_keys_fixture`) needs no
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
//! - `record`/`tuple`/`evaluate_record_fixture`/`evaluate_tuple_fixture` are free functions taking
//!   the declared shape directly (`&[FieldDeclaration]` or `&[ValueType]`)
//!   rather than looking it up in a registry. The kernel trusts the shape its
//!   caller hands it.
//! - [`UnionMember::from_admitted`] retains the checking stage's verified
//!   (union declaration, FR-441 case name) binding. A union
//!   value shares that binding with its positional payload; `Composite`
//!   remains the type shape, and SV owns the member list. Case-name UTF-8
//!   bytes supply its FR-144 canonical key.
//! - [`from_admitted_slots_fixture`] is a trusted, unchecked composite constructor, `pub`
//!   for a caller that has independently checked a value against its own
//!   registry, mirroring [`OptionValue::from_admitted`]'s identical role.

use crate::clock_reference::ClockPlaceReference;
use crate::JsonObject;
use crate::ValueArc;
use alloc::{boxed::Box, string::String, vec, vec::Vec};
use core::alloc::Layout;
use core::fmt;
use core::sync::atomic::AtomicUsize;
use ix_trace_rs::implements;
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

use crate::bounds::{Bounds, LimitKind, SizeChecks};
use crate::collection::{CollectionType, CollectionValue, MapType, MapValue};
use crate::decimal::{Decimal, DecimalType};
use crate::identity::{EffectiveId, EmptyVariantName, MemberId, PopulationId, UnitId, VariantId};
use crate::ieee::{FloatType, IeeeValue};
use crate::integer::{Integer, IntegerInterval};
use crate::node::NodeKey;
use crate::outcome::{CheckedInvariantCause, Outcome, Refusal, Stop};
use crate::quantity::{BoundedQuantityType, CarriedQuantityType, Quantity};
use crate::rational::{Rational, RationalDomain};
use crate::reference::ObjectReference;
use crate::text::{Text, TextType};

fn retained_capacity_bytes<T>(capacity: usize) -> usize {
    capacity.saturating_mul(core::mem::size_of::<T>())
}

fn retained_arc_bytes<T>() -> usize {
    crate::StorageBox::<T>::allocation_bytes().unwrap_or(usize::MAX)
}

mod fold;
mod measure;
mod native;
mod value_type;
#[cfg(verus_keep_ghost)]
mod verus_equality;
pub(crate) use measure::Measure;
pub use native::{NativeBytes, NativeString, Timestamp, Uuid};

/// The admitted identity of one union member, retaining its case name
/// alongside the FR-441 structural pair. This is a
/// member handle, not a member registry or a declaration-position rank.
#[derive(Clone, Debug, Eq)]
pub struct UnionMember {
    declaration: NodeKey,
    variant: VariantId,
}

impl UnionMember {
    /// Compare this borrowed binding through the caller's original policy.

    #[implements("FR-418-AC-2", "FR-418-AC-6")]
    fn same_with_traversal<E>(
        &self,
        other: &Self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<bool, crate::OperationError<E>> {
        if self
            .declaration
            .compare_with_traversal(&other.declaration, traversal)?
            .is_ne()
        {
            return Ok(false);
        }
        if !self
            .variant
            .equal_with_traversal(&other.variant, traversal)?
        {
            return Ok(false);
        }
        Ok(true)
    }

    /// Retain an admitted union declaration and exact member name.
    /// The caller checks that this member belongs to the declaration.
    pub(crate) fn from_admitted(
        declaration: NodeKey,
        identifier: impl Into<String>,
    ) -> Result<Self, EmptyVariantName> {
        let identifier = identifier.into();
        let variant = VariantId::new(declaration.clone(), identifier)?;
        Ok(Self {
            declaration,
            variant,
        })
    }

    /// Retain a checked member identity without a second copy of its name.
    pub fn construct(
        declaration: NodeKey,
        identifier: String,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, Stop> {
        let variant = VariantId::construct(declaration.clone(), identifier, bounds, storage)?;
        Ok(Self {
            declaration,
            variant,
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
        self.variant.case()
    }
}

impl PartialEq for UnionMember {
    #[implements("FR-418-AC-6")]
    fn eq(&self, other: &Self) -> bool {
        self.variant == other.variant
    }
}

/// One completed union member with positional payload values. Cloning shares
/// immutable children, just as [`CompositeValue`] does; dropping uses the
/// same iterative worklist. Member lists and position types stay in SV.
#[cfg_attr(any(test, kani), derive(Clone))]

pub struct UnionValue {
    member: UnionMember,
    payload: Vec<Value>,
    occ: Integer,
    measure: Measure,
    drop_frame: Option<Box<crate::drop_queue::DropFrame<ValueChildren>>>,
}

impl UnionValue {
    /// Retain positions admitted by the caller's declaration and conformance
    /// environment, without replacing descendant declarations.
    pub fn construct_admitted(
        member: UnionMember,
        payload: Vec<Value>,
        bounds: &Bounds,
        storage: &crate::StorageBudget,
    ) -> Outcome<Value> {
        crate::value_traversal::bounded(bounds, storage, |context| {
            crate::operation_result::finish((|| {
                bounds.poll()?;
                bounds.check(LimitKind::ValueOccurrences, 1)?;
                let lease = context.workspace(payload.capacity(), core::mem::size_of::<Value>())?;
                let mut occurrences = 1;
                for value in &payload {
                    preflight_component(value, bounds, context, &mut occurrences)?;
                }
                let result = Self::from_admitted_with_traversal(member, payload, context)?;
                Ok(attach_composite_storage(result, lease))
            })())
        })
    }

    /// Materialize payload values already admitted against this member's
    /// declared positions by the caller's type environment. This is the path
    /// for a caller-admitted payload, including a conforming descendant: it
    /// checks nothing. The caller owns membership, arity, reference
    /// validation and any construction admission (FR-378).
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub(crate) fn from_admitted(member: UnionMember, payload: Vec<Value>) -> Value {
        crate::value_traversal::permitting(|traversal| {
            Self::from_admitted_with_traversal(member, payload, traversal)
        })
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn from_admitted_with_traversal<E>(
        member: UnionMember,
        payload: Vec<Value>,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Value, crate::OperationError<E>> {
        let mut occ = traversal.integer_units(1)?;
        for value in &payload {
            traversal.poll()?;
            let child = value.occ_with_traversal(traversal)?;
            occ = traversal.add(&occ, &child)?;
        }
        let measure = Self::measure_of(&member, &payload, payload.capacity(), &occ, traversal)?;
        value_arc_with_traversal(
            Self {
                member,
                payload,
                occ,
                measure,
                drop_frame: None,
            },
            traversal,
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
            ValueChildren::Values(core::mem::take(&mut self.payload), None),
        );
    }
}

impl fmt::Debug for UnionValue {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        #[cfg(any(test, kani))]
        {
            return DebugWriter::new(formatter)
                .write(Step::Union(self))
                .map(|_peak| ());
        }
        #[cfg(not(any(test, kani)))]
        {
            formatter
                .debug_struct("UnionValue")
                .field("payload_count", &self.payload.len())
                .finish()
        }
    }
}

/// Construct an admitted member using its declared position types, looked
/// up by the caller. This is the exact path: it checks arity and kernel
/// position admission with [`ValueType::admits`], so a descendant-declared
/// payload is refused. It does not check registry membership or reference
/// conformance. A caller-admitted payload goes through
/// [`UnionValue::from_admitted`] (FR-378).
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub(crate) fn union(
    shape: &[ValueType],
    member: UnionMember,
    payload: Vec<Value>,
) -> Result<Value, ConstructionRefusal> {
    crate::value_traversal::permitting(|traversal| {
        union_with_traversal(shape, member, payload, traversal)
    })
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn union_with_traversal<E>(
    shape: &[ValueType],
    member: UnionMember,
    payload: Vec<Value>,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<Result<Value, ConstructionRefusal>, crate::OperationError<E>> {
    traversal.poll()?;
    if let Err(error) = check_union_arity(shape, payload.len()) {
        return Ok(Err(error));
    }
    for (position, (value_type, value)) in shape.iter().zip(&payload).enumerate() {
        traversal.poll()?;
        if !value_type.admits_with_traversal(value, traversal)? {
            return Ok(refuse(
                Component::Position(position),
                ConstructionCause::TypeMismatch,
            ));
        }
    }
    UnionValue::from_admitted_with_traversal(member, payload, traversal).map(Ok)
}

/// Crate-private semantic fixture for union evaluation order.
#[cfg(test)]
pub(crate) fn evaluate_union_fixture(
    shape: &[ValueType],
    member: UnionMember,
    payload: Vec<Deferred<'_>>,
    bounds: &Bounds,
) -> Result<Outcome<Value>, ConstructionRefusal> {
    check_union_arity(shape, payload.len())?;
    let mut values = Vec::with_capacity(shape.len());
    for (value_type, expression) in shape.iter().zip(payload) {
        match admitted(value_type, expression(bounds)) {
            Ok(value) => values.push(value),
            Err(stop) => return Ok(Outcome::from_stop(Err(stop))),
        }
    }
    Ok(retain_composite_fixture(
        UnionValue::from_admitted(member, values),
        bounds,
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
    variants: crate::StorageBox<Vec<VariantId>>,
}

impl Clone for EnumShape {
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn clone(&self) -> Self {
        Self {
            ordered: self.ordered,
            variants: self.variants.clone(),
        }
    }
}

impl EnumShape {
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-13")]
    pub(crate) fn copy_with_traversal<E>(
        &self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Self, crate::OperationError<E>> {
        traversal.poll()?;
        Ok(self.clone())
    }

    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn compare_with_traversal<E>(
        &self,
        other: &Self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<core::cmp::Ordering, crate::OperationError<E>> {
        traversal.poll()?;
        let order = self.ordered.cmp(&other.ordered);
        if order.is_ne() {
            return Ok(order);
        }
        for (left, right) in self.variants.iter().zip(&other.variants) {
            traversal.poll()?;
            let order = left.compare_with_traversal(right, traversal)?;
            if order.is_ne() {
                return Ok(order);
            }
        }
        Ok(self.variants.len().cmp(&other.variants.len()))
    }
    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn equal_with_traversal<E>(
        &self,
        other: &Self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<bool, crate::OperationError<E>> {
        self.compare_with_traversal(other, traversal)
            .map(core::cmp::Ordering::is_eq)
    }
}

impl EnumShape {
    /// The enum shape admitting exactly `variants`, supplied already in QSpec-FR-141
    /// canonical order (declaration order when `ordered`, case-identifier byte
    /// order otherwise): the caller's responsibility at admission.
    pub(crate) fn new(ordered: bool, variants: impl IntoIterator<Item = VariantId>) -> Self {
        Self {
            ordered,
            variants: crate::StorageBox::new(variants.into_iter().collect()),
        }
    }

    /// Build the canonical variant list from caller-admitted member identities.
    pub fn construct(
        ordered: bool,
        variants: Vec<VariantId>,
        bounds: &Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, Stop> {
        crate::value_traversal::bounded(bounds, storage, |context| {
            crate::operation_result::split((|| {
                bounds.poll()?;
                let lease =
                    context.workspace(variants.capacity(), core::mem::size_of::<VariantId>())?;
                if variants.len() > u32::MAX as usize {
                    return Err(Stop::Physical(crate::PhysicalStop::Capacity {
                        requested: crate::Needed::from_size(variants.len() as u128),
                    })
                    .into());
                }
                Ok(Self {
                    ordered,
                    variants: context.boxed_with_storage(variants, lease)?,
                })
            })())
        })
    }

    /// Query the retained canonical member rank under shared cancellation.
    pub fn checked_rank(
        &self,
        variant: &VariantId,
        bounds: &Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Option<u32>, Stop> {
        crate::value_traversal::bounded(bounds, storage, |context| {
            crate::operation_result::split((|| {
                bounds.poll()?;
                for (index, candidate) in self.variants.iter().enumerate() {
                    bounds.poll()?;
                    if candidate.equal_with_traversal(variant, context)? {
                        return Ok(Some(u32::try_from(index).map_err(|_| {
                            Stop::Physical(crate::PhysicalStop::Capacity {
                                requested: crate::Needed::Unrepresentable,
                            })
                        })?));
                    }
                }
                Ok(None)
            })())
        })
    }

    /// Whether the declaration this shape describes selects `ordered enum`
    /// semantics (QSpec-FR-141-AC-5): only an ordered enum admits an ordering
    /// operator.
    pub fn is_ordered(&self) -> bool {
        self.ordered
    }

    /// Whether `variant` is one of this shape's admitted variants.
    pub(crate) fn contains(&self, variant: &VariantId) -> bool {
        self.rank(variant).is_some()
    }

    /// `variant`'s zero-based index in this shape's canonical member list, or
    /// `None` when `variant` is not one of this shape's admitted variants.
    pub(crate) fn rank(&self, variant: &VariantId) -> Option<u32> {
        self.variants
            .iter()
            .position(|candidate| candidate == variant)
            .map(|position| {
                u32::try_from(position)
                    .expect("an admitted enum has far fewer than u32::MAX variants")
            })
    }

    /// The admitted variants, in canonical (rank) order.
    pub(crate) fn member_count(&self) -> usize {
        self.variants.len()
    }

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
/// (`compare_keys_fixture`, QSpec-FR-144) can order same-enum values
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
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn clone(&self) -> Self {
        Self {
            variant: self.variant.clone(),
            rank: self.rank,
        }
    }
}
impl EnumMember {
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn copy_with_traversal<E>(
        &self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Self, crate::OperationError<E>> {
        Ok(Self {
            variant: self.variant.copy_with_traversal(traversal)?,
            rank: self.rank,
        })
    }

    /// Pair a variant identity with its claimed canonical rank. This
    /// constructor performs no validation of its own -- [`ValueType::admits`]
    /// is where a mismatched pair is caught.
    pub(crate) fn new(variant: VariantId, rank: u32) -> Self {
        Self { variant, rank }
    }

    /// The variant identity: the only component identity and equality use.
    /// Carry an already-admitted variant and rank under the caller's cancellation handle.
    pub fn construct(
        variant: VariantId,
        rank: u32,
        bounds: &Bounds,
        _storage: &crate::StorageBudget,
    ) -> Result<Self, Stop> {
        bounds.poll()?;
        Ok(Self { variant, rank })
    }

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
    CarriedQuantity(crate::StorageBox<CarriedQuantityType>),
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
    Option(crate::StorageBox<OptionType>),
    /// The record, tuple or union declaration with this node key.
    Composite(NodeKey),
    /// A collection type `K<T>[min, max]`, or the unbounded `K<T>`.
    Collection(crate::StorageBox<CollectionType>),
    /// A map type `Map<K, V>[min, max]`, or the unbounded `Map<K, V>`.
    Map(crate::StorageBox<MapType>),
    /// A bounded quantity type `Quantity<U>[min, max]`.
    BoundedQuantity(crate::StorageBox<BoundedQuantityType>),
    /// `Reference<T>` to an object of the object type with this effective
    /// identity.
    Reference(EffectiveId),
    /// The `Population<T>[N]` parameter type's declared maximum `N`, or
    /// `None` for a population with no declared maximum, which is unbounded
    /// (QSpec FR-153-AC-9).
    Population(Option<u64>),
}

/// The payload descriptor an option type's shared link holds. It reads as
/// that payload type.
pub struct OptionType {
    payload: ValueType,
    /// The measure of `payload`, recorded when a `ValueType` constructor
    /// forms the shared link; a hand-built link leaves it unset and is
    /// measured by walking the descriptor.
    measure: Option<Measure>,
}

impl OptionType {
    /// An option payload descriptor with no recorded measure.
    pub fn new(payload: ValueType) -> Self {
        Self {
            payload,
            measure: None,
        }
    }

    /// The payload type.
    pub fn payload(&self) -> &ValueType {
        &self.payload
    }

    /// The payload type, for `ValueType`'s iterative walks to take in place.
    pub(crate) fn payload_mut(&mut self) -> &mut ValueType {
        &mut self.payload
    }

    pub(crate) fn recorded_measure(&self) -> Option<&Measure> {
        self.measure.as_ref()
    }
}

impl PartialEq for OptionType {
    fn eq(&self, other: &Self) -> bool {
        self.payload == other.payload
    }
}

impl Eq for OptionType {}

impl core::hash::Hash for OptionType {
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        self.payload.hash(state);
    }
}

impl fmt::Debug for OptionType {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.payload, formatter)
    }
}

impl core::ops::Deref for OptionType {
    type Target = ValueType;

    fn deref(&self) -> &ValueType {
        &self.payload
    }
}

#[cfg(any(test, kani))]
impl Clone for OptionType {
    fn clone(&self) -> Self {
        Self {
            payload: self.payload.clone(),
            measure: self.measure,
        }
    }
}

impl ValueType {
    /// Construct a collection type with its shared descriptor storage.
    pub fn collection(
        collection_type: CollectionType,
        bounds: &Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, Stop> {
        crate::value_traversal::bounded(bounds, storage, |context| {
            crate::operation_result::split((|| {
                let measure = collection_type.element().graph_measure(context)?;
                Ok(context
                    .boxed(collection_type.with_measure(measure))
                    .map(Self::Collection)?)
            })())
        })
    }

    /// Construct a bounded quantity descriptor with its shared storage.
    pub fn bounded_quantity(
        bounded: BoundedQuantityType,
        bounds: &Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, Stop> {
        crate::value_traversal::bounded(bounds, storage, |context| {
            crate::operation_result::split(
                context
                    .boxed(bounded)
                    .map(Self::BoundedQuantity)
                    .map_err(Into::into),
            )
        })
    }

    /// Construct a carried quantity descriptor with its shared storage.
    pub fn carried_quantity(
        carried: CarriedQuantityType,
        bounds: &Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, Stop> {
        crate::value_traversal::bounded(bounds, storage, |context| {
            crate::operation_result::split(
                context
                    .boxed(carried)
                    .map(Self::CarriedQuantity)
                    .map_err(Into::into),
            )
        })
    }

    /// Construct a map descriptor with its shared storage.
    pub fn map(
        map_type: MapType,
        bounds: &Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, Stop> {
        crate::value_traversal::bounded(bounds, storage, |context| {
            crate::operation_result::split((|| {
                let measure = map_type.link_measure(context)?;
                Ok(context
                    .boxed(map_type.with_measure(measure))
                    .map(Self::Map)?)
            })())
        })
    }

    /// Construct an option descriptor with its shared storage.
    pub fn option(
        payload: Self,
        bounds: &Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, Stop> {
        crate::value_traversal::bounded(bounds, storage, |context| {
            crate::operation_result::split((|| {
                let measure = payload.graph_measure(context)?;
                let link = OptionType {
                    payload,
                    measure: Some(measure),
                };
                Ok(context.boxed(link).map(Self::Option)?)
            })())
        })
    }

    pub(crate) fn collection_fixture(collection_type: CollectionType) -> Self {
        let measure = crate::value_traversal::permitting(|traversal| {
            collection_type.element().graph_measure(traversal)
        });
        Self::Collection(crate::StorageBox::new(
            collection_type.with_measure(measure),
        ))
    }
    pub(crate) fn bounded_quantity_fixture(bounded: BoundedQuantityType) -> Self {
        Self::BoundedQuantity(crate::StorageBox::new(bounded))
    }
    pub(crate) fn carried_quantity_fixture(carried: CarriedQuantityType) -> Self {
        Self::CarriedQuantity(crate::StorageBox::new(carried))
    }
    pub(crate) fn map_fixture(map_type: MapType) -> Self {
        let measure =
            crate::value_traversal::permitting(|traversal| map_type.link_measure(traversal));
        Self::Map(crate::StorageBox::new(map_type.with_measure(measure)))
    }
    pub(crate) fn option_fixture(payload: Self) -> Self {
        let measure =
            crate::value_traversal::permitting(|traversal| payload.graph_measure(traversal));
        Self::Option(crate::StorageBox::new(OptionType {
            payload,
            measure: Some(measure),
        }))
    }

    /// Evaluate exact type membership with operand and traversal admission.
    pub fn admits(
        &self,
        value: &Value,
        bounds: &Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<bool, Stop> {
        crate::value_traversal::bounded(bounds, storage, |context| {
            crate::operation_result::split((|| {
                let mut occurrences = 0;
                preflight_component(value, bounds, context, &mut occurrences)?;
                Ok(self.admits_with_traversal(value, context)?)
            })())
        })
    }

    /// Whether `value` is a member of this declared type. This is the exact
    /// predicate: a composite is admitted only when its declaration key
    /// equals the declared one, and a collection only when its declared type
    /// is this type. It is not the conformance check for a slot that can hold
    /// a descendant declaration; a caller that admits such a value by its own
    /// conformance rule stores it through the caller-admitted paths
    /// ([`OptionValue::from_admitted`], [`from_admitted_slots_fixture`],
    /// `form` and `form_grouped`). Composite, option, collection and map
    /// values carry their declared type, which must be this
    /// type; their contents were admitted at construction. An `Enum` shape
    /// admits a `Value::Enum` exactly when the shape's own ranked list agrees
    /// with the member's claimed rank for its variant: a
    /// pure lookup against the shape, no declaration lookup needed. A map
    /// value is admitted by its exact declared `MapType`. A collection admits
    /// an unavailable occurrence marker only when its kind is `Sequence`.
    #[implements("FSpec-FR-144-AC-29", "FR-410-AC-4", "FR-418-AC-1")]
    pub(crate) fn admits_fixture(&self, value: &Value) -> bool {
        crate::value_traversal::permitting(|traversal| self.admits_with_traversal(value, traversal))
    }

    #[implements("FR-410-AC-4", "FR-418-AC-1", "FR-418-AC-2", "FR-418-AC-5")]
    pub(crate) fn admits_with_traversal<'a, E>(
        &'a self,
        value: &'a Value,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<bool, crate::OperationError<E>> {
        enum Task<'a> {
            Value(&'a ValueType, &'a Value),
            Entries(&'a MapType, &'a [(Value, Value)], usize, bool),
        }
        let mut tasks = crate::value_traversal::Worklist::new();
        traversal.push_pending(&mut tasks, Task::Value(self, value))?;
        while !tasks.is_empty() {
            traversal.poll()?;
            match tasks.pop() {
                Some(Task::Value(declared, value)) => {
                    if let (Self::Map(declared), Value::Map(map)) = (declared, value) {
                        if !map.map_type().equal_with_traversal(declared, traversal)?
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
                        traversal.push_pending(
                            &mut tasks,
                            Task::Entries(declared, map.entries(), 0, false),
                        )?;
                    } else if !declared.admits_leaf_with_traversal(value, traversal)? {
                        return Ok(false);
                    }
                }
                Some(Task::Entries(declared, entries, at, mapped)) => {
                    if let Some((key, value)) = entries.get(at) {
                        traversal.push_pending(
                            &mut tasks,
                            Task::Entries(
                                declared,
                                entries,
                                if mapped { at + 1 } else { at },
                                !mapped,
                            ),
                        )?;
                        traversal.push_pending(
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
    fn admits_leaf_with_traversal<E>(
        &self,
        value: &Value,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<bool, crate::OperationError<E>> {
        traversal.poll()?;
        Ok(match (self, value) {
            (Self::Boolean, Value::Boolean(_)) | (Self::Integer, Value::Integer(_)) => true,
            (Self::Int(interval), Value::Integer(integer)) => {
                interval.contains_with_traversal(integer, traversal)?
            }
            (Self::Rational(domain), Value::Rational(rational)) => {
                domain.contains_with_traversal(rational, traversal)?
            }
            (Self::Decimal(declared), Value::Decimal(decimal)) => {
                declared.contains_with_traversal(decimal, traversal)?
            }
            (Self::Float(declared), Value::Float(float)) => float.width() == declared.width(),
            (Self::Quantity(unit), Value::Quantity(quantity)) => {
                quantity.unit().equal_with_traversal(unit, traversal)?
            }
            (Self::BoundedQuantity(bounded), Value::Quantity(quantity)) => {
                bounded.admits_with_traversal(quantity, traversal)?
            }
            (Self::Text(declared), Value::Text(text)) => text.text_type() == declared,
            (Self::String, Value::String(_)) => true,
            (Self::Bytes, Value::Bytes(_)) | (Self::JsonObject, Value::JsonObject(_)) => true,
            (Self::ClockReference, Value::ClockReference(_)) => true,
            (Self::Uuid, Value::Uuid(_)) | (Self::Timestamp, Value::Timestamp(_)) => true,
            (Self::Enum(shape), Value::Enum(member)) => {
                let mut rank = None;
                for (at, variant) in shape.variants().enumerate() {
                    traversal.poll()?;
                    if variant.equal_with_traversal(member.variant(), traversal)? {
                        rank = Some(
                            u32::try_from(at)
                                .expect("an admitted enum has fewer than u32::MAX variants"),
                        );
                        break;
                    }
                }
                rank == Some(member.rank())
            }
            (Self::Option(payload), Value::Option(option)) => option
                .payload_type()
                .equal_with_traversal(payload, traversal)?,
            (Self::Composite(declaration), Value::Composite(composite)) => composite
                .declaration()
                .compare_with_traversal(declaration, traversal)?
                .is_eq(),
            (Self::Composite(declaration), Value::Union(union)) => union
                .declaration()
                .compare_with_traversal(declaration, traversal)?
                .is_eq(),
            (Self::Collection(declared), Value::Collection(collection)) => {
                if !collection
                    .collection_type()
                    .equal_with_traversal(declared, traversal)?
                {
                    false
                } else if declared.kind() == crate::collection::CollectionKind::Sequence {
                    true
                } else {
                    let mut valid = true;
                    for element in collection.elements() {
                        traversal.poll()?;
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
                .compare_with_traversal(object_type, traversal)?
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
///   [`crate::compare_keys_fixture`]) are worklist walks.
/// - [`ValueType::admits`] follows map entries with an explicit worklist;
///   other nested values carry types checked when they were built.
///
/// filament:canonical
#[cfg_attr(verus_keep_ghost, verus_verify)]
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
    String(NativeString),
    /// A native byte sequence.
    Bytes(NativeBytes),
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

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Value {
    /// Borrow the retained decimal when this value carries one.
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        self.decimal_view() == match result {
            Some(decimal) => Some(*decimal),
            None => None,
        }
    ))]
    pub(crate) fn as_decimal(&self) -> Option<&Decimal> {
        match self {
            Self::Decimal(value) => Some(value),
            _ => None,
        }
    }
}

impl Value {
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub(crate) fn clone(&self) -> Self {
        crate::value_traversal::permitting(|traversal| self.copy_with_traversal(traversal))
    }
}

#[cfg(any(test, kani))]
impl Clone for Value {
    fn clone(&self) -> Self {
        Value::clone(self)
    }
}

#[cfg(test)]
std::thread_local! {
    pub(crate) static BYTES_COPY_CHUNKS: core::cell::Cell<usize> = const {core::cell::Cell::new(0)};
}

impl Value {
    /// Construct a native String, retaining its original, non-normalized UTF-8 bytes.
    #[implements("FR-418-AC-2", "FR-418-AC-15", "FR-418-AC-23")]
    pub fn string(
        text: &str,
        bounds: &Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, Stop> {
        NativeString::admit(text, bounds)?;
        crate::value_traversal::bounded(bounds, storage, |traversal| {
            crate::operation_result::split(
                NativeString::copy_with_traversal(text, traversal)
                    .map(Self::String)
                    .map_err(Into::into),
            )
        })
    }

    /// Construct a native Bytes value from arbitrary octets under the raw byte limit.
    #[implements("FR-418-AC-2", "FR-418-AC-15", "FR-418-AC-23")]
    pub fn bytes(
        bytes: &[u8],
        bounds: &Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, Stop> {
        NativeBytes::admit(bytes.len(), bounds)?;
        crate::value_traversal::bounded(bounds, storage, |traversal| {
            crate::operation_result::split(
                NativeBytes::copy_with_traversal(bytes, traversal)
                    .map(Self::Bytes)
                    .map_err(Into::into),
            )
        })
    }

    /// Concatenate two admitted Bytes payloads in one reserved output allocation.
    #[implements("FR-418-AC-2", "FR-418-AC-15", "FR-418-AC-23")]
    pub fn concat_bytes(
        left: &NativeBytes,
        right: &NativeBytes,
        bounds: &Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, Stop> {
        bounds.poll()?;
        let length = left.len().checked_add(right.len()).ok_or(Stop::Physical(
            crate::PhysicalStop::Capacity {
                requested: crate::Needed::Unrepresentable,
            },
        ))?;
        NativeBytes::admit(length, bounds)?;
        crate::value_traversal::bounded(bounds, storage, |traversal| {
            crate::operation_result::split(
                NativeBytes::copy_parts_with_traversal(
                    &[left.as_slice(), right.as_slice()],
                    length,
                    traversal,
                )
                .map(Self::Bytes)
                .map_err(Into::into),
            )
        })
    }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Value {
    /// Copy the value under the caller's bounds, returning an owned value
    /// that carries its retained allocation leases into subsequent constructors.
    /// Existing shared nodes retain their original storage owners.
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-15", "FR-418-AC-23")]
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        result matches Ok(copy) ==> copy.preserves_inline_decimal_copy(self),
    ))]
    pub fn checked_copy(
        &self,
        bounds: &Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, Stop> {
        let mut traversal = crate::value_traversal::owned_traversal(bounds, storage);
        let copied = self.checked_copy_with_traversal(bounds, &mut traversal);
        crate::operation_result::finish_bounded_result(crate::operation_result::split(copied))
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        result matches Ok(copy) ==> copy.preserves_inline_decimal_copy(self),
    ))]
    fn checked_copy_with_traversal<E>(
        &self,
        bounds: &Bounds,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Self, crate::operation_result::Failure<E>> {
        use crate::operation_result::{preserve_access_error, Failure};

        if let Err(stop) = bounds.poll() {
            return Err(Failure::Semantic(stop));
        }
        let occurrence = preserve_access_error(self.occ_with_traversal(traversal))?;
        let Some(count) = occurrence.to_u64() else {
            return Err(Failure::Semantic(Stop::ValueLimit {
                limit: LimitKind::ValueOccurrences,
                bound: bounds.limits().value_occurrences,
                needed: crate::Needed::Unrepresentable,
            }));
        };
        if let Err(stop) = bounds.check(LimitKind::ValueOccurrences, count) {
            return Err(Failure::Semantic(stop));
        }
        let (_, _payload) = self.retained_bytes_with_traversal(Some(bounds), traversal)?;
        preserve_access_error(self.copy_with_traversal(traversal))
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        result matches Ok(copy) ==> copy.preserves_inline_decimal_copy(self),
    ))]
    pub(crate) fn copy_with_traversal<E>(
        &self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Self, crate::OperationError<E>> {
        traversal.poll()?;
        match self {
            Self::Decimal(value) => Ok(Self::Decimal(traversal.copy_decimal(value)?)),
            _ => self.copy_other_with_traversal(traversal),
        }
    }

    // Only the Decimal branch has an inline-custody theorem here.
    #[cfg_attr(verus_keep_ghost, verus_spec)]
    #[cfg_attr(verus_keep_ghost, verifier::external_body)]
    fn copy_other_with_traversal<E>(
        &self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Self, crate::OperationError<E>> {
        Ok(match self {
            Self::UnavailableSequenceOccurrence => Self::UnavailableSequenceOccurrence,
            Self::Boolean(value) => Self::Boolean(*value),
            Self::Integer(value) => Self::Integer(traversal.copy_integer(value)?),
            Self::Rational(value) => Self::Rational(traversal.copy_rational(value)?),
            Self::Decimal(_) => unreachable!("Decimal has its own copy arm"),
            Self::Float(value) => Self::Float(*value),
            Self::Quantity(value) => Self::Quantity(traversal.copy_quantity(value)?),
            Self::Text(value) => Self::Text(value.copy_with_traversal(traversal)?),
            Self::String(value) => {
                Self::String(NativeString::copy_with_traversal(value, traversal)?)
            }
            Self::Bytes(value) => Self::Bytes(NativeBytes::copy_with_traversal(value, traversal)?),
            Self::JsonObject(value) => Self::JsonObject(value.copy_with_traversal(traversal)?),
            Self::ClockReference(value) => {
                Self::ClockReference(value.copy_with_traversal(traversal)?)
            }
            Self::Uuid(value) => Self::Uuid(*value),
            Self::Timestamp(value) => Self::Timestamp(*value),
            Self::Enum(value) => Self::Enum(value.copy_with_traversal(traversal)?),
            Self::Population(value) => Self::Population(value.clone()),
            Self::Option(value) => Self::Option(value.clone()),
            Self::Composite(value) => Self::Composite(value.clone()),
            Self::Union(value) => Self::Union(value.clone()),
            Self::Collection(value) => Self::Collection(value.clone()),
            Self::Map(value) => Self::Map(value.clone()),
            Self::Reference(value) => Self::Reference(value.copy_with_traversal(traversal)?),
        })
    }
}

impl Value {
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
    pub(crate) fn retained_bytes(&self) -> usize {
        crate::value_traversal::permitting(|traversal| {
            match self.retained_bytes_with_traversal(None, traversal) {
                Ok((bytes, _)) => Ok(bytes),
                Err(crate::operation_result::Failure::Access(error)) => Err(error),
                Err(crate::operation_result::Failure::Semantic(_)) => {
                    unreachable!("no bounds supplied")
                }
            }
        })
    }

    /// Estimate retained graph bytes with bounded traversal and operand admission.
    pub fn checked_retained_bytes(
        &self,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<usize, crate::Stop> {
        crate::value_traversal::bounded(bounds, storage, |traversal| {
            crate::operation_result::split((|| {
                bounds.poll()?;
                let count = self.occ_with_traversal(traversal)?;
                bounds.check_needed(
                    LimitKind::ValueOccurrences,
                    count
                        .to_u64()
                        .map_or(crate::Needed::Unrepresentable, crate::Needed::Exact),
                )?;
                Ok(self
                    .retained_bytes_with_traversal(Some(bounds), traversal)?
                    .0)
            })())
        })
    }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Value {
    /// Admit this value against `bounds` and reserve the bytes it retains.
    ///
    /// An aggregate carries its measure from when it was formed, so admitting
    /// it costs one comparison however deep it nests.
    #[implements("FR-379-AC-8", "FR-418-AC-23", "FR-418-AC-24")]
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        match result {
            Ok((bytes, Some(lease))) => {
                final(traversal).has_storage()
                    && bytes >= crate::verus_kernel_model::element_bytes::<Value>()
                    && lease.reserved_bytes() as int == bytes as int
            },
            Ok((bytes, None)) => {
                !final(traversal).has_storage()
                    && bytes >= crate::verus_kernel_model::element_bytes::<Value>()
            },
            Err(crate::operation_result::Failure::Semantic(stop)) => stop is Cancelled || stop is ValueLimit,
            Err(crate::operation_result::Failure::Access(_)) => true,
        }
    ))]
    pub(crate) fn retained_bytes_with_traversal<E>(
        &self,
        bounds: Option<&crate::Bounds>,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<(usize, Option<crate::StorageLease>), crate::operation_result::Failure<E>> {
        use crate::operation_result::{preserve_access_error, Failure};

        let measure = preserve_access_error(self.measure_with_traversal(traversal))?;
        if let Some(bounds) = bounds {
            if let Err(stop) = measure.check(bounds) {
                return Err(Failure::Semantic(stop));
            }
        }
        let bytes = measure.charged_value_bytes();
        let payload = preserve_access_error(traversal.workspace(bytes, 1))?;
        Ok((bytes, payload))
    }
}

impl Value {
    /// `occ(v)` of `bounded execution`: one for the value itself plus
    /// every nested occurrence, with `absent` and `null` slots counting zero
    /// and a bag occurrence counted once per multiplicity. The unavailable
    /// sequence marker contributes zero because it carries no value.
    #[implements("FSpec-FR-144-AC-29")]
    pub(crate) fn occ_fixture(&self) -> Integer {
        crate::value_traversal::permitting(|traversal| self.occ_with_traversal(traversal))
    }

    /// Return the occurrence count under the caller's occurrence and storage limits.
    pub fn occ(&self, bounds: &Bounds, storage: &crate::StorageBudget) -> Result<Integer, Stop> {
        crate::value_traversal::bounded(bounds, storage, |traversal| {
            crate::operation_result::split((|| {
                bounds.poll()?;
                let count = self.occ_with_traversal(traversal)?;
                let needed = count
                    .to_u64()
                    .map_or(crate::Needed::Unrepresentable, crate::Needed::Exact);
                bounds.check_needed(LimitKind::ValueOccurrences, needed)?;
                Ok(count)
            })())
        })
    }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Value {
    // Aggregate occurrence counts come from retained measures. Their copy
    // behavior is outside the scalar occurrence contract.
    #[cfg_attr(verus_keep_ghost, verifier::external_body)]
    fn aggregate_occ_with_traversal<E>(
        &self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Integer, crate::OperationError<E>> {
        let occurrences = match self {
            Self::Option(option) => &option.occ,
            Self::Composite(composite) => &composite.occ,
            Self::Union(union) => &union.occ,
            Self::Collection(collection) => collection.occ(),
            Self::Map(map) => map.occ(),
            _ => unreachable!("only aggregates have retained occurrence counts"),
        };
        traversal.copy_integer(occurrences)
    }
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        self.decimal_view().is_some() ==> (
            result matches Ok(count) ==> count.inline_view() == Some(1)
        )
    ))]
    pub(crate) fn occ_with_traversal<E>(
        &self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Integer, crate::OperationError<E>> {
        traversal.poll()?;
        match self {
            Self::Option(_)
            | Self::Composite(_)
            | Self::Union(_)
            | Self::Collection(_)
            | Self::Map(_) => self.aggregate_occ_with_traversal(traversal),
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
            | Self::Reference(_) => traversal.integer_units(1),
            Self::UnavailableSequenceOccurrence => traversal.integer_units(0),
        }
    }
}

/// Owned nested children awaiting destruction. Direct type/identity metadata
/// remains on the dying node and is dropped synchronously by normal field drop.
#[derive(Default)]
pub(crate) enum ValueChildren {
    #[default]
    Empty,
    Single(Option<Value>),
    Values(Vec<Value>, Option<crate::StorageLease>),
    Slots(Vec<FieldValue>),
    Entries(
        Vec<(Value, Value)>,
        Option<Value>,
        Option<crate::StorageLease>,
    ),
}

impl crate::drop_queue::PendingDrop for ValueChildren {
    type Item = Value;
    #[implements("FR-418-AC-4", "FR-418-AC-5")]
    fn pop_drop(&mut self) -> Option<Value> {
        match self {
            Self::Empty => None,
            Self::Single(value) => value.take(),
            Self::Values(values, _) => values.pop(),
            Self::Slots(slots) => loop {
                match slots.pop()? {
                    FieldValue::Present(value) => break Some(value),
                    FieldValue::Absent | FieldValue::Null => {}
                }
            },
            Self::Entries(entries, pending, _) => {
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

#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub(crate) fn value_arc_with_traversal<T: FramedValue, E>(
    mut value: T,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<ValueArc<T>, crate::OperationError<E>> {
    let layout = value_arc_layout::<T>().map_err(|_| crate::IdentityCopyError::Capacity {
        requested: usize::MAX,
    })?;
    traversal.poll()?;
    // This newly created metadata frame owns no input payload. Moving the node
    // and its existing fields into the shared block does not initialize them again.
    traversal.initialize_payload(
        crate::ValueRetention::Kept,
        core::mem::size_of::<crate::drop_queue::DropFrame<ValueChildren>>(),
    )?;
    let frame_lease = traversal.workspace(
        1,
        core::mem::size_of::<crate::drop_queue::DropFrame<ValueChildren>>(),
    )?;
    let frame_bytes = core::mem::size_of::<crate::drop_queue::DropFrame<ValueChildren>>();
    traversal.block(frame_bytes)?;
    let frame = trybox::or_drop(crate::drop_queue::DropFrame {
        pending: ValueChildren::Empty,
        next: None,
        storage: frame_lease,
    })
    .map_err(|_| crate::IdentityCopyError::Allocation {
        requested: frame_bytes,
    })?;
    *value.frame() = Some(frame);
    traversal.poll()?;
    let arc_lease = traversal.workspace(1, layout.size())?;
    if let Some(arc_lease) = arc_lease {
        let frame_storage = &mut value.frame().as_mut().expect("frame allocated").storage;
        match frame_storage {
            Some(lease) => lease.merge(arc_lease).expect("same storage owner"),
            None => *frame_storage = Some(arc_lease),
        }
    }
    traversal.block(layout.size())?;
    ValueArc::try_new(value).map_err(|_| crate::IdentityCopyError::Allocation {
        requested: layout.size(),
    })
}

impl fmt::Debug for Value {
    /// Format a compact diagnostic without traversing the retained value graph.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        #[cfg(any(test, kani))]
        {
            return DebugWriter::new(formatter)
                .write(Step::Value(self))
                .map(|_peak| ());
        }
        #[cfg(not(any(test, kani)))]
        {
            let kind = match self {
                Self::UnavailableSequenceOccurrence => "UnavailableSequenceOccurrence",
                Self::Boolean(_) => "Boolean",
                Self::Integer(_) => "Integer",
                Self::Rational(_) => "Rational",
                Self::Decimal(_) => "Decimal",
                Self::Float(_) => "Float",
                Self::Quantity(_) => "Quantity",
                Self::Text(_) => "Text",
                Self::String(_) => "String",
                Self::Bytes(_) => "Bytes",
                Self::JsonObject(_) => "JsonObject",
                Self::ClockReference(_) => "ClockReference",
                Self::Uuid(_) => "Uuid",
                Self::Timestamp(_) => "Timestamp",
                Self::Enum(_) => "Enum",
                Self::Population(_) => "Population",
                Self::Option(_) => "Option",
                Self::Composite(_) => "Composite",
                Self::Union(_) => "Union",
                Self::Collection(_) => "Collection",
                Self::Map(_) => "Map",
                Self::Reference(_) => "Reference",
            };
            formatter.debug_tuple("Value").field(&kind).finish()
        }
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
                measure: _,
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
                measure: _,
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
        measure: _,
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
#[cfg_attr(any(test, kani), derive(Clone))]

pub struct OptionValue {
    payload_type: ValueType,
    payload: Option<Value>,
    occ: Integer,
    measure: Measure,
    drop_frame: Option<Box<crate::drop_queue::DropFrame<ValueChildren>>>,
}

impl OptionValue {
    /// Construct a typed option, checking a present payload and admitting the
    /// result's occurrences and storage before publishing its shared owner.
    #[implements("FR-418-AC-2", "FR-418-AC-15", "FR-359-AC-2")]
    pub fn construct(
        payload_type: ValueType,
        payload: Option<Value>,
        bounds: &Bounds,
        storage: &crate::StorageBudget,
    ) -> Outcome<Value> {
        crate::value_traversal::bounded(bounds, storage, |context| {
            crate::operation_result::finish((|| {
                bounds.poll()?;
                bounds.check(LimitKind::ValueOccurrences, 1)?;
                if let Some(value) = &payload {
                    let count = value.occ_with_traversal(context)?;
                    let count = count.to_u64().ok_or(Stop::ValueLimit {
                        limit: LimitKind::ValueOccurrences,
                        bound: bounds.limits().value_occurrences,
                        needed: crate::Needed::Unrepresentable,
                    })?;
                    bounds.check_needed(
                        LimitKind::ValueOccurrences,
                        crate::Needed::from_size(u128::from(count) + 1),
                    )?;
                    let (_, _payload_lease) =
                        value.retained_bytes_with_traversal(Some(bounds), context)?;
                    if !payload_type.admits_with_traversal(value, context)? {
                        return Err(Stop::Semantic(crate::SemanticStop::Construction(
                            ConstructionRefusal {
                                component: Component::Payload,
                                cause: ConstructionCause::TypeMismatch,
                            },
                        ))
                        .into());
                    }
                }
                Ok(Self::from_admitted_with_traversal(
                    payload_type,
                    payload,
                    context,
                )?)
            })())
        })
    }

    /// Retain caller-admitted conformance, including a more specific
    /// declaration than the option's declared payload type.
    pub fn construct_admitted(
        payload_type: ValueType,
        payload: Option<Value>,
        bounds: &Bounds,
        storage: &crate::StorageBudget,
    ) -> Outcome<Value> {
        crate::value_traversal::bounded(bounds, storage, |context| {
            crate::operation_result::finish((|| {
                bounds.poll()?;
                bounds.check(LimitKind::ValueOccurrences, 1)?;
                let mut occurrences = 1;
                if let Some(value) = &payload {
                    preflight_component(value, bounds, context, &mut occurrences)?;
                }
                Ok(Self::from_admitted_with_traversal(
                    payload_type,
                    payload,
                    context,
                )?)
            })())
        })
    }

    /// `none` of `Option<payload_type>`.
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub(crate) fn none(payload_type: ValueType) -> Value {
        crate::value_traversal::permitting(|traversal| {
            Self::from_admitted_with_traversal(payload_type, None, traversal)
        })
    }

    /// A present payload, preserving the existing strict admission rule.
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub(crate) fn present(
        payload_type: ValueType,
        payload: Value,
    ) -> Result<Value, ConstructionRefusal> {
        crate::value_traversal::permitting(|traversal| {
            Self::present_with_traversal(payload_type, payload, traversal)
        })
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn present_with_traversal<E>(
        payload_type: ValueType,
        payload: Value,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Result<Value, ConstructionRefusal>, crate::OperationError<E>> {
        if !payload_type.admits_with_traversal(&payload, traversal)? {
            return Ok(Err(ConstructionRefusal {
                component: Component::Payload,
                cause: ConstructionCause::TypeMismatch,
            }));
        }
        Self::from_admitted_with_traversal(payload_type, Some(payload), traversal).map(Ok)
    }

    /// Move already-admitted option inputs without another admission check.
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub(crate) fn from_admitted(payload_type: ValueType, payload: Option<Value>) -> Value {
        crate::value_traversal::permitting(|traversal| {
            Self::from_admitted_with_traversal(payload_type, payload, traversal)
        })
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn from_admitted_with_traversal<E>(
        payload_type: ValueType,
        payload: Option<Value>,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Value, crate::OperationError<E>> {
        let mut occ = traversal.integer_units(1)?;
        if let Some(value) = &payload {
            let child = value.occ_with_traversal(traversal)?;
            occ = traversal.add(&occ, &child)?;
        }
        let measure = Self::measure_of(&payload_type, payload.as_ref(), &occ, traversal)?;
        value_arc_with_traversal(
            Self {
                payload_type,
                payload,
                occ,
                measure,
                drop_frame: None,
            },
            traversal,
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
#[cfg_attr(any(test, kani), derive(Clone))]
#[derive(Debug)]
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
#[cfg_attr(any(test, kani), derive(Clone))]
#[derive(Debug, Eq, PartialEq)]
pub struct FieldDeclaration {
    member: MemberId,
    name: crate::StorageBox<String>,
    value_type: ValueType,
    presence: Presence,
}

impl FieldDeclaration {
    /// The field `member` (`name: value_type` or `name: value_type?`, where
    /// `name` is a display label only -- see the struct doc comment).
    pub(crate) fn new(
        member: MemberId,
        name: impl Into<String>,
        value_type: ValueType,
        presence: Presence,
    ) -> Self {
        Self {
            member,
            name: crate::StorageBox::new(name.into()),
            value_type,
            presence,
        }
    }

    /// Construct an admitted field declaration and retain its display label.
    pub fn construct(
        member: MemberId,
        name: String,
        value_type: ValueType,
        presence: Presence,
        bounds: &Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, Stop> {
        crate::value_traversal::bounded(bounds, storage, |context| {
            crate::operation_result::split((|| {
                Ok(Self {
                    member,
                    name: crate::identity::retain_identity_text(name, bounds, context)?,
                    value_type,
                    presence,
                })
            })())
        })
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
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub(crate) fn record(
    shape: &[FieldDeclaration],
    declaration: NodeKey,
    fields: Vec<(MemberId, FieldValue)>,
) -> Result<Value, ConstructionRefusal> {
    crate::value_traversal::permitting(|traversal| {
        record_with_traversal(shape, declaration, fields, traversal)
    })
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn record_with_traversal<E>(
    shape: &[FieldDeclaration],
    declaration: NodeKey,
    fields: Vec<(MemberId, FieldValue)>,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<Result<Value, ConstructionRefusal>, crate::OperationError<E>> {
    match fill_slots_with_traversal(shape, fields, traversal)? {
        Ok(slots) => composite_with_traversal(declaration, slots, traversal).map(Ok),
        Err(error) => Ok(Err(error)),
    }
}

/// Construct a tuple of exactly the declared arity.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub(crate) fn tuple(
    shape: &[ValueType],
    declaration: NodeKey,
    positions: Vec<Value>,
) -> Result<Value, ConstructionRefusal> {
    crate::value_traversal::permitting(|traversal| {
        tuple_with_traversal(shape, declaration, positions, traversal)
    })
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-13")]
fn tuple_with_traversal<E>(
    shape: &[ValueType],
    declaration: NodeKey,
    positions: Vec<Value>,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<Result<Value, ConstructionRefusal>, crate::OperationError<E>> {
    traversal.poll()?;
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
        traversal.poll()?;
        if !value_type.admits_with_traversal(value, traversal)? {
            return Ok(refuse(
                Component::Position(position),
                ConstructionCause::TypeMismatch,
            ));
        }
    }
    let mut slots = traversal.vector::<FieldValue>(crate::ValueRetention::Kept, positions.len())?;
    for value in positions {
        traversal.poll()?;
        slots.push(FieldValue::Present(value));
    }
    composite_with_traversal(declaration, slots, traversal).map(Ok)
}

/// Crate-private semantic fixture for record evaluation order.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
#[cfg(test)]
pub(crate) fn evaluate_record_fixture(
    shape: &[FieldDeclaration],
    declaration: NodeKey,
    fields: Vec<(MemberId, FieldExpression<'_>)>,
    bounds: &Bounds,
) -> Result<Outcome<Value>, ConstructionRefusal> {
    let mut supplied = match_members(shape, fields)?;
    let mut plan = Vec::with_capacity(shape.len());
    for (index, field) in shape.iter().enumerate() {
        let expression = supplied.get_mut(index).and_then(Option::take);
        let component = || Component::Field(field.member.clone());
        match (&expression, field.presence) {
            (None, Presence::Required) => {
                return refuse(component(), ConstructionCause::MissingField)
            }
            (Some(FieldExpression::Null), Presence::Required) => {
                return refuse(component(), ConstructionCause::NullForRequiredField)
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
                match admitted(&field.value_type, expression(bounds)) {
                    Ok(value) => FieldValue::Present(value),
                    Err(stop) => return Ok(Outcome::from_stop(Err(stop))),
                }
            }
        };
        slots.push(slot);
    }
    Ok(retain_composite_fixture(
        composite(declaration, slots.into_boxed_slice()),
        bounds,
    ))
}

/// Crate-private semantic fixture for tuple evaluation order.
#[cfg(test)]
pub(crate) fn evaluate_tuple_fixture(
    shape: &[ValueType],
    declaration: NodeKey,
    positions: Vec<Deferred<'_>>,
    bounds: &Bounds,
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
        match admitted(value_type, expression(bounds)) {
            Ok(value) => slots.push(FieldValue::Present(value)),
            Err(stop) => return Ok(Outcome::from_stop(Err(stop))),
        }
    }
    Ok(retain_composite_fixture(
        composite(declaration, slots.into_boxed_slice()),
        bounds,
    ))
}

/// Evaluate a union payload under one operand/result and live-storage contract.
pub fn evaluate_union(
    shape: &[ValueType],
    member: UnionMember,
    payload: Vec<Deferred<'_>>,
    bounds: &Bounds,
    storage: &crate::StorageBudget,
) -> Outcome<Value> {
    crate::value_traversal::bounded(bounds, storage, |context| {
        crate::operation_result::finish((|| {
            bounds.poll()?;
            check_union_arity(shape, payload.len())
                .map_err(|error| Stop::Semantic(crate::SemanticStop::Construction(error)))?;
            let _source =
                context.workspace(payload.capacity(), core::mem::size_of::<Deferred<'_>>())?;
            let lease = context.workspace(shape.len(), core::mem::size_of::<Value>())?;
            let mut values = context.vector(crate::ValueRetention::Kept, shape.len())?;
            let mut occurrences = 1_u128;
            bounds.check(LimitKind::ValueOccurrences, 1)?;
            for (value_type, expression) in shape.iter().zip(payload) {
                let value =
                    evaluate_component(value_type, expression, bounds, context, &mut occurrences)?;
                values.push(value);
            }
            let result = UnionValue::from_admitted_with_traversal(member, values, context)?;
            Ok(attach_composite_storage(result, lease))
        })())
    })
}

/// Evaluate record fields in declaration order after structural admission.
pub fn evaluate_record(
    shape: &[FieldDeclaration],
    declaration: NodeKey,
    fields: Vec<(MemberId, FieldExpression<'_>)>,
    bounds: &Bounds,
    storage: &crate::StorageBudget,
) -> Outcome<Value> {
    crate::value_traversal::bounded(bounds, storage, |context| {
        crate::operation_result::finish((|| {
            bounds.poll()?;
            bounds.check(LimitKind::ValueOccurrences, 1)?;
            let _source = context.workspace(
                fields.capacity(),
                core::mem::size_of::<(MemberId, FieldExpression<'_>)>(),
            )?;
            let _index = context.workspace(
                shape.len(),
                core::mem::size_of::<Option<FieldExpression<'_>>>(),
            )?;
            let mut supplied = match_members_with_traversal(shape, fields, context)?
                .map_err(|error| Stop::Semantic(crate::SemanticStop::Construction(error)))?;
            for (field, expression) in shape.iter().zip(&supplied) {
                context.poll()?;
                let cause = match (expression, field.presence) {
                    (None, Presence::Required) => Some(ConstructionCause::MissingField),
                    (Some(FieldExpression::Null), Presence::Required) => {
                        Some(ConstructionCause::NullForRequiredField)
                    }
                    _ => None,
                };
                if let Some(cause) = cause {
                    return Err(Stop::Semantic(crate::SemanticStop::Construction(
                        ConstructionRefusal {
                            component: Component::Field(field.member.copy_with_traversal(context)?),
                            cause,
                        },
                    ))
                    .into());
                }
            }
            let lease = context.workspace(shape.len(), core::mem::size_of::<FieldValue>())?;
            let mut slots = context.vector(crate::ValueRetention::Kept, shape.len())?;
            let mut occurrences = 1_u128;
            for (index, field) in shape.iter().enumerate() {
                context.poll()?;
                let slot = match supplied[index].take() {
                    None => FieldValue::Absent,
                    Some(FieldExpression::Null) => FieldValue::Null,
                    Some(FieldExpression::Evaluate(expression)) => {
                        FieldValue::Present(evaluate_component(
                            &field.value_type,
                            expression,
                            bounds,
                            context,
                            &mut occurrences,
                        )?)
                    }
                };
                slots.push(slot);
            }
            let result = composite_with_traversal(declaration, slots, context)?;
            Ok(attach_composite_storage(result, lease))
        })())
    })
}

/// Evaluate tuple positions with admitted source, pending and retained storage.
pub fn evaluate_tuple(
    shape: &[ValueType],
    declaration: NodeKey,
    positions: Vec<Deferred<'_>>,
    bounds: &Bounds,
    storage: &crate::StorageBudget,
) -> Outcome<Value> {
    crate::value_traversal::bounded(bounds, storage, |context| {
        crate::operation_result::finish((|| {
            bounds.poll()?;
            bounds.check(LimitKind::ValueOccurrences, 1)?;
            if shape.len() != positions.len() {
                return Err(Stop::Semantic(crate::SemanticStop::Construction(
                    ConstructionRefusal {
                        component: Component::Value,
                        cause: ConstructionCause::WrongArity {
                            declared: shape.len(),
                            supplied: positions.len(),
                        },
                    },
                ))
                .into());
            }
            let _source =
                context.workspace(positions.capacity(), core::mem::size_of::<Deferred<'_>>())?;
            let lease = context.workspace(shape.len(), core::mem::size_of::<FieldValue>())?;
            let mut slots = context.vector(crate::ValueRetention::Kept, shape.len())?;
            let mut occurrences = 1_u128;
            for (value_type, expression) in shape.iter().zip(positions) {
                let value =
                    evaluate_component(value_type, expression, bounds, context, &mut occurrences)?;
                slots.push(FieldValue::Present(value));
            }
            let result = composite_with_traversal(declaration, slots, context)?;
            Ok(attach_composite_storage(result, lease))
        })())
    })
}

fn evaluate_component<E>(
    value_type: &ValueType,
    expression: Deferred<'_>,
    bounds: &Bounds,
    context: &mut crate::value_traversal::Traversal<'_, E>,
    occurrences: &mut u128,
) -> Result<Value, crate::operation_result::Failure<E>> {
    bounds.poll()?;
    let value = expression(bounds).into_stop()?;
    bounds.poll()?;
    preflight_component(&value, bounds, context, occurrences)?;
    if !value_type.admits_with_traversal(&value, context)? {
        return Err(
            Stop::Semantic(crate::SemanticStop::Refused(Refusal::CheckedInvariant {
                cause: CheckedInvariantCause::DeferredResultNotAdmitted,
            }))
            .into(),
        );
    }
    Ok(value)
}

pub(crate) fn preflight_component<E>(
    value: &Value,
    bounds: &Bounds,
    context: &mut crate::value_traversal::Traversal<'_, E>,
    occurrences: &mut u128,
) -> Result<(), crate::operation_result::Failure<E>> {
    bounds.poll()?;
    let count = value.occ_with_traversal(context)?;
    let count = count.to_u64().ok_or_else(|| Stop::ValueLimit {
        limit: LimitKind::ValueOccurrences,
        bound: bounds.limits().value_occurrences,
        needed: crate::Needed::Unrepresentable,
    })?;
    *occurrences += u128::from(count);
    bounds.check_needed(
        LimitKind::ValueOccurrences,
        crate::Needed::from_size(*occurrences),
    )?;
    let (_, _payload) = value.retained_bytes_with_traversal(Some(bounds), context)?;
    Ok(())
}

fn attach_composite_storage(mut value: Value, lease: Option<crate::StorageLease>) -> Value {
    if let Some(lease) = lease {
        let frame = match &mut value {
            Value::Composite(arc) => ValueArc::get_mut(arc).expect("new composite").frame(),
            Value::Union(arc) => ValueArc::get_mut(arc).expect("new union").frame(),
            _ => unreachable!("composite result"),
        };
        let storage = &mut frame.as_mut().expect("new result frame").storage;
        match storage {
            Some(previous) => previous.merge(lease).expect("same storage owner"),
            None => *storage = Some(lease),
        }
    }
    value
}

/// A deferred expression: it runs only when construction reaches it.
pub type Deferred<'a> = Box<dyn FnOnce(&Bounds) -> Outcome<Value> + 'a>;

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
    if value_type.admits_fixture(&value) {
        Ok(value)
    } else {
        Err(Stop::Semantic(crate::SemanticStop::Refused(
            Refusal::CheckedInvariant {
                cause: CheckedInvariantCause::DeferredResultNotAdmitted,
            },
        )))
    }
}

/// Crate-private fixture result finishing after the occurrence check.
#[cfg(test)]
pub(crate) fn retain_composite_fixture(value: Value, bounds: &Bounds) -> Outcome<Value> {
    Outcome::from_stop(retain_composite_stop(value, bounds))
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn retain_composite_stop(value: Value, bounds: &Bounds) -> Result<Value, Stop> {
    crate::value_traversal::permitting(|traversal| {
        crate::operation_result::split(retain_composite_with_traversal(value, bounds, traversal))
    })
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn retain_composite_with_traversal<E>(
    value: Value,
    bounds: &Bounds,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<Value, crate::operation_result::Failure<E>> {
    let occ = value.occ_with_traversal(traversal)?;
    let size = traversal.copy_integer(&occ)?;
    Bounds::admit_with_traversal(
        bounds,
        SizeChecks::new().exact_size(LimitKind::ValueOccurrences, size),
        traversal,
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
#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn match_members<T>(
    declared: &[FieldDeclaration],
    supplied: Vec<(MemberId, T)>,
) -> Result<Vec<Option<T>>, ConstructionRefusal> {
    crate::value_traversal::permitting(|traversal| {
        match_members_with_traversal(declared, supplied, traversal)
    })
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-13")]
fn match_members_with_traversal<T, E>(
    declared: &[FieldDeclaration],
    supplied: Vec<(MemberId, T)>,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<Result<Vec<Option<T>>, ConstructionRefusal>, crate::OperationError<E>> {
    let mut by_member =
        traversal.vector::<Option<T>>(crate::ValueRetention::Temporary, declared.len())?;
    for _ in declared {
        traversal.poll()?;
        by_member.push(None);
    }
    for (member, entry) in supplied {
        traversal.poll()?;
        let mut position = None;
        for (index, field) in declared.iter().enumerate() {
            traversal.poll()?;
            if field.member.same_with_traversal(&member, traversal)? {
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
        traversal.poll()?;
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
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub(crate) fn fill_slots(
    declared: &[FieldDeclaration],
    supplied: Vec<(MemberId, FieldValue)>,
) -> Result<Box<[FieldValue]>, ConstructionRefusal> {
    crate::value_traversal::permitting(|traversal| {
        fill_slots_with_traversal(declared, supplied, traversal)
    })
    .map(Vec::into_boxed_slice)
}
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-13")]
fn fill_slots_with_traversal<E>(
    declared: &[FieldDeclaration],
    supplied: Vec<(MemberId, FieldValue)>,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<Result<Vec<FieldValue>, ConstructionRefusal>, crate::OperationError<E>> {
    let mut by_member = match match_members_with_traversal(declared, supplied, traversal)? {
        Ok(entries) => entries,
        Err(error) => return Ok(Err(error)),
    };
    let mut slots = traversal.vector::<FieldValue>(crate::ValueRetention::Kept, declared.len())?;
    for (index, field) in declared.iter().enumerate() {
        traversal.poll()?;
        let slot = by_member
            .get_mut(index)
            .and_then(Option::take)
            .unwrap_or(FieldValue::Absent);
        let cause = match (&slot, field.presence) {
            (FieldValue::Absent, Presence::Required) => Some(ConstructionCause::MissingField),
            (FieldValue::Null, Presence::Required) => Some(ConstructionCause::NullForRequiredField),
            (FieldValue::Present(value), _) => {
                if field.value_type.admits_with_traversal(value, traversal)? {
                    None
                } else {
                    Some(ConstructionCause::TypeMismatch)
                }
            }
            _ => None,
        };
        if let Some(cause) = cause {
            return Ok(refuse(
                Component::Field(field.member.copy_with_traversal(traversal)?),
                cause,
            ));
        }
        slots.push(slot);
    }
    Ok(Ok(slots))
}

/// Count every present slot through the native numeric owner.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn slots_occ_with_traversal<E>(
    slots: &[FieldValue],
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<Integer, crate::OperationError<E>> {
    let mut occ = traversal.integer_units(1)?;
    for slot in slots {
        traversal.poll()?;
        if let FieldValue::Present(value) = slot {
            let child = value.occ_with_traversal(traversal)?;
            occ = traversal.add(&occ, &child)?;
        }
    }
    Ok(occ)
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn composite(declaration: NodeKey, slots: Box<[FieldValue]>) -> Value {
    crate::value_traversal::permitting(|traversal| {
        composite_with_traversal(declaration, slots.into_vec(), traversal)
    })
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub(crate) fn composite_with_traversal<E>(
    declaration: NodeKey,
    slots: Vec<FieldValue>,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<Value, crate::OperationError<E>> {
    let occ = slots_occ_with_traversal(&slots, traversal)?;
    let measure =
        CompositeValue::measure_of(&declaration, &slots, slots.capacity(), &occ, traversal)?;
    value_arc_with_traversal(
        CompositeValue {
            declaration,
            slots,
            occ,
            measure,
            drop_frame: None,
        },
        traversal,
    )
    .map(Value::Composite)
}

/// Move already-admitted boxed slots, preserving the original public shape.
#[implements("FR-418-AC-9")]
pub(crate) fn from_admitted_slots_fixture(declaration: NodeKey, slots: Box<[FieldValue]>) -> Value {
    composite(declaration, slots)
}

/// Retain already conforming slots in declaration order with bounded admission.
#[implements("FR-418-AC-9")]
pub fn from_admitted_slots(
    declaration: NodeKey,
    slots: Box<[FieldValue]>,
    bounds: &Bounds,
    storage: &crate::StorageBudget,
) -> Outcome<Value> {
    from_admitted_vec(declaration, slots.into_vec(), bounds, storage)
}

/// Retain already conforming slots supplied as a vector in declaration order.
#[implements("FR-418-AC-9")]
pub fn from_admitted_slots_vec(
    declaration: NodeKey,
    slots: Vec<FieldValue>,
    bounds: &Bounds,
    storage: &crate::StorageBudget,
) -> Outcome<Value> {
    from_admitted_vec(declaration, slots, bounds, storage)
}

/// Retain already conforming values supplied as a vector in declaration order.
///
/// The vector moves into the composite constructor, which charges its actual
/// capacity under `storage` while preserving the original bounds and polling.
#[implements("FR-418-AC-9")]
pub fn from_admitted_vec(
    declaration: NodeKey,
    slots: Vec<FieldValue>,
    bounds: &Bounds,
    storage: &crate::StorageBudget,
) -> Outcome<Value> {
    CompositeValue::construct_admitted(declaration, slots, bounds, storage)
}

/// A record or tuple value.
#[cfg_attr(any(test, kani), derive(Clone))]

pub struct CompositeValue {
    declaration: NodeKey,
    slots: Vec<FieldValue>,
    occ: Integer,
    measure: Measure,
    drop_frame: Option<Box<crate::drop_queue::DropFrame<ValueChildren>>>,
}

impl CompositeValue {
    /// The declaration node key.
    /// Retain already-conforming slots supplied in declared order.
    pub(crate) fn construct_admitted(
        declaration: NodeKey,
        slots: Vec<FieldValue>,
        bounds: &Bounds,
        storage: &crate::StorageBudget,
    ) -> Outcome<Value> {
        crate::value_traversal::bounded(bounds, storage, |context| {
            crate::operation_result::finish((|| {
                bounds.poll()?;
                bounds.check(LimitKind::ValueOccurrences, 1)?;
                let lease =
                    context.workspace(slots.capacity(), core::mem::size_of::<FieldValue>())?;
                let mut occurrences = 1;
                for slot in &slots {
                    bounds.poll()?;
                    if let FieldValue::Present(value) = slot {
                        preflight_component(value, bounds, context, &mut occurrences)?;
                    }
                }
                let result = composite_with_traversal(declaration, slots, context)?;
                Ok(attach_composite_storage(result, lease))
            })())
        })
    }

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
        self.ordered
            .cmp(&other.ordered)
            .then_with(|| self.variants.as_slice().cmp(other.variants.as_slice()))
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
        #[cfg(any(test, kani))]
        {
            return formatter
                .debug_struct("OptionValue")
                .field("payload_type", &self.payload_type)
                .field("payload", &self.payload)
                .field("occ", &self.occ)
                .finish();
        }
        #[cfg(not(any(test, kani)))]
        {
            formatter
                .debug_struct("OptionValue")
                .field("present", &self.payload.is_some())
                .finish()
        }
    }
}

impl fmt::Debug for CompositeValue {
    #[implements("FR-262-AC-2")]
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        #[cfg(any(test, kani))]
        {
            return formatter
                .debug_struct("CompositeValue")
                .field("declaration", &self.declaration)
                .field("slots", &self.slots)
                .field("occ", &self.occ)
                .finish();
        }
        #[cfg(not(any(test, kani)))]
        {
            formatter
                .debug_struct("CompositeValue")
                .field("slot_count", &self.slots.len())
                .finish()
        }
    }
}

#[cfg(test)]
mod tests {
    use alloc::borrow::ToOwned;

    use ix_trace_rs::trace;

    use super::*;
    use crate::ValueLimits;

    fn uuid(text: &str) -> Value {
        Value::Uuid(Uuid::from_canonical_text(text).expect("canonical UUID"))
    }

    fn timestamp(text: &str) -> Value {
        Value::Timestamp(Timestamp::from_canonical_text_fixture(text).expect("canonical Timestamp"))
    }

    #[trace("TC-927", "FR-379-AC-8")]
    #[test]
    fn retained_bytes_accounts_nested_storage_and_occurrences() {
        let mut string = String::with_capacity(96);
        string.push_str("leaf");
        let string_capacity = string.capacity();
        assert_eq!(
            Value::String(string.into()).retained_bytes(),
            core::mem::size_of::<Value>().saturating_add(string_capacity)
        );

        let mut bytes = Vec::with_capacity(128);
        bytes.extend_from_slice(b"payload");
        let byte_capacity = bytes.capacity();
        assert_eq!(
            Value::Bytes(bytes.into()).retained_bytes(),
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
        let text = crate::text::admit_text(
            &payload,
            &text_type,
            &mut generous_meter(),
            &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
        )
        .completed()
        .expect("source payload is admitted");
        let text_bytes = Value::Text(text).retained_bytes();
        assert!(text_bytes >= core::mem::size_of::<Value>() + 7 + 15 + 7);

        let declaration = NodeKey::fixture(9);
        let inner_type = crate::collection::CollectionType::new(
            crate::collection::CollectionKind::Sequence,
            ValueType::String,
            None,
        );
        let strings = crate::collection::from_admitted(
            inner_type,
            vec![Value::String(String::from("shared").into())],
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
        let shared = from_admitted_slots_fixture(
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

        let mut shallow = Value::String(String::from("leaf").into());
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

    /// Native types admit their own payload and reject existing and crossed kinds.
    #[trace("TC-918", "FR-370-AC-1", "FR-370-AC-5")]
    #[test]
    fn native_type_admission_has_no_alias() {
        let uuid = uuid("00112233-4455-6677-8899-aabbccddeeff");
        let timestamp = timestamp("1");
        assert!(ValueType::Uuid.admits_fixture(&uuid));
        assert!(ValueType::Timestamp.admits_fixture(&timestamp));
        assert!(!ValueType::Uuid.admits_fixture(&timestamp));
        assert!(!ValueType::Timestamp.admits_fixture(&uuid));
        assert!(!ValueType::Integer.admits_fixture(&timestamp));
        assert!(!ValueType::Uuid.admits_fixture(&Value::Integer(Integer::one())));
        assert!(!ValueType::Timestamp.admits_fixture(&Value::Integer(Integer::one())));
        let text_type =
            TextType::new(0, 10, crate::text::TextProfile::UnicodeScalars).expect("bounds");
        let text = crate::text::admit_text(
            &crate::text::TextPayload::from_utf8_unbounded(b"hi").expect("UTF-8"),
            &text_type,
            &mut generous_meter(),
            &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
        )
        .completed()
        .expect("admitted text");
        let text = Value::Text(text);
        assert!(!ValueType::Uuid.admits_fixture(&text));
        assert!(!ValueType::Timestamp.admits_fixture(&text));
        assert!(ValueType::Text(text_type).admits_fixture(&text));
        let object_type = EffectiveId::fixture(6);
        let reference = Value::Reference(ObjectReference::new(
            crate::identity::UniverseId::fixture(5),
            object_type.clone(),
            crate::identity::ObjectId::new("o-1").expect("non-empty"),
        ));
        assert!(!ValueType::Uuid.admits_fixture(&reference));
        assert!(!ValueType::Timestamp.admits_fixture(&reference));
        assert!(ValueType::Reference(object_type).admits_fixture(&reference));
    }

    #[trace("FR-418-AC-2", "FR-418-AC-15", "FSpec-FR-322-AC-103")]
    #[test]
    fn bytes_concat_admits_one_output_and_preserves_octet_order() {
        let bounds = generous_meter();
        let inputs = crate::StorageBudget::new(crate::StorageClass::Workspace, 16);
        let (Value::Bytes(left), Value::Bytes(right)) = (
            Value::bytes(&[0x00, 0x80], &bounds, &inputs).unwrap(),
            Value::bytes(&[0xff], &bounds, &inputs).unwrap(),
        ) else {
            panic!("the inputs are admitted Bytes");
        };

        let output = crate::StorageBudget::new(crate::StorageClass::Workspace, 3);
        let joined = Value::concat_bytes(&left, &right, &bounds, &output).unwrap();
        assert!(matches!(&joined, Value::Bytes(bytes) if bytes.as_slice() == [0x00, 0x80, 0xff]));
        assert_eq!(output.live(), 3);
        drop(joined);
        assert_eq!(output.live(), 0);

        let too_short = Bounds::new(
            ValueLimits {
                text_input_bytes: 2,
                ..*bounds.limits()
            },
            crate::Cancel::new(),
        );
        let no_space = crate::StorageBudget::new(crate::StorageClass::Workspace, 0);
        assert!(matches!(
            Value::concat_bytes(&left, &right, &too_short, &no_space),
            Err(Stop::ValueLimit {
                limit: LimitKind::TextInputBytes,
                bound: 2,
                needed: crate::Needed::Exact(3)
            })
        ));
        assert!(matches!(
            Value::concat_bytes(&left, &right, &bounds, &no_space),
            Err(Stop::Physical(crate::PhysicalStop::WorkspaceLimit { .. }))
        ));
    }

    /// FR-149-AC-23/24: Bytes and JsonObject are distinct admitted scalar kinds.
    #[trace("FSpec-FR-149-AC-23", "FSpec-FR-149-AC-24")]
    #[test]
    #[cfg(feature = "json-object")]
    fn bytes_and_json_object_admission_is_kind_specific() {
        let bytes = Value::Bytes(vec![0x00, 0xff].into());
        let json_object = Value::JsonObject(
            JsonObject::from_json_text(
                "{\"a\":1}",
                &crate::Bounds::new(
                    crate::ValueLimits {
                        integer_bits: 8192,
                        decimal_digits: 4096,
                        scale_expansion: 4096,
                        text_input_bytes: 16384,
                        text_scalars: 8192,
                        normalized_scalars: 8192,
                        unit_edges: 1024,
                        value_occurrences: 8192,
                    },
                    crate::Cancel::new(),
                ),
                &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 24),
            )
            .expect("valid JSON value"),
        );

        assert!(ValueType::Bytes.admits_fixture(&bytes));
        assert!(ValueType::JsonObject.admits_fixture(&json_object));
        assert!(!ValueType::Bytes.admits_fixture(&json_object));
        assert!(!ValueType::JsonObject.admits_fixture(&bytes));
        assert!(!ValueType::String.admits_fixture(&bytes));
        assert!(!ValueType::Bytes.admits_fixture(&Value::String("00ff".to_owned().into())));
        assert_eq!(ValueType::Bytes, ValueType::Bytes.clone());
        assert_ne!(ValueType::Bytes, ValueType::JsonObject);
        assert_eq!(bytes.occ_fixture(), Integer::one());
        assert_eq!(json_object.occ_fixture(), Integer::one());
    }

    /// TC-992: String is an unbounded scalar-sequence leaf distinct from
    /// profile-bounded Text and from the canonical UUID spelling.
    #[trace("TC-992", "FR-056-AC-23")]
    #[test]
    fn native_string_admission_and_display_are_distinct_from_text() {
        let value = Value::String("e\u{301}".to_owned().into());
        let text_type =
            TextType::new(0, 8, crate::text::TextProfile::Nfc).expect("valid text bounds");
        let text = crate::text::admit_text(
            &crate::text::TextPayload::from_utf8_unbounded("e\u{301}".as_bytes()).expect("UTF-8"),
            &text_type,
            &mut generous_meter(),
            &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
        )
        .completed()
        .expect("NFC text admission normalizes its payload");

        assert!(ValueType::String.admits_fixture(&value));
        assert!(!ValueType::String.admits_fixture(&Value::Text(text.clone())));
        assert!(!ValueType::Text(text_type).admits_fixture(&value));
        assert_eq!(format!("{:?}", ValueType::String), "String");
        assert_eq!(format!("{:?}", value), format!("String({:?})", "e\u{301}"),);
        assert_eq!(text.retained(), "é");
    }

    /// String also follows the iterative Debug path when nested.
    #[trace("TC-992", "FR-056-AC-23")]
    #[test]
    fn nested_native_string_debug_matches_the_derived_format() {
        let value = from_admitted_slots_fixture(
            NodeKey::fixture(9),
            vec![FieldValue::Present(Value::String(
                "e\u{301}".to_owned().into(),
            ))]
            .into_boxed_slice(),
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
        let text = crate::text::admit_text(
            &crate::text::TextPayload::from_utf8_unbounded(b"hi").expect("UTF-8"),
            &text_type,
            &mut generous_meter(),
            &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
        )
        .completed()
        .expect("admitted text");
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
            OptionValue::none(ValueType::option_fixture(ValueType::Boolean)),
            from_admitted_slots_fixture(key, vec![FieldValue::Absent].into_boxed_slice()),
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
                        crate::equality::plan_equality(
                            first,
                            second,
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
                        ),
                        Err(crate::Stop::Semantic(crate::SemanticStop::Refused(
                            Refusal::CheckedInvariant {
                                cause: CheckedInvariantCause::ValueKindMismatch,
                            }
                        )))
                    );
                    assert_eq!(crate::key::compare_keys_fixture(first, second), None);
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
        for (left, right) in pairs {
            let plan = crate::equality::plan_equality(
                &left,
                &right,
                &crate::Bounds::new(
                    crate::ValueLimits {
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
                ),
                &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
            )
            .expect("same kind");
            assert!(!plan);
            let mut meter = generous_meter();
            assert!(!crate::equality::planned_equality(
                &left,
                &right,
                &mut meter,
                &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30)
            )
            .completed()
            .expect("charged comparison"));
        }
        let mut boolean_meter = generous_meter();
        assert!(crate::equality::planned_equality(
            &Value::Boolean(true),
            &Value::Boolean(true),
            &mut boolean_meter,
            &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30)
        )
        .completed()
        .expect("charged Boolean control"));
        for value in [uuid("00000000-0000-0000-0000-000000000000"), timestamp("0")] {
            let plan = crate::equality::plan_equality(
                &value,
                &value,
                &crate::Bounds::new(
                    crate::ValueLimits {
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
                ),
                &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
            )
            .expect("same kind");
            assert!(plan);
            let mut meter = generous_meter();
            assert!(crate::equality::planned_equality(
                &value,
                &value,
                &mut meter,
                &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30)
            )
            .completed()
            .expect("charged comparison"));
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
                crate::key::compare_keys_fixture(&left, &right),
                Some(Ordering::Less)
            );
            assert_eq!(
                crate::key::compare_keys_fixture(&right, &left),
                Some(Ordering::Greater)
            );
            assert_eq!(
                crate::key::compare_keys_fixture(&left, &left),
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
            &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
        )
        .completed()
        .expect("formed set");
        let reversed = crate::collection::form(
            &set_type,
            vec![timestamp("10"), timestamp("2")],
            &mut generous_meter(),
            &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
        )
        .completed()
        .expect("formed set");
        assert_eq!(
            crate::key::compare_keys_fixture(&first, &reversed),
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
        let text = crate::text::admit_text(
            &crate::text::TextPayload::from_utf8_unbounded(b"hi").expect("UTF-8"),
            &text_type,
            &mut generous_meter(),
            &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
        )
        .completed()
        .expect("admitted text");
        let object_type = EffectiveId::fixture(6);
        let reference = ObjectReference::new(
            crate::identity::UniverseId::fixture(5),
            object_type.clone(),
            crate::identity::ObjectId::new("o-1").expect("non-empty"),
        );
        let option_type = ValueType::option_fixture(ValueType::Boolean);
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
                ValueType::collection_fixture(set_type.clone()),
                crate::collection::from_admitted(set_type, vec![Value::Boolean(true)]),
                Integer::from(2_i64),
                (5, 2, 8, 1),
            ),
        ];
        for (value_type, value, expected_occ, _expected_charges) in controls {
            assert!(value_type.admits_fixture(&value));
            assert_eq!(value.occ_fixture(), expected_occ);
            assert_eq!(
                crate::key::compare_keys_fixture(&value, &value),
                Some(core::cmp::Ordering::Equal)
            );
            let mut meter = generous_meter();
            assert!(crate::equality::planned_equality(
                &value,
                &value,
                &mut meter,
                &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30)
            )
            .completed()
            .expect("charged comparison"));
        }
    }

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

    /// Admission count, maximum value occurrence size, work, and retained result units.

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
        let outcome =
            evaluate_record_fixture(&shape, NodeKey::fixture(2), fields, &mut generous_meter())
                .expect("field shape is valid before deferred evaluation");
        assert!(matches!(
            outcome,
            Outcome::Stopped(crate::Stop::Semantic(crate::SemanticStop::Refused(
                Refusal::CheckedInvariant {
                    cause: CheckedInvariantCause::DeferredResultNotAdmitted,
                }
            )))
        ));
    }

    /// Trace: FR-369-AC-2
    #[test]
    fn deferred_tuple_position_outside_its_type_reports_exact_cause() {
        let positions: Vec<Deferred<'_>> =
            vec![Box::new(|_| Outcome::Completed(Value::Boolean(true)))];
        let outcome = evaluate_tuple_fixture(
            &[ValueType::Integer],
            NodeKey::fixture(2),
            positions,
            &mut generous_meter(),
        )
        .expect("arity is valid before deferred evaluation");
        assert!(matches!(
            outcome,
            Outcome::Stopped(crate::Stop::Semantic(crate::SemanticStop::Refused(
                Refusal::CheckedInvariant {
                    cause: CheckedInvariantCause::DeferredResultNotAdmitted,
                }
            )))
        ));
    }

    /// `ValueType::Boolean` admits only `Value::Boolean`, refusing
    /// a value of another kind.
    #[test]
    fn admits_checks_the_matching_variant_only() {
        assert!(ValueType::Boolean.admits_fixture(&Value::Boolean(true)));
        assert!(!ValueType::Boolean.admits_fixture(&Value::Integer(Integer::one())));
    }

    /// TC-297 (FR-089-AC-6): kernel `admits` refuses every population pair;
    /// the declared-maximum comparison is the caller layer's.
    #[trace("TC-297", "FR-089-AC-6")]
    #[test]
    fn admits_refuses_a_population_pair() {
        assert!(!ValueType::Population(Some(5))
            .admits_fixture(&Value::Population(PopulationId::fixture(1))));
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
        assert!(shape.admits_fixture(&Value::Enum(EnumMember::new(in_shape.clone(), 0))));
        assert!(!shape.admits_fixture(&Value::Enum(EnumMember::new(out_of_shape, 0))));
        assert!(!ValueType::Boolean.admits_fixture(&Value::Enum(EnumMember::new(in_shape, 0))));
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
        assert!(shape.admits_fixture(&Value::Enum(EnumMember::new(first.clone(), 0))));
        assert!(shape.admits_fixture(&Value::Enum(EnumMember::new(second.clone(), 1))));
        assert!(!shape.admits_fixture(&Value::Enum(EnumMember::new(first, 1))));
        assert!(!shape.admits_fixture(&Value::Enum(EnumMember::new(second, 0))));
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
        use crate::collection::{form_collection, CollectionKind, CollectionType};
        use crate::ValueLimits;

        let mut meter = Bounds::new(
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
        );
        let collection_type =
            CollectionType::new(CollectionKind::Set, ValueType::Enum(shape.clone()), None);
        let occurrences = members
            .iter()
            .map(|variant| {
                let rank = shape.rank(variant).expect("a variant of the shape");
                Value::Enum(EnumMember::new(variant.clone(), rank))
            })
            .collect();
        let value = form_collection(
            &collection_type,
            occurrences,
            &mut meter,
            &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
        )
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
        assert_eq!(value.occ_fixture(), Integer::one().add(&Integer::one()));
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

    /// `evaluate_record_fixture` runs a deferred field expression
    /// and completes with `composite.result-retain` charged (`evaluate_record_fixture`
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
        let outcome = evaluate_record_fixture(&shape, NodeKey::fixture(2), fields, &mut meter)
            .expect("declared fields match");
        let value = outcome.completed().expect("charges available");
        assert_eq!(value.occ_fixture(), Integer::one().add(&Integer::one()));
    }

    /// `evaluate_tuple_fixture` runs deferred positional
    /// expressions in position order and completes (`evaluate_tuple_fixture` had no
    /// test before this).
    #[test]
    fn evaluate_tuple_completes_from_deferred_positions() {
        let shape = vec![ValueType::Integer];
        let mut meter = generous_meter();
        let positions: Vec<Deferred<'_>> = vec![Box::new(|_meter| {
            Outcome::Completed(Value::Integer(Integer::one()))
        })];
        let outcome = evaluate_tuple_fixture(&shape, NodeKey::fixture(1), positions, &mut meter)
            .expect("declared arity matches");
        let value = outcome.completed().expect("charges available");
        assert_eq!(value.occ_fixture(), Integer::one().add(&Integer::one()));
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
        let none = OptionValue::none(ValueType::option_fixture(ValueType::Boolean));
        let half = Rational::new(Integer::one(), Integer::from(2_i64)).expect("non-zero");
        let text_type =
            TextType::new(0, 10, crate::text::TextProfile::UnicodeScalars).expect("bounds");
        let text = crate::text::admit_text(
            &crate::text::TextPayload::from_utf8_unbounded(b"hi").expect("utf-8"),
            &text_type,
            &mut generous_meter(),
            &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
        )
        .completed()
        .expect("admitted");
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
        let leaf_node = from_admitted_slots_fixture(
            key.clone(),
            vec![FieldValue::Present(Value::Boolean(true))].into_boxed_slice(),
        );
        let nodes = crate::collection::from_admitted(node_sequence.clone(), vec![leaf_node]);
        let nested =
            OptionValue::from_admitted(ValueType::collection_fixture(node_sequence), Some(nodes));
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
        [
            from_admitted_slots_fixture(key, slots.into_boxed_slice()),
            nested,
        ]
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
        assert!(alternate
            .starts_with("Composite(\n    CompositeValue {\n        declaration: NodeKey("));
        assert!(alternate.contains("            Absent,\n            Null,"));
        assert!(alternate
            .contains("                Collection(\n                    CollectionValue {"));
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
        assert!(alternate_option
            .ends_with("        occ: Integer(\n            4,\n        ),\n    },\n)"));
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
            from_admitted_slots_fixture(node.clone(), vec![FieldValue::Absent].into_boxed_slice());
        let mut level = 1;
        while level < DEEP {
            let sequence = crate::collection::from_admitted(sequence_type.clone(), vec![value]);
            let next = OptionValue::from_admitted(
                ValueType::collection_fixture(sequence_type.clone()),
                Some(sequence),
            );
            value = from_admitted_slots_fixture(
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
                crate::key::compare_keys_fixture(&value, &clone),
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
            let parent = from_admitted_slots_fixture(
                NodeKey::fixture(8),
                vec![FieldValue::Present(value.clone())].into_boxed_slice(),
            );
            let occ = value.occ_fixture();
            drop(parent);
            assert_eq!(value.occ_fixture(), occ);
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

    fn deep_limits() -> ValueLimits {
        ValueLimits {
            value_occurrences: 2 * DEEP as u64,
            ..*generous_meter().limits()
        }
    }

    /// One record `Node { next: Node }` level over `child` through the bounded
    /// constructor, with every poll made under `bounds` counted.
    fn record_over(child: Value, bounds: &Bounds, storage: &crate::StorageBudget) -> Value {
        from_admitted_vec(
            NodeKey::fixture(7),
            vec![FieldValue::Present(child)],
            bounds,
            storage,
        )
        .completed()
        .expect("the record is admitted")
    }

    /// Admitting a record nested `DEEP` levels deep through the bounded
    /// constructors completes on a 512 KiB stack: each level costs one
    /// comparison, not a walk of everything below it.
    #[trace("TC-909", "FR-418-AC-24")]
    #[test]
    fn a_deep_record_is_admitted_level_by_level_on_a_small_stack() {
        on_small_stack(|| {
            let bounds = Bounds::new(deep_limits(), crate::Cancel::new());
            let storage = crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 40);
            let mut value = from_admitted_slots_fixture(
                NodeKey::fixture(7),
                vec![FieldValue::Absent].into_boxed_slice(),
            );
            for _ in 1..DEEP {
                value = record_over(value, &bounds, &storage);
            }
            let count = value.occ(&bounds, &storage).unwrap();
            assert_eq!(count, Integer::from(DEEP as u64));
            let bytes = value.checked_retained_bytes(&bounds, &storage).unwrap();
            assert!(bytes > DEEP);
        });
    }

    /// One more level over a deep child polls exactly as often as over a
    /// shallow one: the child is not walked again.
    #[trace("TC-909", "FR-418-AC-24")]
    #[test]
    fn admitting_a_level_does_not_walk_the_child_again() {
        let polls = std::sync::Arc::new(AtomicUsize::new(0));
        let observed = polls.clone();
        let bounds = Bounds::new(
            deep_limits(),
            crate::Cancel::observing(move || {
                observed.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            }),
        );
        let storage = crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30);
        let leaf = || {
            from_admitted_slots_fixture(
                NodeKey::fixture(7),
                vec![FieldValue::Absent].into_boxed_slice(),
            )
        };
        let mut shallow = leaf();
        for _ in 0..4 {
            shallow = record_over(shallow, &bounds, &storage);
        }
        let mut deep = leaf();
        for _ in 0..2_000 {
            deep = record_over(deep, &bounds, &storage);
        }
        let cost = |child: Value| {
            let before = polls.load(core::sync::atomic::Ordering::Relaxed);
            let _ = record_over(child, &bounds, &storage);
            polls.load(core::sync::atomic::Ordering::Relaxed) - before
        };
        assert_eq!(cost(shallow), cost(deep));
    }

    /// Polls made under `polls` while `step` runs.
    fn polled(polls: &std::sync::Arc<AtomicUsize>, step: impl FnOnce()) -> usize {
        let before = polls.load(core::sync::atomic::Ordering::Relaxed);
        step();
        polls.load(core::sync::atomic::Ordering::Relaxed) - before
    }

    fn counting_bounds() -> (std::sync::Arc<AtomicUsize>, Bounds) {
        let polls = std::sync::Arc::new(AtomicUsize::new(0));
        let observed = polls.clone();
        let bounds = Bounds::new(
            deep_limits(),
            crate::Cancel::observing(move || {
                observed.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            }),
        );
        (polls, bounds)
    }

    /// One more option level over a deep nested option costs the polls it
    /// costs over a shallow one: the payload descriptor is not walked again.
    #[trace("TC-909", "FR-418-AC-24")]
    #[test]
    fn admitting_an_option_level_does_not_walk_the_payload_type_again() {
        let (polls, bounds) = counting_bounds();
        let storage = crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30);
        let nest = |levels: usize| {
            let mut payload_type = ValueType::Boolean;
            let mut value = Value::Boolean(true);
            for _ in 0..levels {
                value = OptionValue::construct_admitted(
                    payload_type.clone(),
                    Some(value),
                    &bounds,
                    &storage,
                )
                .completed()
                .expect("the option is admitted");
                payload_type = ValueType::option_fixture(payload_type);
            }
            (payload_type, value)
        };
        let cost = |(payload_type, value): (ValueType, Value)| {
            polled(&polls, || {
                let _ =
                    OptionValue::construct_admitted(payload_type, Some(value), &bounds, &storage)
                        .completed()
                        .expect("the option is admitted");
            })
        };
        assert_eq!(cost(nest(4)), cost(nest(1_000)));
    }

    /// One more list level over a deep list of lists costs the polls it costs
    /// over a shallow one.
    #[trace("TC-909", "FR-418-AC-24")]
    #[test]
    fn admitting_a_list_level_does_not_walk_the_element_type_again() {
        let (polls, bounds) = counting_bounds();
        let storage = crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30);
        let sequence = |element: ValueType| {
            CollectionType::new(crate::collection::CollectionKind::Sequence, element, None)
        };
        let nest = |levels: usize| {
            let mut element_type = ValueType::Boolean;
            let mut value = Value::Boolean(true);
            for _ in 0..levels {
                value = crate::collection::form(
                    &sequence(element_type.clone()),
                    vec![value],
                    &bounds,
                    &storage,
                )
                .completed()
                .expect("the list is admitted");
                element_type = ValueType::collection_fixture(sequence(element_type));
            }
            (element_type, value)
        };
        let cost = |(element_type, value): (ValueType, Value)| {
            polled(&polls, || {
                let _ = crate::collection::form(
                    &sequence(element_type),
                    vec![value],
                    &bounds,
                    &storage,
                )
                .completed()
                .expect("the list is admitted");
            })
        };
        assert_eq!(cost(nest(4)), cost(nest(1_000)));
    }

    /// A descriptor link built from public parts records no measure, so its
    /// nested descriptor is walked: a wide decimal type inside it still
    /// refuses under a narrower integer-bits bound and is charged storage.
    #[trace("TC-909", "FR-418-AC-23", "FR-418-AC-24")]
    #[test]
    fn a_hand_built_link_is_measured_by_walking_its_descriptor() {
        let loose = Bounds::new(deep_limits(), crate::Cancel::new());
        let storage = crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30);
        let wide = DecimalType::new(
            Integer::zero(),
            Integer::from_big(num_bigint::BigInt::from(1_u8) << 200_u32),
            0,
            2,
            crate::decimal::RoundingMode::Exact,
        )
        .unwrap();
        let link = crate::StorageBox::admitted(
            OptionType::new(ValueType::Decimal(wide)),
            &loose,
            &storage,
        )
        .expect("the link is admitted");
        let hand_built = ValueType::Option(link);
        let narrow = Bounds::new(
            ValueLimits {
                integer_bits: 100,
                ..deep_limits()
            },
            crate::Cancel::new(),
        );
        let none = OptionValue::construct_admitted(hand_built.clone(), None, &loose, &storage)
            .completed()
            .expect("a none option is admitted");
        let refused = from_admitted_slots(
            NodeKey::fixture(7),
            vec![FieldValue::Present(none)].into_boxed_slice(),
            &narrow,
            &storage,
        );
        assert!(matches!(
            refused,
            Outcome::Stopped(Stop::ValueLimit {
                limit: LimitKind::IntegerBits,
                ..
            })
        ));
        let (_, bytes) = crate::value_traversal::bounded(&loose, &storage, |traversal| {
            crate::operation_result::split(
                hand_built
                    .graph_measure(traversal)
                    .map(|measure| (0, measure.bytes()))
                    .map_err(Into::into),
            )
        })
        .unwrap();
        assert!(bytes > core::mem::size_of::<ValueType>());
    }

    /// A bound a leaf deep in the record exceeds refuses the parent, however
    /// deep the leaf sits.
    #[trace("TC-909", "FR-418-AC-24")]
    #[test]
    fn a_deep_leaf_over_the_bound_refuses_the_parent() {
        let wide = Value::Integer(Integer::from_big(num_bigint::BigInt::from(1_u8) << 200_u32));
        let loose = Bounds::new(deep_limits(), crate::Cancel::new());
        let storage = crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30);
        let mut value = from_admitted_slots(
            NodeKey::fixture(7),
            vec![FieldValue::Present(wide)].into_boxed_slice(),
            &loose,
            &storage,
        )
        .completed()
        .unwrap();
        for _ in 0..50 {
            value = record_over(value, &loose, &storage);
        }
        let narrow = Bounds::new(
            ValueLimits {
                integer_bits: 100,
                ..deep_limits()
            },
            crate::Cancel::new(),
        );
        let refused = from_admitted_slots(
            NodeKey::fixture(7),
            vec![FieldValue::Present(value)].into_boxed_slice(),
            &narrow,
            &storage,
        );
        assert!(matches!(
            refused,
            Outcome::Stopped(Stop::ValueLimit {
                limit: LimitKind::IntegerBits,
                ..
            })
        ));
    }

    /// `admits` decides a value nested `DEEP` levels deep on a 512 KiB stack:
    /// it reads the type the composite carries and never descends into it.
    #[test]
    fn a_deep_value_is_admitted_on_a_small_stack() {
        on_small_stack(|| {
            let (node_type, value) = deep_value();
            assert!(node_type.admits_fixture(&value));
            assert!(!ValueType::Boolean.admits_fixture(&value));
        });
    }

    /// Equality planning and evaluation compare two separately built values
    /// nested `DEEP` levels deep on a 512 KiB stack, and find them equal.
    #[test]
    fn deep_values_compare_equal_on_a_small_stack() {
        on_small_stack(|| {
            let (_, left) = deep_value();
            let (_, right) = deep_value();
            assert!(crate::equality::plan_equality(
                &left,
                &right,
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
            let outcome = crate::equality::planned_equality(
                &left,
                &right,
                &mut generous_meter(),
                &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
            );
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
                crate::key::compare_keys_fixture(&left, &right),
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
                value_type = ValueType::option_fixture(value_type);
            } else {
                let sequence_type = CollectionType::new(
                    crate::collection::CollectionKind::Sequence,
                    value_type,
                    None,
                );
                value = crate::collection::from_admitted(sequence_type.clone(), vec![value]);
                value_type = ValueType::collection_fixture(sequence_type);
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
                        .insert(crate::StorageBox::as_ptr(payload) as usize)
                        .then_some(&**payload),
                    ValueType::Collection(collection) => seen
                        .insert(crate::StorageBox::as_ptr(collection) as usize)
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
            assert!(value_type.admits_fixture(&value));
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
