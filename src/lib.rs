// SPDX-License-Identifier: AGPL-3.0-or-later
//! `filament-exact`: the exact-value kernel, a `no_std` + `alloc` leaf that
//! depends on no other crate in the Filament ecosystem.
//!
//! The crate holds checked structural identity ([`NodeKey`] and value
//! identities such as [`EffectiveId`]), provenance ([`Location`]), kernel
//! outcomes and refusals ([`Outcome`], [`Refusal`]), bounds and accounting
//! ([`Meter`], [`BoundedInteger`], [`CardinalityBound`]), and the exact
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
/// - a charge: its point, order, limit kind or amount;
/// - the cost or size of the verification problem a public operation presents
///   to a Kani harness (wall time or peak memory for harnesses that run
///   `Value`, `Integer`, `Meter`, `build_typed_prestate` or the collection
///   types), including a semantics-preserving change of a carrier
///   representation.
///
/// No bump is needed for a rename, a comment, a new operation or type that no
/// existing operation uses, or a refactor with no effect on results or
/// verification cost. The value never decreases.
///
/// It is a plain integer literal, not a digest, so it depends on the source
/// only: no build time, git revision or feature set changes it. The golden
/// test in `tests/ir1532_kernel_version.rs` catches an unintended outcome or
/// charge change inside its grid; it does not catch a change outside the grid,
/// a change to verification cost, or re-recorded expectations without a bump,
/// which review has to catch.
pub const KERNEL_VERSION: u32 = 5;

mod accounting;
/// Unstable, unpublished successor accounting policy for cooperating kernel
/// consumers. This interface has no release or wire-compatibility guarantee
/// while STD-794 is under review.
pub use accounting::v2 as accounting_v2;
mod bulk_blocks;
mod cancel;
mod clock_reference;
mod collection;
mod comparison;
mod decimal;
#[cfg(kani)]
#[doc(hidden)]
pub use decimal::kani_decimal;
mod decimal_membership;
mod decimal_order;
mod division;
mod drop_queue;
mod equality;
#[cfg(kani)]
#[doc(hidden)]
pub use equality::kani_equality;
// Enabled by the `funding-replay` feature in a dev-dependency.
#[cfg(feature = "funding-replay")]
pub mod funding_replay;
mod identity;
mod identity_copy;
mod identity_render;
mod ieee;
mod ieee_rational;
mod integer;
mod integer_pow;
mod integer_seams;
mod integer_unretained;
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
mod numeric_order;
mod numeric_type_equality;
mod outcome;
mod quantity;
mod rational;
mod rational_pow;
mod rational_unretained;
mod reference;
mod reservation;
mod scalar_funding;
mod text;
mod text_compare;
mod v2_funded;
mod value;
mod value_copy;
mod value_funding;
#[cfg(verus_keep_ghost)]
mod verus_kernel_model;
#[cfg(verus_keep_ghost)]
mod verus_std_specs;

// Every submodule above is private except feature-gated `node_wire`; other
// public surfaces are exposed only through this curated facade (private `mod`s
// behind selective `pub use` re-exports) rather than `pub mod` wholesale.
// `key::compare_keys` is `pub`
// so a caller that groups adjacent equal elements uses the kernel's own key,
// and grouping and canonical sort cannot drift apart. The decimal, rational,
// numeric and equality helpers exported below (`rational::
// divided_by_power_of_ten`/`divided_by_power_of_two`, `decimal::
// DecimalRepresentation::to_rational`, `decimal::compare_shifted`,
// `decimal::power_of_ten_bits`/`sbits`/`sdigits`, `decimal::DecimalType::
// placement` with `Placement`/`Placed`/`Admitted`,
// `numeric::rational_arithmetic_bits`, `decimal::DecimalLoss::exact`/
// `exact_denominator` and `equality::plan_equality`) are each unmetered exact
// arithmetic or comparison, the same discipline `Integer`'s own arithmetic
// carries, so a caller charges or bounds its inputs before calling any of
// them.
#[cfg(feature = "test-support")]
pub use accounting::AdmittedCharge;
pub use accounting::{
    length_amount, Charge, ChargeAccounting, ChargeAdmission, ChargeCapture, ChargeEvent,
    ChargePoint, Incomplete, InjectedDenial, LimitKind, Meter, MeterCell, ScalarLimits,
    TruncatedChargeCapture, WorkScope, WorkScopeAdmission, WorkScopeAdmissionTurn, WorkScopeBatch,
    WorkScopeTicket, WorkScopeTicketError, WorkScopeTurn, METER_CELL_COUNTER_COUNT,
    METER_CELL_LAYOUT_VERSION,
};
#[cfg(feature = "meter-profile")]
pub use accounting::{MeterChargeProfile, MeterProfileScope};
pub use cancel::{Cancel, CancelCause, ChargeCount};
pub use clock_reference::{
    ClockPlaceReference, ClockPlaceReferenceError, ClockPlaceReferenceReserveError,
};
pub use collection::{
    build_typed_prestate, construct_collection, form, form_collection, form_grouped,
    form_grouped_with_funding, form_with_funding, from_admitted, from_admitted_map,
    from_admitted_map_with_funding, from_admitted_small_ints, from_admitted_with_funding,
    inspect_typed_poststate, member_equal, member_equal_v2, member_equal_with_funding,
    CardinalityBound, CollectionKind, CollectionType, CollectionV2Error, CollectionValue,
    ElementAdmission, EmptyCardinalityBound, MapType, MapValue, NestedMapKey,
};
#[doc(hidden)]
pub use collection::{form_collection_v2, form_grouped_v2, form_v2};
pub use comparison::{ComparisonOperator, IllTyped, IllTypedCause};
pub use decimal::{
    compare_shifted, decimal_to_rational_unretained_v2_with_funding,
    decimal_to_rational_v2_with_funding, decimal_type_contains_v2_with_funding,
    evaluate_decimal, evaluate_decimal_v2, evaluate_decimal_with_funding,
    integer_to_decimal_unretained_v2_with_funding, integer_to_decimal_v2_with_funding,
    power_of_ten_bits, power_of_ten_bits_with_funding,
    rational_to_decimal_unretained_v2_with_funding, rational_to_decimal_v2_with_funding,
    rational_to_integer_v2_with_funding, round_decimal_unretained_v2_with_funding,
    round_decimal_v2_with_funding, sbits, sbits_with_funding, sdigits, sdigits_with_funding,
    Admitted, Decimal, DecimalLoss, DecimalOperation, DecimalRepresentation, DecimalResult,
    DecimalType, DecimalV2Error, IntegerPlacement, Placed, Placement, RoundingMode,
};
pub use decimal_membership::DecimalMembershipFailure;
pub use decimal_order::{
    compare_decimals_v2, compare_decimals_v2_with_funding, decimal_order_v2_schedule,
    DecimalOrderV2Error, DecimalOrderV2Schedule,
};
pub use division::{
    divide, divide_with_funding, modulo, modulo_with_funding, DivisionMember, DivisionProfile,
};
pub use equality::{
    plan_equality, planned_equality, planned_equality_unretained_v2_with_funding, planned_equality_v2,
    planned_equality_v2_with_funding,
    planned_equality_with_plan, planned_equality_with_plan_with_funding, EqualityEvaluation,
    EqualityPlan, EqualityV2Error,
};
pub use identity::{
    EffectiveId, EmptyMemberName, EmptyObjectIdentity, EmptyVariantName, MemberId, MemberOwner,
    ObjectId, OriginalDeclarationKey, PopulationId, UnitDomain, UnitId, UniverseId, VariantId,
};
pub use identity_copy::IdentityCopyError;
pub use ieee::{
    compare_ieee, compare_ieee_v2, compare_ieee_v2_with_funding, compare_ieee_with_funding,
    convert_ieee_width, convert_ieee_width_with_funding, evaluate_ieee, evaluate_ieee_v2,
    evaluate_ieee_with_funding, exact_to_ieee, exact_to_ieee_with_funding,
    ieee_intrinsic_identities, ieee_to_exact, ieee_to_exact_with_funding, ExactScalar, FloatType,
    IeeeComparison, IeeeExact, IeeeExactLoss, IeeeFlag, IeeeFlags, IeeeOperand, IeeeOperation,
    IeeeOperationKind, IeeeProvenance, IeeeResult, IeeeV2Error, IeeeValue, IeeeWidth,
    IEEE_DEFINITION,
};
pub use ieee_rational::{
    ieee_to_rational_unretained_v2, ieee_to_rational_unretained_v2_grants,
    ieee_to_rational_unretained_v2_with_funding, ieee_to_rational_v2,
    ieee_to_rational_v2_grants, ieee_to_rational_v2_with_funding, IeeeRationalV2Error,
    IeeeRationalV2Schedule,
};
pub use integer::{
    BoundedInteger, EmptyInterval, Integer, IntegerCopyError, IntegerCopyFootprint,
    IntegerDecimalBudget, IntegerDecimalBudgetError, IntegerDecimalError, IntegerDomain,
    IntegerInterval, IntegerParseError, IntegerReserveError, NonCanonicalInteger, NonZeroInteger,
    OutOfDomain, ZeroDivisor,
};
pub use json_object::{JsonObject, JsonObjectError};
pub use key::{compare_keys, compare_keys_with_funding};
pub use location::{Location, Origin, Role};
pub use native_decimal::{
    evaluate_native_decimal, order_native_decimals, AdmittedNativeDecimalOperation, NativeDecimal,
    NativeDecimalCapacityQuantity, NativeDecimalCapacityRefusal, NativeDecimalLoss,
    NativeDecimalOperation, NativeDecimalRefusal, NativeDecimalResult, NativeDecimalType,
};
pub use native_enum::{
    compare_native_enum, compare_native_enum_v2, NativeEnum, NativeEnumRefusal, NativeEnumV2Error,
};
pub use native_float::{
    compare_native_float, evaluate_native_float, NativeFloat, NativeFloatOperation,
    NativeFloatRefusal, NativeFloatResult,
};
#[doc(hidden)]
pub use native_integer::{__fsl_truncating_pair, TRUNCATING_PAIR_SOURCE};
pub use native_integer::{
    charge_native_integer_schedule, evaluate_native_boolean_equality,
    evaluate_native_integer_arithmetic, evaluate_native_integer_division,
    evaluate_native_integer_equality, evaluate_native_integer_modulo,
    evaluate_native_integer_multiply_i64, evaluate_native_integer_non_division,
    evaluate_native_integer_ordering, AdmittedNativeIntegerNonDivision,
    AdmittedNativeIntegerOperation, NativeInteger, NativeIntegerAdmissionError,
    NativeIntegerEndpoint, NativeIntegerInterval, NativeIntegerOperandPosition,
    NativeIntegerOperands, NativeIntegerOperation, NativeIntegerOperationKind, NativeIntegerPlan,
    NativeIntegerSchedule,
};
pub use native_quantity::{NativeQuantity, NativeQuantityRefusal, QuantityBindings};
pub use native_rational::{
    native_rational_add, native_rational_equal, native_rational_multiply, native_rational_order,
    native_rational_subtract, rational_divide_parts_i64, rational_negate_parts_i64, NativeRational,
    NativeRationalCapacity, NativeRationalRefusal,
};
pub use native_text::{
    compare_native_text, normalize_text, unwind_bound, NativeText, NativeTextRefusal,
    NormalizeRefusal, NormalizedSize, NATIVE_TEXT_CAPACITY,
};
pub use node::{
    is_identifier, Identifier, InvalidIdentifier, InvalidNodeKey, NodeKey,
    NodeKeyConstructionError, NodeKeySegments, NodeKeyView, NodePathIter, PathSegment,
    PathSegmentView, MAX_NODE_ORDINAL,
};
pub use node_rank::{
    with_node_ranks, NodeRankTable, NodeRanks, Rank, RankError, RankRequest, RankReservation,
    RankedNode, RankedSegment,
};
pub use numeric::{
    evaluate_boolean, evaluate_boolean_v2, evaluate_boolean_with_funding,
    evaluate_integer_arithmetic, evaluate_integer_arithmetic_native_v2,
    evaluate_integer_arithmetic_v2, evaluate_integer_arithmetic_with_funding,
    evaluate_integer_negate_v2, evaluate_integer_add_subtract_v2,
    evaluate_integer_division_v2, evaluate_integer_modulo_v2, evaluate_integer_multiply_v2,
    evaluate_integer_ordering_v2, evaluate_integer_ordering_native_v2,
    evaluate_rational_arithmetic, evaluate_rational_arithmetic_with_funding,
    finish_rational_arithmetic_with_funding, order_numbers, order_numbers_with_funding,
    rational_arithmetic_bits, rational_arithmetic_bits_with_funding, retain_boolean,
    retain_boolean_with_funding, ArithmeticOperator, BooleanConnective, DivisionV2Error,
    IntegerArithmetic, IntegerV2Error, OrderedOperands, OrderingOperator, RationalArithmetic,
};
pub use integer_pow::{
    evaluate_integer_pow10_unretained_v2, evaluate_integer_pow10_unretained_v2_with_funding,
    evaluate_integer_pow_unretained_v2, evaluate_integer_pow_unretained_v2_with_funding,
    evaluate_integer_pow_v2, IntegerPowV2Error,
};
pub use integer_seams::{
    integer_decimal_digits_v2, integer_decimal_digits_v2_with_funding, reserve_integer_copy_v2,
    reserve_integer_copy_v2_with_funding, IntegerCopyV2Schedule, IntegerDecimalDigitsV2Schedule,
    IntegerSeamV2Error,
};
pub use integer_unretained::{
    evaluate_integer_arithmetic_unretained_v2,
    evaluate_integer_arithmetic_unretained_v2_with_funding,
    evaluate_integer_division_pair_unretained_v2,
    evaluate_integer_division_pair_unretained_v2_with_funding,
    evaluate_integer_division_unretained_v2, evaluate_integer_division_unretained_v2_with_funding,
    evaluate_integer_modulo_unretained_v2, evaluate_integer_modulo_unretained_v2_with_funding,
    integer_arithmetic_unretained_v2_schedule, integer_division_unretained_v2_schedule,
    IntegerArithmeticUnretainedV2Schedule, IntegerDivisionUnretainedV2Schedule,
};
pub use numeric_order::{
    order_numbers_unretained_v2, order_numbers_unretained_v2_first_event,
    order_numbers_unretained_v2_grants, order_numbers_unretained_v2_with_funding,
    order_numbers_v2, order_numbers_v2_first_event, order_numbers_v2_grants,
    order_numbers_v2_with_funding, OrderNumbersV2Error,
};
pub use numeric_membership::{NumericMembershipFailure, NumericMembershipOperand};
pub use numeric_type_equality::{NumericTypeEndpoint, NumericTypeEqualityFailure};
pub use outcome::{
    BoundViolation, CheckedInvariantCause, InexactTarget, Outcome, Refusal, Undefined,
};
pub use quantity::{
    admit_quantity_result, admit_quantity_result_v2, admit_quantity_result_v2_schedule,
    admit_quantity_result_with_funding, compare_quantity, compare_quantity_v2,
    compare_quantity_v2_schedule, evaluate_quantity_arithmetic, evaluate_quantity_arithmetic_v2,
    BoundedQuantityType, CarriedQuantityType, Quantity, QuantityArithmetic, QuantityCarrier,
    QuantityResultInterval, QuantityV2Error,
};
pub use rational::{
    evaluate_rational_arithmetic_v2, NonPositiveDenominatorBound, Rational,
    RationalArithmeticV2Error, RationalDomain, RationalOrderV2Schedule, RationalReserveError,
    RationalV2Error, ZeroDenominator,
};
pub use rational_pow::{
    evaluate_rational_pow_unretained_v2, evaluate_rational_pow_unretained_v2_with_funding,
    rational_pow_unretained_v2_grants, RationalPowV2Error,
};
pub use rational_unretained::{
    compare_unretained_v2, compare_unretained_v2_schedule, compare_unretained_v2_with_funding,
    evaluate_rational_arithmetic_unretained_v2,
    evaluate_rational_arithmetic_unretained_v2_with_funding, normalize_rational_unretained_v2,
    normalize_rational_unretained_v2_grants, normalize_rational_unretained_v2_with_funding,
    rational_arithmetic_unretained_v2_grants,
};
pub use reference::ObjectReference;
pub use reservation::{Reservation, ReservationDenied};
pub use text_compare::{
    compare_text_v2, compare_text_v2_schedule, compare_text_v2_with_funding, TextCompareV2Error,
    TextCompareV2Schedule,
};
pub use text::{
    admit_text, admit_text_reserved, admit_text_v2, compare_text, compare_text_with_funding,
    text_from_str_with_funding, EmptyTextBounds, InvalidUtf8, NormalizationForm, Text,
    TextNotAdmittedCause, TextPayload, TextPayloadError, TextProfile, TextProvenance,
    TextReservationError, TextType, TextV2Error, UNICODE_TEXT_DEFINITION, UNICODE_VERSION,
};
/// The native fallible shared owner used by retained Value payload nodes.
/// Descriptor links retain their existing standard Arc type. This owner offers
/// count/as_ptr/ptr_eq and shared Clone; it does not expose Weak pointers.
pub use triomphe::Arc as ValueArc;

pub use v2_funded::V2Funded;
pub use value::{
    evaluate_record, evaluate_tuple, evaluate_union, fill_slots, from_admitted_slots,
    evaluate_record_v2_with_funding, CursorDeferred, CursorEvaluationError, CursorFieldExpression,
    CursorValueOutcome,
    from_admitted_slots_with_funding, record, record_with_funding, retain_composite,
    retain_composite_with_funding, tuple, tuple_with_funding, union, union_with_funding, Component,
    CompositeValue, ConstructionCause, ConstructionRefusal, Deferred, EnumMember, EnumShape,
    FieldDeclaration, FieldExpression, FieldValue, OptionValue, Presence, Timestamp, UnionMember,
    UnionValue, Uuid, Value, ValueType,
};
pub use value_copy::{
    copy_decimal_v2, copy_decimal_v2_schedule, copy_decimal_v2_with_funding, copy_rational_v2,
    copy_rational_v2_schedule, copy_rational_v2_with_funding, copy_value_v2,
    copy_value_v2_schedule, copy_value_v2_with_funding, ValueCopyV2Error, ValueCopyV2Schedule,
};
pub use value_funding::{
    compare_bytes_with_funding, ValueFundingError, ValueFundingRequest, ValueRetention,
};
