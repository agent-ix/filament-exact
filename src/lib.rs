// SPDX-License-Identifier: AGPL-3.0-or-later
//! `filament-exact`: the exact-value kernel, a `no_std` + `alloc` leaf that
//! depends on no other crate in the Filament ecosystem.
//!
//! The crate holds checked structural identity ([`NodeKey`] and value
//! identities such as [`EffectiveId`]), provenance ([`Location`]), kernel
//! outcomes and refusals ([`Outcome`], [`Refusal`]), bounds and accounting
//! ([`Bounds`], [`BoundedInteger`], [`CardinalityBound`]), and the exact
//! semantic value kernel ([`Value`]/[`ValueType`] and every value-family
//! module it composes: `numeric`, `rational`, `decimal`, `text`, `ieee`,
//! `division`, `comparison`, `equality`, `key`, `quantity`, `reference`).
//! Submodules are private except for `node_wire` when the optional `json`
//! feature is enabled; the other public surface is the curated `pub use`
//! facade on this page, so the module names above are plain text, not links.
//!
//! It does not derive identities from digests or serialize them implicitly.
//! The default build has no JSON or canonicalization dependencies. Optional
//! JSON features use `serde_json` with `alloc`; `json-object` also uses `serde`
//! and `ryu-js` to admit canonical JSON values while preserving `no_std`.
//!
//! [`Value`]/[`ValueType`]: `ValueType::admits` never pairs
//! `ValueType::Population(Option<u64>)` with `Value::Population(PopulationId)`
//! (FR-089-AC-6). A population identity resolves to its declared maximum only
//! in a layer that holds the correspondence, which this leaf does not, so
//! kernel `admits` refuses every population pair outright. The
//! `ValueType::Enum` shape, by contrast, carries its variant set inline, so it
//! needs no declaration lookup at all.
//!
//! Some capabilities are deliberately left out of the kernel and documented
//! where they occur:
//! - the `key` and `equality` modules: `Value::Population` has no key and
//!   compares under neither; a population binding is a direct operand of
//!   `allInstances`/`lookup` only, never an equality or key operand. A
//!   same-enum check is still available: `ValueType::Enum(EnumShape)`'s
//!   admission already guarantees both operands share one enum's variant set
//!   before either module runs.
//! - [`Quantity`]: no cross-unit arithmetic, comparison or equality; only
//!   same-unit operations.
//! - the `equality` module: the top-level text/enum/quantity schedule
//!   selection and the closed equality-conversion table are dropped along
//!   with the declaration registry and unit graph they need.
//!
//! Value-semantics requirements (decimals, text and enumerations, quantities
//! and units, integer division, IEEE profiles) are owned by
//! `agent-ix/filament-specification`. A test carries a `QSpec-` tagged AC only
//! where its own assertions, not merely its module doc's citation, tell the
//! AC's claim from a wrong implementation. The requirements this repository
//! owns are in `spec/`.

#![no_std]
#![cfg_attr(not(verus_keep_ghost), forbid(unsafe_code))]
// A Verus run declares trusted specifications of `core` functions, and the
// prover's macro expands each with `unsafe`. Under that run only, the lint is
// `deny` so that the one module holding them (`verus_std_specs`) can allow it.
#![cfg_attr(verus_keep_ghost, deny(unsafe_code))]
// A loop invariant is an attribute on the loop statement, which the compiler
// Verus drives accepts only with this feature. No other build sees it.
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]
// The Vec capacity observation names the allocator parameter in its signature.
#![cfg_attr(verus_keep_ghost, feature(allocator_api))]

extern crate alloc;
// Unit tests use `std` (e.g. `HashSet` hash-consistency checks); the library
// itself links only `core` and `alloc`.
#[cfg(test)]
#[macro_use]
extern crate std;

// A Verus run (`make verus`, `cfg(verus_keep_ghost)`) needs the prover's
// prelude at the crate root. No other build sees this import.
#[cfg(verus_keep_ghost)]
#[allow(unused_imports)]
use vstd::prelude::*;

/// The semantic epoch of the kernel's operations, bumped by hand.
///
/// `Cargo.toml`'s version is `0.1.0` on every commit of a `branch = main`
/// dependency, so it cannot tell a consumer that behaviour changed; this
/// constant can. A consumer that records the value it measured against treats
/// a record whose value differs from this one as stale.
///
/// Whoever changes the kernel bumps it by at least one, in the same change,
/// when the change can alter, for some input:
/// - the result of a public operation: a returned value, a flag, a refusal or
///   its cause, or an outcome kind;
/// - an admission boundary, typed stop, or its failure precedence;
/// - the cost or size of the verification problem a public operation presents
///   to a Kani harness (wall time or peak memory for harnesses that run
///   `Value`, `Integer`, `Bounds`, `build_typed_prestate` or the collection
///   types), including a semantics-preserving change of a carrier
///   representation.
///
/// No bump is needed for a rename, a comment, a new operation or type that no
/// existing operation uses, or a refactor with no effect on results or
/// verification cost. The value never decreases.
///
/// It is a plain integer literal, not a digest, so it depends on the source
/// only: no build time, git revision or feature set changes it. The golden
/// test in `tests/ir1532_kernel_version.rs` catches an unintended outcome
/// change inside its grid; it does not catch a change outside the grid,
/// a change to verification cost, or re-recorded expectations without a bump,
/// which review has to catch.
pub const KERNEL_VERSION: u32 = 7;

mod bounds;
mod cancel;
mod clock_reference;
mod collection;
mod comparison;
mod decimal;
#[cfg(kani)]
#[doc(hidden)]
pub use decimal::kani_decimal;
mod decimal_membership;
mod division;
mod drop_queue;
mod equality;
#[cfg(kani)]
#[doc(hidden)]
pub use equality::kani_equality;
mod identity;
mod identity_copy;
mod identity_render;
mod ieee;
mod integer;
mod json_object;
#[cfg(kani)]
mod kani_integer_bridge;
mod key;
mod location;
mod native_decimal;
mod native_enum;
#[cfg(kani)]
#[path = "native_enum/kani_proofs.rs"]
mod native_enum_kani_proofs;
mod native_float;
#[cfg(kani)]
#[path = "native_float/kani_proofs.rs"]
mod native_float_kani_proofs;
mod native_fraction;
mod native_integer;
mod native_quantity;
mod native_rational;
#[cfg(feature = "json-object")]
pub mod native_result_wire;
mod native_text;
#[cfg(kani)]
#[path = "native_text/kani_proofs.rs"]
mod native_text_kani_proofs;
mod node;
mod node_rank;
#[cfg(feature = "json")]
pub mod node_wire;
mod numeric;
mod numeric_membership;
mod numeric_text;
mod numeric_type_equality;
mod outcome;
mod quantity;
mod rational;
mod reference;
mod reservation;
mod scalar_funding;
mod stop_record;
mod storage;
mod text;
mod value;
mod value_funding;
#[cfg(verus_keep_ghost)]
mod verus_kernel_model;
#[cfg(verus_keep_ghost)]
mod verus_std_specs;

// Every submodule above is private except feature-gated `node_wire`; other
// public surfaces are exposed only through this curated facade (private `mod`s
// behind selective `pub use` re-exports) rather than `pub mod` wholesale.
// High-level bounded operations below accept immutable value bounds, the
// original cancellation handle, and a live storage owner for growing buffers.
// Structural accessors borrow admitted payloads.
pub use bounds::{
    length_amount, Bounds, LimitKind, Needed, PhysicalStop, SemanticStop, Stop, StorageClass,
    ValueLimits,
};
pub use cancel::{Cancel, CancelCause};
pub use clock_reference::{
    ClockPlaceReference, ClockPlaceReferenceError, ClockPlaceReferenceReserveError,
};
pub use collection::{
    build_typed_prestate, construct_collection, form, form_collection, form_grouped,
    from_admitted_map, from_admitted_small_ints, inspect_typed_poststate, member_equal,
    CardinalityBound, CollectionKind, CollectionType, CollectionValue, ElementAdmission,
    EmptyCardinalityBound, MapType, MapValue, NestedMapKey,
};
pub use comparison::{ComparisonOperator, IllTyped, IllTypedCause};
pub use decimal::{
    evaluate_decimal, Decimal, DecimalLoss, DecimalOperation, DecimalRepresentation, DecimalResult,
    DecimalType, RoundingMode,
};
pub use decimal_membership::DecimalMembershipFailure;
pub use division::{divide, modulo, DivisionMember, DivisionProfile};
pub use equality::planned_equality;
pub use identity::{
    EffectiveId, EmptyMemberName, EmptyObjectIdentity, EmptyVariantName, MemberId, MemberOwner,
    ObjectId, OriginalDeclarationKey, PopulationId, UnitDomain, UnitId, UniverseId, VariantId,
};
pub(crate) use identity_copy::IdentityCopyError;
pub use identity_render::IdentityText;
pub use ieee::{
    compare_ieee, convert_ieee_width, evaluate_ieee, exact_to_ieee, ieee_intrinsic_identities,
    ieee_to_exact, ExactScalar, FloatType, IeeeComparison, IeeeExact, IeeeExactLoss, IeeeFlag,
    IeeeFlags, IeeeOperand, IeeeOperation, IeeeOperationKind, IeeeProvenance, IeeeResult,
    IeeeValue, IeeeWidth, IEEE_DEFINITION,
};
pub use integer::{
    BoundedInteger, DecimalText, EmptyInterval, Integer, IntegerCopyError, IntegerCopyFootprint,
    IntegerDecimalBudgetError, IntegerDecimalError, IntegerDomain, IntegerInterval,
    IntegerParseError, IntegerReserveError, NonCanonicalInteger, NonZeroInteger, OutOfDomain,
    ZeroDivisor,
};
#[cfg(feature = "json-object")]
pub use json_object::JsonEvent;
pub use json_object::{JsonObject, JsonObjectError};
pub use key::compare_keys;
pub(crate) use key::compare_keys_fixture;
pub use location::{Location, Origin, Role};
pub use native_decimal::{
    evaluate_native_decimal, order_native_decimals, AdmittedNativeDecimalOperation, NativeDecimal,
    NativeDecimalCapacityQuantity, NativeDecimalCapacityRefusal, NativeDecimalLoss,
    NativeDecimalOperation, NativeDecimalRefusal, NativeDecimalResult, NativeDecimalType,
};
pub use native_enum::{compare_native_enum, NativeEnum, NativeEnumRefusal};
pub use native_float::{
    compare_native_float, evaluate_native_float, NativeFloat, NativeFloatOperation,
    NativeFloatRefusal, NativeFloatResult,
};
#[doc(hidden)]
pub use native_integer::{
    __fsl_truncating_pair, TRUNCATING_PAIR_SOURCE, WIDENED_I64_PRODUCT_PROOF_SOURCE,
    WIDENED_I64_PRODUCT_SOURCE,
};
pub use native_integer::{
    evaluate_native_boolean_equality, evaluate_native_integer_arithmetic,
    evaluate_native_integer_division, evaluate_native_integer_equality,
    evaluate_native_integer_modulo, evaluate_native_integer_multiply_i64,
    evaluate_native_integer_non_division, evaluate_native_integer_ordering,
    AdmittedNativeIntegerNonDivision, AdmittedNativeIntegerOperation, NativeInteger,
    NativeIntegerAdmissionError, NativeIntegerEndpoint, NativeIntegerInterval,
    NativeIntegerOperandPosition, NativeIntegerOperands, NativeIntegerOperation,
    NativeIntegerOperationKind, NativeIntegerPlan,
};
pub use native_quantity::{NativeQuantity, NativeQuantityRefusal, QuantityBindings};
pub use native_rational::{
    native_rational_add, native_rational_equal, native_rational_multiply, native_rational_order,
    native_rational_subtract, rational_divide_parts_i64, rational_negate_parts_i64, NativeRational,
    NativeRationalCapacity, NativeRationalRefusal,
};
pub(crate) use native_text::normalize_text;
pub use native_text::{
    compare_native_text, unwind_bound, NativeText, NativeTextRefusal, NormalizeRefusal,
    NormalizedSize, NATIVE_TEXT_CAPACITY,
};
pub use node::{
    is_identifier, Identifier, InvalidIdentifier, InvalidNodeKey, NodeKey, NodeKeySegments,
    NodeKeyView, NodePathIter, PathSegment, PathSegmentView, MAX_NODE_ORDINAL,
};
pub(crate) use node_rank::{with_node_ranks, RankError, RankRequest, RankReservation};
pub use node_rank::{NodeRankTable, NodeRanks, Rank, RankedNode, RankedSegment};
pub use numeric::{
    evaluate_boolean, evaluate_integer_arithmetic, evaluate_rational_arithmetic,
    evaluate_rational_product_prefix, finish_rational_arithmetic, order_numbers,
    verify_rational_sum_of_products, ArithmeticOperator, BooleanConnective, IntegerArithmetic,
    OrderedOperands, OrderingOperator, RationalArithmetic,
};
pub use numeric_membership::{NumericMembershipFailure, NumericMembershipOperand};
pub use numeric_text::{convert_numeric_text, NumericTextLoss};
pub use outcome::{
    BoundViolation, CheckedInvariantCause, InexactTarget, Outcome, Refusal, Undefined,
};
pub use quantity::{
    admit_quantity_result, compare_quantity, evaluate_quantity_arithmetic, BoundedQuantityType,
    CarriedQuantityType, Quantity, QuantityArithmetic, QuantityCarrier, QuantityResultInterval,
};
pub use rational::{
    NonPositiveDenominatorBound, Rational, RationalDomain, RationalReserveError, ZeroDenominator,
};
pub use reference::ObjectReference;
pub(crate) use reservation::{Reservation, ReservationDenied};
pub use stop_record::{
    limit_setting, CallFrame, InvalidLimit, NotAStop, RoutePosition, StopCause, StopClass,
    StopNeeded, StopRecord, StopUnit, DEADLINE_SETTING, LIVE_FRAMES_SETTING,
};
#[cfg(feature = "json-object")]
pub use stop_record::{DecodedCallFrame, DecodedStopRecord, StopRecordWire};
pub use storage::{StorageBox, StorageBudget, StorageLease};
pub use text::{
    admit_text, compare_bytes, compare_text, text_from_str, EmptyTextBounds, InvalidUtf8,
    NormalizationForm, Text, TextInputError, TextNotAdmittedCause, TextPayload, TextPayloadError,
    TextProfile, TextProvenance, TextReservationError, TextType, UNICODE_TEXT_DEFINITION,
    UNICODE_VERSION,
};
/// The native fallible shared owner used by retained Value payload nodes.
/// Descriptor links carry shared StorageBox owners. This owner offers
/// count/as_ptr/ptr_eq and shared Clone; it does not expose Weak pointers.
pub use triomphe::Arc as ValueArc;

pub use value::{
    evaluate_record, evaluate_tuple, evaluate_union, Component, CompositeValue, ConstructionCause,
    ConstructionRefusal, Deferred, EnumMember, EnumShape, FieldDeclaration, FieldExpression,
    FieldValue, NativeBytes, NativeString, OptionValue, Presence, Timestamp, UnionMember,
    UnionValue, Uuid, Value, ValueType,
};
pub(crate) use value_funding::{OperationError, ValueRetention};

#[cfg(test)]
mod bounded_tests;

#[cfg(test)]
pub(crate) use collection::from_admitted;
pub use decimal::compare_shifted;
#[cfg(test)]
pub(crate) use decimal::{power_of_ten_bits, sbits, sdigits};
#[cfg(test)]
pub(crate) use equality::plan_equality;
#[cfg(test)]
pub(crate) use numeric::rational_arithmetic_bits;
pub(crate) use value::{fill_slots, from_admitted_slots_fixture, record, tuple, union};
pub use value::{from_admitted_slots, from_admitted_slots_vec, from_admitted_vec};
#[cfg(test)]
extern crate self as filament_exact;

#[cfg(test)]
mod semantic_tests;

pub(crate) use integer::IntegerDecimalBudget;

#[cfg(test)]
pub(crate) use value::{
    evaluate_record_fixture, evaluate_tuple_fixture, evaluate_union_fixture,
    retain_composite_fixture,
};

pub(crate) use node::NodeKeyConstructionError;
