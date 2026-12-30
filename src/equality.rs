// SPDX-License-Identifier: AGPL-3.0-or-later
//! Occurrence-pair equality planning.
//!
//! The module evaluates the operand-agnostic relation in `planned_equality`. Anything that
//! needs a declaration registry or a unit graph is the caller's, not the
//! kernel's: selecting and running the top-level text/enum/quantity schedules
//! ahead of the generic occurrence-pair plan is done above the kernel with the
//! registry and unit graph the caller holds. An enum's ordering and case lookup
//! needs no declaration here, since `ValueType::Enum` carries its inline
//! `EnumShape` set (see `crate::value`'s module doc comment).
//!
//! The leaf comparison inside `plan_pairs` works on the kernel's bare
//! `Value::Enum` payload: two enum values compare equal exactly when their
//! `VariantId` digests are equal. A checked program guarantees both operands
//! share one declared `ValueType::Enum(EnumShape)` before this ever runs -- the
//! same invariant every other leaf type here relies on (an `Integer` carries no
//! declared bound either) -- so this needs no same-enum check of its own. A
//! quantity pair compares equal only in the same unit.
//!
//! Two composites are compared by declaration key first. A caller may hold a
//! value whose most-specific declaration is a descendant of the declaration a
//! slot names, so two operands of one static type can carry different
//! declarations. That is ordinary, not a malformed program: the pair is
//! unequal, with no descent into either value's slots. The kernel carries no
//! declaration graph and treats no declaration as the ancestor of another. A
//! composite against a non-composite, and two composites of one declaration
//! with different slot counts, still refuse with the checked invariant.

use crate::bounds::{Bounds, LimitKind, SizeChecks};
use crate::integer::Integer;
use crate::operation_result::Failure;
use crate::outcome::{CheckedInvariantCause, Outcome, Refusal, Stop};
use crate::value::{FieldValue, Value};
#[cfg(any(test, kani))]
use crate::value_traversal::permitting;
use crate::value_traversal::{Traversal, Worklist};
use alloc::vec::Vec;
use core::cmp::Ordering;
use ix_trace_rs::implements;

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(kani)]
#[doc(hidden)]
pub mod kani_equality;

// Leaf decisions remain in traversal order even after an earlier pair compares unequal.
fn integer_equal<E>(
    left: &Integer,
    right: &Integer,
    traversal: &mut Traversal<'_, E>,
) -> Result<bool, crate::OperationError<E>> {
    Ok(left.compare_with_traversal(right, traversal)?.is_eq())
}

fn retained_text_equal<E>(
    left: &str,
    right: &str,
    traversal: &mut Traversal<'_, E>,
) -> Result<bool, crate::OperationError<E>> {
    Ok(traversal.bytes(left.as_bytes(), right.as_bytes())?.is_eq())
}

fn uuid_equal(left: &crate::Uuid, right: &crate::Uuid) -> bool {
    left == right
}

fn admit_borrowed_operand<E>(
    value: &Value,
    bounds: &Bounds,
    traversal: &mut Traversal<'_, E>,
) -> Result<(), Failure<E>> {
    let (bytes, source, normalized) = match value {
        Value::Text(text) => {
            let source = text.payload().as_str();
            let normalized = text
                .text_type()
                .profile()
                .normalization()
                .map(|_| text.retained());
            (source.len(), Some(source), normalized)
        }
        Value::String(text) => (text.len(), Some(text.as_str()), None),
        Value::Bytes(bytes) => (bytes.len(), None, None),
        Value::JsonObject(json) => (json.canonical_text().len(), None, None),
        Value::ClockReference(reference) => (reference.text().len(), None, None),
        _ => return Ok(()),
    };
    bounds.check(LimitKind::TextInputBytes, crate::length_amount(bytes))?;
    for (kind, text) in [
        (LimitKind::TextScalars, source),
        (LimitKind::NormalizedScalars, normalized),
    ] {
        if let Some(text) = text {
            let mut count = 0;
            for (index, _) in text.chars().enumerate() {
                traversal.checkpoint(index)?;
                count += 1;
            }
            bounds.check(kind, count)?;
        }
    }
    Ok(())
}

/// Compare borrowed leaf payloads. An enclosing traversal already checked the
/// operand measures, so only a root comparison supplies bounds here.
#[implements("FR-418-AC-1", "FR-418-AC-9", "FR-418-AC-22")]
fn borrowed_leaf_equality<E>(
    left: &Value,
    right: &Value,
    bounds: Option<&Bounds>,
    traversal: &mut Traversal<'_, E>,
) -> Result<Option<bool>, Failure<E>> {
    let admit = |traversal: &mut Traversal<'_, E>| -> Result<(), Failure<E>> {
        if let Some(bounds) = bounds {
            bounds.check(LimitKind::ValueOccurrences, 1)?;
            admit_borrowed_operand(left, bounds, traversal)?;
            admit_borrowed_operand(right, bounds, traversal)?;
        }
        Ok(())
    };
    let equal = match (left, right) {
        (Value::Text(left), Value::Text(right)) => {
            admit(traversal)?;
            if left.text_type().profile() != right.text_type().profile() {
                return Err(Stop::Semantic(crate::SemanticStop::Refused(
                    Refusal::CheckedInvariant {
                        cause: CheckedInvariantCause::ValueKindMismatch,
                    },
                ))
                .into());
            }
            retained_text_equal(left.retained(), right.retained(), traversal)?
        }
        (Value::String(left), Value::String(right)) => {
            admit(traversal)?;
            retained_text_equal(left.as_str(), right.as_str(), traversal)?
        }
        (Value::Bytes(left), Value::Bytes(right)) => {
            admit(traversal)?;
            traversal.bytes(left, right)?.is_eq()
        }
        (Value::JsonObject(left), Value::JsonObject(right)) => {
            admit(traversal)?;
            retained_text_equal(left.canonical_text(), right.canonical_text(), traversal)?
        }
        (Value::ClockReference(left), Value::ClockReference(right)) => {
            admit(traversal)?;
            retained_text_equal(left.text(), right.text(), traversal)?
        }
        (Value::Enum(left), Value::Enum(right)) => {
            admit(traversal)?;
            // The variant identity determines equality independently of rank.
            left.variant()
                .equal_with_traversal(right.variant(), traversal)?
        }
        (Value::Reference(left), Value::Reference(right)) => {
            admit(traversal)?;
            if !left
                .universe()
                .compare_with_traversal(right.universe(), traversal)?
                .is_eq()
            {
                let copy_universe =
                    |universe: &crate::UniverseId, traversal: &mut Traversal<'_, E>| {
                        if bounds.is_some() {
                            Ok(universe.clone())
                        } else {
                            universe.copy_with_traversal(traversal)
                        }
                    };
                return Err(Stop::Semantic(crate::SemanticStop::Refused(
                    Refusal::ForeignReference {
                        required: copy_universe(left.universe(), traversal)?,
                        supplied: copy_universe(right.universe(), traversal)?,
                    },
                ))
                .into());
            }
            left.compare_with_traversal(right, traversal)?.is_eq()
        }
        (Value::Population(_), Value::Population(_)) => {
            admit(traversal)?;
            return Err(
                Stop::Semantic(crate::SemanticStop::Refused(Refusal::CheckedInvariant {
                    cause: CheckedInvariantCause::PopulationPair,
                }))
                .into(),
            );
        }
        _ => return Ok(None),
    };
    Ok(Some(equal))
}

#[implements("FR-418-AC-1", "FR-418-AC-2", "FR-418-AC-9")]
#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    match (left.decimal_view(), right.decimal_view(), result) {
        (Some(left), Some(right), Ok(Some(equal))) => left.coefficient_equality_agrees(&right, equal),
        (Some(_), Some(_), Ok(None)) => false,
        (Some(_), Some(_), Err(_)) => true,
        (_, _, result) => result == Ok(None),
    }
))]
fn decimal_pair_equality<E>(
    left: &Value,
    right: &Value,
    traversal: &mut Traversal<'_, E>,
) -> Result<Option<bool>, Failure<E>> {
    let (Some(left), Some(right)) = (left.as_decimal(), right.as_decimal()) else {
        return Ok(None);
    };
    match left.numerically_equal_with_traversal(right, traversal) {
        Ok(equal) => Ok(Some(equal)),
        Err(error) => Err(Failure::Access(error)),
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures result == (prefix && leaf)))]
fn fold_equal(prefix: bool, leaf: bool) -> bool {
    prefix && leaf
}

#[cfg(verus_keep_ghost)]
verus! {

/// Agreement of completed public equality for the admitted Decimal projection.
pub closed spec fn planned_equality_agrees(left: &Value, right: &Value, result: Outcome<bool>) -> bool {
    match (left.decimal_view(), right.decimal_view(), result) {
        (Some(left), Some(right), Outcome::Completed(equal)) => left.coefficient_equality_agrees(&right, equal),
        (Some(_), Some(_), Outcome::Stopped(stop)) => stop is ValueLimit || stop is Cancelled || stop is Physical,
        _ => true,
    }
}

/// Settle the actual successful or first failed step, including the Stop data.
spec fn settles_decimal_decision(
    decision: Result<bool, Failure<core::convert::Infallible>>,
    result: Outcome<bool>,
) -> bool {
    match decision {
        Ok(equal) => result == Outcome::Completed(equal),
        Err(Failure::Semantic(stop)) => result == Outcome::Stopped(stop),
        Err(Failure::Access(error)) => result matches Outcome::Stopped(stop)
            && crate::operation_result::access_stop_projection(error) == Ok(stop),
    }
}

} // verus!

/// Evaluate exact equality with admitted operands and storage for owned traversal.
#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures planned_equality_agrees(left, right, result)))]
pub fn planned_equality(
    left: &Value,
    right: &Value,
    bounds: &Bounds,
    storage: &crate::StorageBudget,
) -> Outcome<bool> {
    if let (Some(left_decimal), Some(right_decimal)) = (left.as_decimal(), right.as_decimal()) {
        let mut traversal = crate::value_traversal::scalar_traversal(bounds);
        let decision = planned_decimal_equality_with_traversal(
            left_decimal,
            right_decimal,
            bounds,
            &mut traversal,
        );
        #[cfg(verus_keep_ghost)]
        proof_decl! { let ghost observed = decision; }
        let outcome = crate::operation_result::finish_bounded_outcome(
            crate::operation_result::finish(decision),
        );
        #[cfg(verus_keep_ghost)]
        proof! { assert(settles_decimal_decision(observed, outcome)); }
        outcome
    } else {
        planned_equality_other(left, right, bounds, storage)
    }
}

// This branch uses the general tree traversal for the other value families.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verifier::external_body)]
fn planned_equality_other(
    left: &Value,
    right: &Value,
    bounds: &Bounds,
    storage: &crate::StorageBudget,
) -> Outcome<bool> {
    if let Some(outcome) = scalar_equality(left, right, bounds) {
        return outcome;
    }
    crate::value_traversal::bounded(bounds, storage, |traversal| {
        crate::operation_result::finish(planned_equality_with_traversal(
            left, right, bounds, traversal,
        ))
    })
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    ensures result matches Ok(equal) ==> left_decimal.coefficient_equality_agrees(right_decimal, equal),
        result matches Err(Failure::Semantic(stop)) ==> stop is Cancelled || stop is ValueLimit,
))]
fn planned_decimal_equality_with_traversal<E>(
    left_decimal: &crate::Decimal,
    right_decimal: &crate::Decimal,
    bounds: &Bounds,
    traversal: &mut Traversal<'_, E>,
) -> Result<bool, Failure<E>> {
    use crate::operation_result::preserve_access_error;

    bounds.check(LimitKind::ValueOccurrences, 1)?;
    let coefficients = [
        left_decimal.representation().coefficient(),
        right_decimal.representation().coefficient(),
    ];
    for coefficient in coefficients {
        bounds.check(LimitKind::IntegerBits, coefficient.magnitude_bits())?;
    }
    for coefficient in coefficients {
        let digits = preserve_access_error(coefficient.decimal_digits_with_traversal(traversal))?;
        bounds.check(LimitKind::DecimalDigits, digits)?;
    }
    let equal = preserve_access_error(
        left_decimal.numerically_equal_with_traversal(right_decimal, traversal),
    )?;
    Ok(fold_equal(true, equal))
}

/// Decide a scalar root directly. Only aggregate traversal needs a pair worklist.
#[implements("FR-418-AC-1", "FR-418-AC-9")]
fn scalar_equality(left: &Value, right: &Value, bounds: &Bounds) -> Option<Outcome<bool>> {
    let mut traversal = crate::value_traversal::scalar_traversal(bounds);
    let admitted = || bounds.check(LimitKind::ValueOccurrences, 1);
    let result = match (left, right) {
        (Value::Integer(left), Value::Integer(right)) => (|| {
            admitted()?;
            bounds.check(LimitKind::IntegerBits, left.magnitude_bits())?;
            bounds.check(LimitKind::IntegerBits, right.magnitude_bits())?;
            Ok(integer_equal(left, right, &mut traversal)?)
        })(),
        (Value::Rational(left), Value::Rational(right)) => (|| {
            admitted()?;
            bounds.check(LimitKind::IntegerBits, left.max_part_bits())?;
            bounds.check(LimitKind::IntegerBits, right.max_part_bits())?;
            Ok(left.equal_with_traversal(right, &mut traversal)?)
        })(),
        (Value::Quantity(left), Value::Quantity(right)) => (|| {
            admitted()?;
            for quantity in [left, right] {
                let mut bits = quantity.magnitude().max_part_bits();
                let terms = quantity.unit().compound_terms().unwrap_or_default();
                for (index, (_, exponent)) in terms.iter().enumerate() {
                    traversal.checkpoint(index)?;
                    bits = bits.max(exponent.magnitude_bits());
                }
                bounds.check(LimitKind::IntegerBits, bits)?;
                bounds.check(LimitKind::UnitEdges, crate::length_amount(terms.len()))?;
            }
            if !left
                .unit()
                .equal_with_traversal(right.unit(), &mut traversal)?
            {
                return Err(Stop::Semantic(crate::SemanticStop::Refused(
                    Refusal::CheckedInvariant {
                        cause: CheckedInvariantCause::ValueKindMismatch,
                    },
                ))
                .into());
            }
            Ok(left
                .magnitude()
                .equal_with_traversal(right.magnitude(), &mut traversal)?)
        })(),
        (Value::Float(left), Value::Float(right)) if left.width() == right.width() => (|| {
            admitted()?;
            bounds.check(LimitKind::IntegerBits, u64::from(left.width().bits()))?;
            Ok(left.numeric_equal(*right))
        })(),
        (Value::Boolean(left), Value::Boolean(right)) => {
            return Some(crate::evaluate_native_boolean_equality(
                *left, *right, bounds,
            ))
        }
        (Value::Uuid(left), Value::Uuid(right)) => (|| {
            admitted()?;
            Ok(uuid_equal(left, right))
        })(),
        (Value::Timestamp(left), Value::Timestamp(right)) => (|| {
            admitted()?;
            Ok(left == right)
        })(),
        _ => match borrowed_leaf_equality(left, right, Some(bounds), &mut traversal) {
            Ok(Some(equal)) => Ok(equal),
            Ok(None) => return None,
            Err(failure) => Err(failure),
        },
    };
    Some(crate::operation_result::finish_bounded_outcome(
        crate::operation_result::finish(result),
    ))
}

#[cfg(test)]
pub(crate) fn plan_equality(
    left: &Value,
    right: &Value,
    bounds: &Bounds,
    storage: &crate::StorageBudget,
) -> Result<bool, Stop> {
    planned_equality(left, right, bounds, storage).into_stop()
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn planned_equality_with_traversal<E>(
    left: &Value,
    right: &Value,
    bounds: &Bounds,
    traversal: &mut Traversal<'_, E>,
) -> Result<bool, Failure<E>> {
    admit_operands_with_traversal(left, right, bounds, traversal)?;
    plan_pairs_with_traversal(left, right, LeafRelation::Ordinary, Some(bounds), traversal)
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires left.decimal_view().is_some(), right.decimal_view().is_some(),
    ensures result is Ok ==> (
        bounds.check_projection(LimitKind::ValueOccurrences, crate::Needed::Exact(1)) == Ok(())
        && final(traversal).cancel_scope() == old(traversal).cancel_scope()
    ),
        result matches Err(Failure::Semantic(stop)) ==> stop is Cancelled || stop is ValueLimit,
))]
fn admit_operands_with_traversal<E>(
    left: &Value,
    right: &Value,
    bounds: &Bounds,
    traversal: &mut Traversal<'_, E>,
) -> Result<(), Failure<E>> {
    use crate::operation_result::preserve_access_error;

    let left_occ = preserve_access_error(left.occ_with_traversal(traversal))?;
    let right_occ = preserve_access_error(right.occ_with_traversal(traversal))?;
    admit_plan_form_with_traversal(&left_occ, &right_occ, bounds, traversal)
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires left_occ.inline_view() == Some(1i128), right_occ.inline_view() == Some(1i128),
    ensures result is Ok ==> (
        bounds.check_projection(LimitKind::ValueOccurrences, crate::Needed::Exact(1)) == Ok(())
        && final(traversal).cancel_scope() == old(traversal).cancel_scope()
    ),
        result matches Err(Failure::Semantic(stop)) ==> stop is Cancelled || stop is ValueLimit,
))]
fn admit_plan_form_with_traversal<E>(
    left_occ: &Integer,
    right_occ: &Integer,
    bounds: &Bounds,
    traversal: &mut Traversal<'_, E>,
) -> Result<(), Failure<E>> {
    use crate::operation_result::preserve_access_error;

    let order = preserve_access_error(left_occ.compare_with_traversal(right_occ, traversal))?;
    let size = if order.is_lt() { right_occ } else { left_occ };
    let size = preserve_access_error(traversal.copy_integer(size))?;
    let checks = SizeChecks::new().exact_size(LimitKind::ValueOccurrences, size);
    Bounds::admit(bounds, checks).map_err(Failure::Semantic)
}

/// One node of the occurrence-pair tree still to be formed.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Clone, Copy)]
enum Pair<'a> {
    MapKeys(&'a Value, &'a Value, LeafRelation),
    Values(&'a Value, &'a Value, LeafRelation),
    Slots(&'a FieldValue, &'a FieldValue, LeafRelation),
}

// The empty worklist starts at zero capacity for this non-ZST layout.
const _: () = assert!(core::mem::size_of::<Pair<'static>>() > 0);

#[cfg(verus_keep_ghost)]
verus! {

// Rust's constant assertion above checks this native layout on the target.
#[verifier::external_body]
proof fn nonzero_pair_layout<'a>()
    ensures crate::verus_kernel_model::element_bytes::<Pair<'a>>() > 0,
{
}

} // verus!

/// Retain one pending pair while preserving value-size checks on both operands.
#[cfg_attr(verus_keep_ghost, verus_verify)]
struct ChargedPair<'a> {
    pending: Worklist<Pair<'a>>,
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-22")]
#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result matches Err(Failure::Semantic(stop)) ==> stop is Cancelled || stop is ValueLimit,
    result matches Ok(charged) ==> (
        charged.pending.entries_view() == seq![Pair::Values(left, right, relation)]
    ),
))]
fn charge_pair_with_traversal<'a, E>(
    left: &'a Value,
    right: &'a Value,
    relation: LeafRelation,
    bounds: Option<&Bounds>,
    traversal: &mut Traversal<'_, E>,
) -> Result<ChargedPair<'a>, Failure<E>> {
    left.retained_bytes_with_traversal(bounds, traversal)?;
    right.retained_bytes_with_traversal(bounds, traversal)?;
    #[cfg(verus_keep_ghost)]
    proof! { nonzero_pair_layout(); }
    let mut pending = Worklist::new();
    crate::operation_result::preserve_access_error(
        traversal.push_pending(&mut pending, Pair::Values(left, right, relation)),
    )?;
    Ok(ChargedPair { pending })
}

type MapEntryMatch<'a> = (&'a Value, &'a Value, &'a Value, &'a Value);

/// Walk the occurrence-pair tree of two values of one static type. Two
/// composites of different declarations are one pair and unequal: a caller
/// may hold a conforming descendant where a slot names its ancestor, and the
/// kernel decides that pair from the two declaration keys alone (FR-376).
/// Operands of unlike variants, two composites of one declaration with
/// different slot counts, two populations and two collections of different
/// kinds are malformed, and refuse with the checked invariant.
#[implements("FR-418-AC-9")]
#[cfg(test)]
pub(crate) fn plan_pairs(left: &Value, right: &Value) -> Result<bool, Refusal> {
    plan_pairs_with_relation(left, right, LeafRelation::Ordinary)
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Clone, Copy)]
pub(crate) enum LeafRelation {
    Ordinary,
    Membership,
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
#[cfg(test)]
fn plan_pairs_with_relation(
    left: &Value,
    right: &Value,
    relation: LeafRelation,
) -> Result<bool, Refusal> {
    permitting(|traversal| {
        match crate::operation_result::split(plan_pairs_with_traversal(
            left, right, relation, None, traversal,
        ))? {
            Ok(plan) => Ok(Ok(plan)),
            Err(Stop::Semantic(crate::SemanticStop::Refused(refusal))) => Ok(Err(refusal)),
            Err(_) => unreachable!("pair planning has no semantic bounds"),
        }
    })
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-22")]
pub(crate) fn plan_pairs_with_traversal<E>(
    left: &Value,
    right: &Value,
    relation: LeafRelation,
    bounds: Option<&Bounds>,
    traversal: &mut Traversal<'_, E>,
) -> Result<bool, Failure<E>> {
    let mut equal = true;
    let mut charged = charge_pair_with_traversal(left, right, relation, bounds, traversal)?;
    let pending = &mut charged.pending;
    // Keep the root references available directly for the first dispatch.
    // Its builder worklist entry still accounts for exactly the same storage
    // and work as a descendant.
    let mut root = Some((left, right, relation));
    let mut visited = 0_usize;
    while !pending.is_empty() {
        traversal.checkpoint(visited)?;
        visited = visited.saturating_add(1);
        let Some(pair) = pending.pop() else {
            break;
        };
        let (left, right, relation) = if let Some(root) = root.take() {
            root
        } else {
            match pair {
                Pair::Slots(FieldValue::Present(left), FieldValue::Present(right), relation) => {
                    (left, right, relation)
                }
                Pair::Slots(FieldValue::Absent, FieldValue::Absent, _)
                | Pair::Slots(FieldValue::Null, FieldValue::Null, _) => {
                    continue;
                }
                Pair::Slots(
                    FieldValue::Present(_) | FieldValue::Absent | FieldValue::Null,
                    _,
                    _,
                ) => {
                    equal = false;
                    continue;
                }
                Pair::Values(left, right, relation) | Pair::MapKeys(left, right, relation) => {
                    (left, right, relation)
                }
            }
        };
        if let Some(leaf) = decimal_pair_equality(left, right, traversal)? {
            equal = fold_equal(equal, leaf);
            continue;
        }
        if let Some(leaf) = borrowed_leaf_equality(left, right, None, traversal)? {
            equal = fold_equal(equal, leaf);
            continue;
        }
        let leaf = match (left, right) {
            (Value::Float(l), Value::Float(r)) if l.width() == r.width() => match relation {
                LeafRelation::Ordinary => l.numeric_equal(*r),
                LeafRelation::Membership => l.bits() == r.bits(),
            },
            (Value::Boolean(l), Value::Boolean(r)) => l == r,
            (Value::Integer(l), Value::Integer(r)) => integer_equal(l, r, traversal)?,
            (Value::Rational(l), Value::Rational(r)) => l.equal_with_traversal(r, traversal)?,
            (Value::Quantity(l), Value::Quantity(r))
                if l.unit().equal_with_traversal(r.unit(), traversal)? =>
            {
                l.magnitude()
                    .equal_with_traversal(r.magnitude(), traversal)?
            }
            (Value::Uuid(l), Value::Uuid(r)) => uuid_equal(l, r),
            (Value::Timestamp(l), Value::Timestamp(r)) => l == r,
            (Value::Option(l), Value::Option(r)) => match (l.payload(), r.payload()) {
                (Some(l), Some(r)) => {
                    traversal.push_pending(pending, Pair::Values(l, r, relation))?;
                    continue;
                }
                (l, r) => l.is_some() == r.is_some(),
            },
            // Composites of different declarations are unequal; the kernel
            // holds no declaration graph, so the keys alone decide and no
            // slot of either value is visited (FR-376).
            (Value::Composite(l), Value::Composite(r))
                if !l
                    .declaration()
                    .compare_with_traversal(r.declaration(), traversal)?
                    .is_eq() =>
            {
                false
            }
            (Value::Composite(l), Value::Composite(r)) if l.slots().len() == r.slots().len() => {
                let slots = l.slots().iter().zip(r.slots()).rev();
                for (l, r) in slots {
                    traversal.push_pending(pending, Pair::Slots(l, r, relation))?;
                }
                continue;
            }
            (Value::Union(l), Value::Union(r))
                if l.declaration()
                    .compare_with_traversal(r.declaration(), traversal)?
                    .is_eq() =>
            {
                if !l.variant().equal_with_traversal(r.variant(), traversal)? {
                    false
                } else if l.payload().len() != r.payload().len() {
                    return Err(Failure::Semantic(Stop::Semantic(
                        crate::SemanticStop::Refused(Refusal::CheckedInvariant {
                            cause: CheckedInvariantCause::ValueKindMismatch,
                        }),
                    )));
                } else {
                    for (l, r) in l.payload().iter().zip(r.payload()).rev() {
                        traversal.push_pending(pending, Pair::Values(l, r, relation))?;
                    }
                    continue;
                }
            }
            (Value::Collection(l), Value::Collection(r)) => {
                let kind = l.collection_type().kind();
                if kind != r.collection_type().kind() {
                    return Err(Failure::Semantic(Stop::Semantic(
                        crate::SemanticStop::Refused(Refusal::CheckedInvariant {
                            cause: CheckedInvariantCause::CollectionKindMismatch,
                        }),
                    )));
                }
                let (l, r) = (l.elements(), r.elements());
                if l.len() != r.len() {
                    false
                } else {
                    let element_relation = if kind == crate::collection::CollectionKind::Sequence {
                        relation
                    } else {
                        LeafRelation::Membership
                    };
                    let ranks = l.iter().zip(r).rev();
                    for (l, r) in ranks {
                        traversal.push_pending(pending, Pair::Values(l, r, element_relation))?;
                    }
                    continue;
                }
            }
            (Value::Map(l), Value::Map(r)) => {
                if !l.map_type().equal_with_traversal(r.map_type(), traversal)?
                    || l.entries().len() != r.entries().len()
                {
                    false
                } else {
                    let matches = map_entry_matches_with_traversal(
                        l.entries(),
                        r.entries(),
                        relation,
                        traversal,
                    )?;
                    if let Some(matches) = matches {
                        for (left_key, left_value, right_key, right_value) in
                            matches.iter().copied().rev()
                        {
                            traversal.push_pending(
                                pending,
                                Pair::MapKeys(left_key, right_key, relation),
                            )?;
                            traversal.push_pending(
                                pending,
                                Pair::Values(left_value, right_value, relation),
                            )?;
                        }
                        continue;
                    } else {
                        false
                    }
                }
            }
            (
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
                | Value::Reference(_)
                | Value::UnavailableSequenceOccurrence
                | Value::Option(_)
                | Value::Composite(_)
                | Value::Union(_)
                | Value::Collection(_)
                | Value::Map(_),
                _,
            ) => {
                return Err(Failure::Semantic(Stop::Semantic(
                    crate::SemanticStop::Refused(Refusal::CheckedInvariant {
                        cause: CheckedInvariantCause::ValueKindMismatch,
                    }),
                )));
            }
        };
        equal = fold_equal(equal, leaf);
    }
    Ok(equal)
}

#[implements("FR-410-AC-6", "FR-418-AC-2", "FR-418-AC-9")]
fn map_entry_matches_with_traversal<'a, E>(
    left: &'a [(Value, Value)],
    right: &'a [(Value, Value)],
    relation: LeafRelation,
    traversal: &mut Traversal<'_, E>,
) -> Result<Option<crate::value_traversal::Worklist<MapEntryMatch<'a>>>, Failure<E>> {
    let invariant = || {
        Failure::Semantic(Stop::Semantic(crate::SemanticStop::Refused(
            Refusal::CheckedInvariant {
                cause: CheckedInvariantCause::ValueKindMismatch,
            },
        )))
    };
    let sort = |entries: &[(Value, Value)], traversal: &mut Traversal<'_, E>| {
        traversal.sorted_indices::<Failure<E>>(entries.len(), |l, r, traversal| {
            crate::key::compare_membership_keys_with_traversal(
                &entries[l].0,
                &entries[r].0,
                traversal,
            )?
            .ok_or_else(invariant)
        })
    };
    let left_order = sort(left, traversal)?;
    let right_order = sort(right, traversal)?;
    let mut matches = traversal.worklist_with_capacity(left.len())?;
    for (index, (l, r)) in left_order
        .iter()
        .copied()
        .zip(right_order.iter().copied())
        .enumerate()
    {
        traversal.checkpoint(index)?;
        let left_entry = &left[l];
        let right_entry = &right[r];
        let order = match (&left_entry.0, &right_entry.0, relation) {
            (Value::Float(l), Value::Float(r), LeafRelation::Ordinary)
                if l.width() == r.width() =>
            {
                Some(if l.numeric_equal(*r) {
                    Ordering::Equal
                } else {
                    l.total_order_key().cmp(&r.total_order_key())
                })
            }
            _ => crate::key::compare_membership_keys_with_traversal(
                &left_entry.0,
                &right_entry.0,
                traversal,
            )?,
        }
        .ok_or_else(invariant)?;
        if order != Ordering::Equal {
            return Ok(None);
        }
        traversal.push_pending(
            &mut matches,
            (&left_entry.0, &left_entry.1, &right_entry.0, &right_entry.1),
        )?;
    }
    Ok(Some(matches))
}

#[cfg(test)]
mod tests {
    use alloc::borrow::ToOwned;

    use alloc::vec::Vec;
    use core::num::NonZeroU64;
    use ix_trace_rs::trace;

    use super::*;

    #[test]
    fn small_integer_equality_does_not_poll_on_entry() {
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
        let value = Value::Integer(crate::Integer::from(7_i64));
        assert_eq!(
            planned_equality(&value, &value, &bounds, &storage),
            Outcome::Completed(true)
        );
        let half = Value::Rational(
            crate::Rational::new(crate::Integer::one(), crate::Integer::from(2_i64)).unwrap(),
        );
        assert_eq!(
            planned_equality(&half, &half, &bounds, &storage),
            Outcome::Completed(true)
        );
        let scalar = Value::Integer(crate::Integer::from(7_i64));
        let mut scalar_traversal = crate::value_traversal::owned_traversal(&bounds, &storage);
        let scalar_plan = plan_pairs_with_traversal(
            &scalar,
            &scalar,
            LeafRelation::Ordinary,
            Some(&bounds),
            &mut scalar_traversal,
        );
        if let Err(error) = scalar_plan {
            match error {
                crate::operation_result::Failure::Semantic(stop) => {
                    panic!("scalar pair planning stopped semantically: {stop:?}")
                }
                crate::operation_result::Failure::Access(error) => {
                    panic!("scalar pair planning stopped on access: {error:?}")
                }
            }
        }
        let sequence_type = CollectionType::new(CollectionKind::Sequence, ValueType::Integer, None);
        let left = from_admitted(
            sequence_type.clone(),
            alloc::vec![Value::Integer(crate::Integer::from(7_i64))],
        );
        let right = from_admitted(
            sequence_type,
            alloc::vec![Value::Integer(crate::Integer::from(7_i64))],
        );
        let mut traversal = crate::value_traversal::owned_traversal(&bounds, &storage);
        let left_occ = left.occ_with_traversal(&mut traversal);
        assert!(left_occ.is_ok(), "left occurrence measurement: {left_occ:?}");
        let right_occ = right.occ_with_traversal(&mut traversal);
        assert!(right_occ.is_ok(), "right occurrence measurement: {right_occ:?}");
        let admitted = admit_operands_with_traversal(&left, &right, &bounds, &mut traversal);
        assert!(admitted.is_ok(), "operand admission stopped");
        let planned = plan_pairs_with_traversal(
            &left,
            &right,
            LeafRelation::Ordinary,
            Some(&bounds),
            &mut traversal,
        );
        assert!(planned.is_ok(), "pair planning stopped");
        assert_eq!(plan_equality(&left, &right, &bounds, &storage), Ok(true));
        let boolean_type = CollectionType::new(CollectionKind::Sequence, ValueType::Boolean, None);
        let left = from_admitted(boolean_type.clone(), alloc::vec![Value::Boolean(true)]);
        let right = from_admitted(boolean_type, alloc::vec![Value::Boolean(true)]);
        assert_eq!(plan_equality(&left, &right, &bounds, &storage), Ok(true));
        assert_eq!(storage.live(), 0);
    }

    #[test]
    #[trace("FR-418-AC-1", "FR-418-AC-2", "FR-418-AC-5")]
    fn small_integer_key_map_equality_has_no_entry_or_leaf_poll() {
        let map_type = MapType::new(ValueType::Integer, ValueType::Boolean, None).unwrap();
        let storage = crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 20);
        let build = || {
            from_admitted_map(
                map_type.clone(),
                alloc::vec![(Value::Integer(Integer::from(7_i64)), Value::Boolean(true))],
                &Bounds::new(generous_limits(), crate::Cancel::new()),
                &storage,
            )
            .expect("valid integer-key map")
        };
        let left = build();
        let right = build();
        let cancel = crate::Cancel::new();
        cancel.cancel(crate::CancelCause::Requested);
        let bounds = Bounds::new(generous_limits(), cancel);
        let no_workspace = crate::StorageBudget::new(crate::StorageClass::Workspace, 0);
        assert_eq!(
            planned_equality(&left, &right, &bounds, &no_workspace),
            Outcome::Completed(true)
        );
        assert_eq!(no_workspace.live(), 0);
    }
    use crate::collection::{
        form, from_admitted, from_admitted_map, CardinalityBound, CollectionKind, CollectionType,
        MapType,
    };
    use crate::key::compare_keys_fixture;
    use crate::value::ValueType;
    use crate::ValueLimits;
    #[cfg(feature = "json-object")]
    use crate::{JsonObject, JsonObjectError};

    /// Map equality is independent of supplied entry order, and ValueType
    /// admits a map value only under its declared map type.
    #[trace("TC-958", "FR-410-AC-1", "FR-410-AC-5")]
    #[test]
    fn map_equality_matches_entries_by_key_and_checks_map_type_admission() {
        let map_type = MapType::new(ValueType::String, ValueType::Integer, None).unwrap();
        let make_map = |entries: &[(&str, i64)]| {
            from_admitted_map(
                map_type.clone(),
                entries
                    .iter()
                    .map(|(key, value)| {
                        (
                            Value::String((*key).to_owned().into()),
                            Value::Integer((*value).into()),
                        )
                    })
                    .collect(),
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
            .expect("unique map keys")
        };
        let first = make_map(&[("b", 2), ("a", 1)]);
        let empty = from_admitted_map(
            map_type.clone(),
            Vec::new(),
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
        .expect("empty map");
        let reordered = make_map(&[("a", 1), ("b", 2)]);
        let changed = make_map(&[("a", 1), ("b", 3)]);
        let changed_keys = make_map(&[("a", 1), ("c", 2)]);
        let changed_count = make_map(&[("a", 1)]);

        assert!(plan_pairs(&first, &reordered).unwrap());
        assert!(!plan_pairs(&first, &changed).unwrap());
        assert!(!plan_pairs(&first, &changed_keys).unwrap());
        assert!(!plan_pairs(&first, &changed_count).unwrap());
        let bounded_type = MapType::new(
            ValueType::String,
            ValueType::Integer,
            Some(CardinalityBound::at_most(2)),
        )
        .unwrap();
        let bounded = from_admitted_map(
            bounded_type,
            [("b", 2_i64), ("a", 1_i64)]
                .iter()
                .map(|(key, value)| {
                    (
                        Value::String((*key).to_owned().into()),
                        Value::Integer((*value).into()),
                    )
                })
                .collect(),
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
        .unwrap();
        assert!(!plan_pairs(&first, &bounded).unwrap());
        assert!(ValueType::map_fixture(map_type.clone()).admits_fixture(&first));
        assert!(!ValueType::map_fixture(
            MapType::new(ValueType::String, ValueType::Boolean, None).unwrap()
        )
        .admits_fixture(&first));
        let Value::Map(empty) = empty else {
            panic!("empty map constructor returns Value::Map");
        };
        assert_eq!(empty.map_type(), &map_type);
        assert!(empty.entries().is_empty());
        let Value::Map(first_map) = first else {
            panic!("map constructor returns Value::Map");
        };
        assert_eq!(first_map.entries().len(), 2);
        assert!(matches!(&first_map.entries()[0].0, Value::String(key) if key.as_str() == "b"));
    }

    /// A repeated admitted key is refused at the later source entry.
    #[trace("TC-958", "FR-410-AC-2")]
    #[test]
    fn map_construction_refuses_duplicate_keys_deterministically() {
        let map_type = MapType::new(ValueType::String, ValueType::Integer, None).unwrap();
        let refusal = from_admitted_map(
            map_type,
            vec![
                (
                    Value::String("same".to_owned().into()),
                    Value::Integer(1_i64.into()),
                ),
                (
                    Value::String("other".to_owned().into()),
                    Value::Integer(2_i64.into()),
                ),
                (
                    Value::String("same".to_owned().into()),
                    Value::Integer(3_i64.into()),
                ),
            ],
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
        .expect_err("duplicate map key must be rejected");
        let crate::Stop::Semantic(crate::SemanticStop::Construction(refusal)) = refusal else {
            panic!("expected construction refusal: {refusal:?}");
        };

        assert_eq!(refusal.component, crate::value::Component::Element(2));
        assert_eq!(
            refusal.cause,
            crate::value::ConstructionCause::DuplicateMember
        );
        let refusal = from_admitted_map(
            MapType::new(ValueType::String, ValueType::Integer, None).unwrap(),
            [("x", 1_i64), ("y", 2_i64), ("y", 3_i64), ("x", 4_i64)]
                .iter()
                .map(|(key, value)| {
                    (
                        Value::String((*key).to_owned().into()),
                        Value::Integer((*value).into()),
                    )
                })
                .collect(),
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
        .expect_err("report the smallest source index with an earlier equal key");
        let crate::Stop::Semantic(crate::SemanticStop::Construction(refusal)) = refusal else {
            panic!("expected construction refusal: {refusal:?}");
        };
        assert_eq!(refusal.component, crate::value::Component::Element(2));

        use crate::ieee::{FloatType, IeeeValue, IeeeWidth};
        let float_type = ValueType::Float(FloatType::exact(IeeeWidth::Binary64));
        let float_map_type = MapType::new(float_type, ValueType::Integer, None).unwrap();
        let zeros = from_admitted_map(
            float_map_type.clone(),
            [0x8000_0000_0000_0000, 0]
                .into_iter()
                .map(|bits| {
                    (
                        Value::Float(IeeeValue::binary64(bits)),
                        Value::Integer(1_i64.into()),
                    )
                })
                .collect(),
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
        .expect("signed zeros are distinct membership keys");
        assert!(matches!(&zeros, Value::Map(map) if map.entries().len() == 2));
        let nan = Value::Float(IeeeValue::binary64(0x7ff8_0000_0000_0001));
        let refusal = from_admitted_map(
            float_map_type,
            vec![
                (nan.clone(), Value::Integer(1_i64.into())),
                (nan, Value::Integer(2_i64.into())),
            ],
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
        .expect_err("same NaN membership key must be refused");
        let crate::Stop::Semantic(crate::SemanticStop::Construction(refusal)) = refusal else {
            panic!("expected construction refusal: {refusal:?}");
        };
        assert_eq!(refusal.component, crate::value::Component::Element(1));
    }

    /// The map matcher uses a sort-and-merge key comparison budget, not a
    /// nested scan whose comparison count grows quadratically.
    #[trace("TC-958", "FR-410-AC-6", "FR-418-AC-9")]
    #[test]
    fn map_entry_matching_scales_by_sorting_key_order() {
        const ENTRY_COUNT: usize = 1_024;
        let left: Vec<_> = (0..ENTRY_COUNT)
            .rev()
            .map(|key| (Value::Integer(Integer::from(key)), Value::Boolean(true)))
            .collect();
        let right: Vec<_> = (0..ENTRY_COUNT)
            .map(|key| (Value::Integer(Integer::from(key)), Value::Boolean(true)))
            .collect();
        let map_type = MapType::new(ValueType::Integer, ValueType::Boolean, None).unwrap();
        let left_map = from_admitted_map(
            map_type.clone(),
            left,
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
        .unwrap();
        let right_map = from_admitted_map(
            map_type,
            right,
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
        .unwrap();
        let (plan, comparisons) =
            crate::key::observe_key_comparisons(|| plan_pairs(&left_map, &right_map));
        assert!(plan.unwrap());
        assert!(
            comparisons >= ENTRY_COUNT,
            "matching both maps reaches their actual key owner"
        );
        assert!(
            comparisons < ENTRY_COUNT * 32,
            "{comparisons} key comparisons exceeded the two-map equality budget",
        );
    }

    /// Map construction rejects a key outside K at its source entry.
    #[trace("TC-958", "FR-410-AC-3")]
    #[test]
    fn map_construction_rejects_wrong_key_type() {
        let refusal = from_admitted_map(
            MapType::new(ValueType::String, ValueType::Integer, None).unwrap(),
            vec![
                (
                    Value::String("a".to_owned().into()),
                    Value::Integer(1_i64.into()),
                ),
                (Value::Integer(7_i64.into()), Value::Integer(2_i64.into())),
            ],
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
        .expect_err("Integer is not admitted by String key type");
        let crate::Stop::Semantic(crate::SemanticStop::Construction(refusal)) = refusal else {
            panic!("expected construction refusal: {refusal:?}");
        };
        assert_eq!(refusal.component, crate::value::Component::Element(1));
        assert_eq!(refusal.cause, crate::value::ConstructionCause::TypeMismatch);
    }

    /// Map admission includes type identity, entry count and each K/V pair.
    #[trace("TC-958", "FR-410-AC-4")]
    #[test]
    fn map_admission_checks_bound_key_value_and_kind() {
        let bounded_type = MapType::new(
            ValueType::String,
            ValueType::Integer,
            Some(CardinalityBound::at_most(1)),
        )
        .unwrap();
        let declared = ValueType::map_fixture(bounded_type.clone());
        let one = from_admitted_map(
            bounded_type.clone(),
            vec![(
                Value::String("a".to_owned().into()),
                Value::Integer(1_i64.into()),
            )],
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
        .unwrap();
        assert!(declared.admits_fixture(&one));

        let two = from_admitted_map(
            bounded_type.clone(),
            ["a", "b"]
                .into_iter()
                .enumerate()
                .map(|(index, key)| {
                    (
                        Value::String(key.to_owned().into()),
                        Value::Integer((index as i64).into()),
                    )
                })
                .collect(),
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
        .unwrap();
        assert!(!declared.admits_fixture(&two));

        let unbounded = from_admitted_map(
            MapType::new(ValueType::String, ValueType::Integer, None).unwrap(),
            vec![(
                Value::String("a".to_owned().into()),
                Value::Integer(1_i64.into()),
            )],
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
        .unwrap();
        assert!(!declared.admits_fixture(&unbounded));

        let wrong_values = from_admitted_map(
            bounded_type.clone(),
            vec![(Value::String("a".to_owned().into()), Value::Boolean(true))],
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
        .unwrap();
        assert!(!declared.admits_fixture(&wrong_values));

        let sequence = from_admitted(
            CollectionType::new(CollectionKind::Sequence, ValueType::Integer, None),
            vec![Value::Integer(1_i64.into())],
        );
        assert!(!declared.admits_fixture(&sequence));
        let wrong_map_type = from_admitted_map(
            MapType::new(
                ValueType::String,
                ValueType::Boolean,
                Some(CardinalityBound::at_most(1)),
            )
            .unwrap(),
            vec![(Value::String("a".to_owned().into()), Value::Boolean(true))],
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
        .unwrap();
        assert!(!declared.admits_fixture(&wrong_map_type));
        let map = from_admitted_map(
            bounded_type,
            vec![(
                Value::String("a".to_owned().into()),
                Value::Integer(1_i64.into()),
            )],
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
        .unwrap();
        for kind in CollectionKind::ALL {
            assert!(!ValueType::collection_fixture(CollectionType::new(
                kind,
                ValueType::Integer,
                None,
            ))
            .admits_fixture(&map));
        }
    }

    /// Maps work as Set members and as map values.
    #[trace("TC-958", "FR-410-AC-8")]
    #[test]
    fn maps_form_sets_and_nest_as_map_values() {
        let inner_type = MapType::new(ValueType::String, ValueType::Integer, None).unwrap();
        let make_inner = |entries: &[(&str, i64)]| {
            from_admitted_map(
                inner_type.clone(),
                entries
                    .iter()
                    .map(|(key, value)| {
                        (
                            Value::String((*key).to_owned().into()),
                            Value::Integer((*value).into()),
                        )
                    })
                    .collect(),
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
            .unwrap()
        };
        let first = make_inner(&[("b", 2), ("a", 1)]);
        let reordered = make_inner(&[("a", 1), ("b", 2)]);
        let smaller = make_inner(&[("a", 0)]);
        let set_type = CollectionType::new(
            CollectionKind::Set,
            ValueType::map_fixture(inner_type.clone()),
            None,
        );
        let set = form(
            &set_type,
            vec![first.clone(), reordered, smaller],
            &mut generous_meter(),
            &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
        )
        .completed()
        .expect("maps have membership keys");
        let Value::Collection(set) = set else {
            panic!("form returns a collection");
        };
        assert_eq!(set.elements().len(), 2);
        let Value::Map(smallest) = &set.elements()[0] else {
            panic!("set member is a map");
        };
        assert!(matches!(
            smallest.entries(),
            [(Value::String(key), Value::Integer(value))]
                if key.as_str() == "a" && value == &Integer::zero()
        ));

        let outer_type = MapType::new(
            ValueType::String,
            ValueType::map_fixture(inner_type.clone()),
            None,
        )
        .unwrap();
        let outer_left = from_admitted_map(
            outer_type.clone(),
            vec![(Value::String("nested".to_owned().into()), first)],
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
        .unwrap();
        let outer_right = from_admitted_map(
            outer_type,
            vec![(
                Value::String("nested".to_owned().into()),
                make_inner(&[("a", 1), ("b", 2)]),
            )],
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
        .unwrap();
        assert!(plan_pairs(&outer_left, &outer_right).unwrap());
        assert_eq!(
            compare_keys_fixture(&outer_left, &outer_right),
            Some(Ordering::Equal)
        );
    }

    /// Ordinary map equality uses numericEqual for float keys while map
    /// membership keeps signed zeros as distinct keys.
    #[trace("TC-958", "FR-410-AC-9")]
    #[test]
    fn float_map_equality_and_membership_use_different_key_relations() {
        use crate::ieee::{FloatType, IeeeValue, IeeeWidth};

        let map_type = MapType::new(
            ValueType::Float(FloatType::exact(IeeeWidth::Binary64)),
            ValueType::Integer,
            None,
        )
        .unwrap();
        let map_for = |bits| {
            from_admitted_map(
                map_type.clone(),
                vec![(
                    Value::Float(IeeeValue::binary64(bits)),
                    Value::Integer(1_i64.into()),
                )],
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
            .unwrap()
        };
        let negative_zero = map_for(0x8000_0000_0000_0000);
        let positive_zero = map_for(0);

        assert!(plan_pairs(&negative_zero, &positive_zero).unwrap());
        assert_ne!(
            compare_keys_fixture(&negative_zero, &positive_zero),
            Some(Ordering::Equal)
        );

        let set_type =
            CollectionType::new(CollectionKind::Set, ValueType::map_fixture(map_type), None);
        let set = form(
            &set_type,
            vec![negative_zero, positive_zero],
            &mut generous_meter(),
            &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
        )
        .completed()
        .expect("map membership keys distinguish signed zeros");
        let Value::Collection(set) = set else {
            panic!("form returns a collection");
        };
        assert_eq!(set.elements().len(), 2);
    }

    fn generous_limits() -> ValueLimits {
        ValueLimits {
            integer_bits: u64::MAX,
            decimal_digits: u64::MAX,
            scale_expansion: u64::MAX,
            text_input_bytes: u64::MAX,
            text_scalars: u64::MAX,
            normalized_scalars: u64::MAX,
            unit_edges: u64::MAX,
            value_occurrences: u64::MAX,
        }
    }

    fn generous_meter() -> Bounds {
        Bounds::new(generous_limits(), crate::Cancel::new())
    }

    fn e21_list_shape_operands(first_head_unequal: bool) -> (Value, Value) {
        let declaration = crate::node::NodeKey::fixture(42);
        let list = |heads: [i64; 8]| {
            heads
                .into_iter()
                .rev()
                .fold(None, |tail: Option<Value>, head| {
                    let tail = tail.map_or(FieldValue::Absent, FieldValue::Present);
                    Some(crate::value::from_admitted_slots_fixture(
                        declaration.clone(),
                        vec![
                            FieldValue::Present(Value::Integer(Integer::from(head))),
                            tail,
                        ]
                        .into_boxed_slice(),
                    ))
                })
                .expect("the qualification list has eight nodes")
        };
        let left_heads = if first_head_unequal {
            [0, 2, 3, 4, 5, 6, 7, 8]
        } else {
            [1, 2, 3, 4, 5, 6, 7, 8]
        };
        (list(left_heads), list([1, 2, 3, 4, 5, 6, 7, 8]))
    }

    #[trace("TC-932", "FR-375-AC-9")]
    #[test]
    fn equality_relation_of_equal_and_first_head_unequal_lists() {
        let bounds = generous_meter();
        let owner = crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 20);
        for (different, expected) in [(false, true), (true, false)] {
            let (left, right) = e21_list_shape_operands(different);
            assert_eq!(
                planned_equality(&left, &right, &bounds, &owner),
                Outcome::Completed(expected)
            );
            assert_eq!(owner.live(), 0);
        }
    }

    /// `plan_equality` reports the exact pair count of two equal
    /// integers without charging.
    #[test]
    fn equality_decides_equal_integers() {
        let left = Value::Integer(Integer::one());
        let right = Value::Integer(Integer::one());
        let plan = plan_equality(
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
        .unwrap();
        assert!(plan);
    }

    #[trace(
        "FR-397-AC-3",
        "FR-397-AC-5",
        "FR-418-AC-9",
        "FR-418-AC-22",
        "FR-421-AC-1"
    )]
    #[test]
    fn small_inline_scalar_equality_uses_bounds_without_workspace_or_entry_polls() {
        use crate::{
            Cancel, CancelCause, Decimal, Rational, StorageBudget, StorageClass, Timestamp, Uuid,
        };
        let cancel = Cancel::observing(|| panic!("inline scalar equality polled"));
        cancel.cancel(CancelCause::Requested);
        let bounds = Bounds::new(generous_limits(), cancel);
        let no_occurrences = Bounds::new(
            crate::ValueLimits {
                value_occurrences: 0,
                ..generous_limits()
            },
            bounds.cancel().clone(),
        );
        let owner = StorageBudget::new(StorageClass::Workspace, 0);
        let one = Integer::one();
        let two = Integer::from(2_i64);
        let rational = |n| Value::Rational(Rational::new(n, two.clone()).unwrap());
        let quantity = |n| {
            Value::Quantity(crate::Quantity::new(
                Rational::from_integer(n),
                crate::UnitId::declared(crate::NodeKey::fixture(2)),
            ))
        };
        let uuid =
            Value::Uuid(Uuid::from_canonical_text("00112233-4455-6677-8899-aabbccddeeff").unwrap());
        let different_uuid =
            Value::Uuid(Uuid::from_canonical_text("00112233-4455-6677-8899-aabbccddee00").unwrap());
        let timestamp = Value::Timestamp(Timestamp::from_canonical_text_fixture("-1").unwrap());
        let different_timestamp =
            Value::Timestamp(Timestamp::from_canonical_text_fixture("0").unwrap());
        for (left, right, expected) in [
            (Value::Boolean(true), Value::Boolean(false), false),
            (
                Value::Integer(one.clone()),
                Value::Integer(two.clone()),
                false,
            ),
            (rational(one.clone()), rational(one.clone()), true),
            (quantity(one.clone()), quantity(one.clone()), true),
            (uuid.clone(), uuid.clone(), true),
            (uuid, different_uuid, false),
            (timestamp.clone(), timestamp.clone(), true),
            (timestamp, different_timestamp, false),
            (
                Value::Decimal(Decimal::new(one, 0)),
                Value::Decimal(Decimal::new(Integer::from(10_i64), 1)),
                true,
            ),
        ] {
            assert_eq!(
                planned_equality(&left, &right, &bounds, &owner),
                Outcome::Completed(expected)
            );
            assert_eq!(
                planned_equality(&left, &right, &no_occurrences, &owner),
                Outcome::Stopped(Stop::ValueLimit {
                    limit: LimitKind::ValueOccurrences,
                    bound: 0,
                    needed: crate::Needed::Exact(1),
                })
            );
        }
        let tight = Bounds::new(
            crate::ValueLimits {
                integer_bits: 1,
                ..generous_limits()
            },
            bounds.cancel().clone(),
        );
        assert_eq!(
            planned_equality(
                &Value::Integer(two.clone()),
                &Value::Integer(two),
                &tight,
                &owner
            ),
            Outcome::Stopped(Stop::ValueLimit {
                limit: LimitKind::IntegerBits,
                bound: 1,
                needed: crate::Needed::Exact(2),
            })
        );
    }

    /// Structural equality uses IEEE numeric equality at float leaves: NaN is
    /// unequal to itself, while signed zero compares equal.
    #[trace("TC-194", "FR-149-AC-25")]
    #[test]
    fn float_leaves_use_ieee_numeric_equality() {
        use crate::ieee::IeeeValue;

        let equal = |left, right| {
            plan_equality(
                &Value::Float(left),
                &Value::Float(right),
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
            .expect("same-width float equality has a plan")
        };
        assert!(equal(
            IeeeValue::binary64(0),
            IeeeValue::binary64(0x8000_0000_0000_0000)
        ));
        assert!(!equal(
            IeeeValue::binary64(0x7ff8_0000_0000_0000),
            IeeeValue::binary64(0x7ff8_0000_0000_0000)
        ));
    }

    /// Sequences recurse with numeric float equality, while set members use
    /// bit identity for both signed zero and NaN payloads.
    #[trace("TC-194", "FR-149-AC-25", "FR-149-AC-26")]
    #[test]
    fn collection_float_equality_selects_its_membership_relation() {
        use crate::collection::{
            form_collection, CardinalityBound, CollectionKind, CollectionType,
        };
        use crate::ieee::{FloatType, IeeeValue, IeeeWidth};
        use crate::value::ValueType;

        let make = |kind, bits: &[u64]| {
            let collection_type = CollectionType::new(
                kind,
                ValueType::Float(FloatType::exact(IeeeWidth::Binary64)),
                Some(CardinalityBound::new(0, 4).expect("valid bound")),
            );
            form_collection(
                &collection_type,
                bits.iter()
                    .copied()
                    .map(|bits| Value::Float(IeeeValue::binary64(bits)))
                    .collect(),
                &mut generous_meter(),
                &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
            )
            .completed()
            .expect("the collection is admitted")
        };
        let equal = |left: &Value, right: &Value| {
            let mut meter = generous_meter();
            planned_equality(
                left,
                right,
                &mut meter,
                &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
            )
            .completed()
            .expect("the equality plan fits the meter")
        };

        let positive_zero = 0;
        let negative_zero = 0x8000_0000_0000_0000;
        let nan = 0x7ff8_0000_0000_0000;
        let distinct_nan = 0x7ff8_0000_0000_0001;
        assert!(equal(
            &make(CollectionKind::Sequence, &[positive_zero]),
            &make(CollectionKind::Sequence, &[negative_zero])
        ));
        assert!(equal(
            &make(CollectionKind::Set, &[nan]),
            &make(CollectionKind::Set, &[nan])
        ));
        assert!(!equal(
            &make(CollectionKind::Set, &[positive_zero]),
            &make(CollectionKind::Set, &[negative_zero])
        ));
        assert!(!equal(
            &make(CollectionKind::Set, &[nan]),
            &make(CollectionKind::Set, &[distinct_nan])
        ));
    }

    /// TC-992: native String equality compares exact scalar sequences; its
    /// NFC control keeps Text's declared normalization semantics.
    #[trace("TC-992", "FR-056-AC-23")]
    #[test]
    fn native_string_equality_does_not_normalize_like_text() {
        let composed = Value::String("é".to_owned().into());
        let decomposed = Value::String("e\u{301}".to_owned().into());
        let equal_copy = Value::String("e\u{301}".to_owned().into());
        let compare = |left: &Value, right: &Value| {
            let cancel = crate::Cancel::observing(|| panic!("short text equality polled"));
            cancel.cancel(crate::CancelCause::Requested);
            planned_equality(
                left,
                right,
                &Bounds::new(generous_limits(), cancel),
                &crate::StorageBudget::new(crate::StorageClass::Workspace, 0),
            )
            .completed()
            .expect("same native String type compares")
        };

        assert!(compare(&decomposed, &equal_copy));
        assert!(!compare(&composed, &decomposed));
        let text_type = crate::text::TextType::new(0, 8, crate::text::TextProfile::Nfc)
            .expect("valid text bounds");
        let text_value = |source: &str| {
            let mut meter = generous_meter();
            Value::Text(
                crate::text::admit_text(
                    &crate::text::TextPayload::from_utf8_unbounded(source.as_bytes())
                        .expect("UTF-8"),
                    &text_type,
                    &mut meter,
                    &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
                )
                .completed()
                .expect("NFC text admission"),
            )
        };
        assert!(compare(&text_value("é"), &text_value("e\u{301}")));
    }

    /// FR-149-AC-23: native Bytes equality compares complete octet sequences.
    #[trace("FSpec-FR-149-AC-23", "FSpec-FR-149-AC-24")]
    #[test]
    #[cfg(feature = "json-object")]
    fn native_bytes_equality_compares_octet_sequences() {
        let empty = Value::Bytes(Vec::new().into());
        let zero = Value::Bytes(vec![0x00].into());
        let bytes = Value::Bytes(vec![0x00, 0xff].into());
        let equal = Value::Bytes(vec![0x00, 0xff].into());
        let changed = Value::Bytes(vec![0x00, 0xfe].into());
        let extended = Value::Bytes(vec![0x00, 0xff, 0x00].into());
        let compare = |left: &Value, right: &Value| {
            let mut meter = generous_meter();
            planned_equality(
                left,
                right,
                &mut meter,
                &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
            )
            .completed()
            .expect("admitted same-kind values compare")
        };

        assert!(compare(&bytes, &equal));
        assert!(!compare(&bytes, &changed));
        assert!(!compare(&bytes, &extended));
        assert!(!compare(&empty, &zero));
        assert!(matches!(
            plan_equality(
                &bytes,
                &Value::JsonObject(
                    JsonObject::from_json_text(
                        "[]",
                        &crate::Bounds::new(
                            crate::ValueLimits {
                                integer_bits: 8192,
                                decimal_digits: 4096,
                                scale_expansion: 4096,
                                text_input_bytes: 16384,
                                text_scalars: 8192,
                                normalized_scalars: 8192,
                                unit_edges: 1024,
                                value_occurrences: 8192
                            },
                            crate::Cancel::new()
                        ),
                        &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 24)
                    )
                    .unwrap()
                ),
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
                    cause: CheckedInvariantCause::ValueKindMismatch
                }
            )))
        ));
    }

    /// FR-149-AC-23: JsonObject equality follows its canonical JCS payload.
    #[trace("FSpec-FR-149-AC-23", "FSpec-FR-149-AC-24")]
    #[test]
    #[cfg(feature = "json-object")]
    fn native_json_object_equality_compares_canonical_payloads() {
        let json = |text| {
            Value::JsonObject(
                JsonObject::from_json_text(
                    text,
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
                .unwrap(),
            )
        };
        let object = json("{\"a\":1,\"b\":[true,null]}");
        let same = json("{\"a\":1,\"b\":[true,null]}");
        let reversed_array = json("{\"a\":1,\"b\":[null,true]}");
        let changed = json("{\"a\":2,\"b\":[true,null]}");
        let missing_member = json("{\"a\":1}");
        let extra_member = json("{\"a\":1,\"b\":[true,null],\"c\":{}}");
        let empty = json("{}");
        let empty_copy = json("{}");
        let compare = |left: &Value, right: &Value| {
            let cancel = crate::Cancel::observing(|| panic!("short JSON equality polled"));
            cancel.cancel(crate::CancelCause::Requested);
            planned_equality(
                left,
                right,
                &Bounds::new(generous_limits(), cancel),
                &crate::StorageBudget::new(crate::StorageClass::Workspace, 0),
            )
            .completed()
            .expect("admitted same-kind values compare")
        };

        assert!(compare(&object, &same));
        assert!(!compare(&object, &reversed_array));
        assert!(!compare(&object, &changed));
        assert!(!compare(&object, &missing_member));
        assert!(!compare(&object, &extra_member));
        assert!(compare(&empty, &empty_copy));

        let inserted_b_first = json("{\"b\":1,\"a\":2}");
        let inserted_a_first = json("{\"a\":2,\"b\":1}");
        assert!(compare(&inserted_b_first, &inserted_a_first));
        assert_eq!(
            JsonObject::from_json_text(
                "not JSON",
                &crate::Bounds::new(
                    crate::ValueLimits {
                        integer_bits: 8192,
                        decimal_digits: 4096,
                        scale_expansion: 4096,
                        text_input_bytes: 16384,
                        text_scalars: 8192,
                        normalized_scalars: 8192,
                        unit_edges: 1024,
                        value_occurrences: 8192
                    },
                    crate::Cancel::new()
                ),
                &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 24)
            ),
            Err(crate::Stop::Semantic(crate::SemanticStop::JsonObject(
                JsonObjectError::InvalidJson
            )))
        );
        let Value::JsonObject(inserted_b_first) = inserted_b_first else {
            unreachable!();
        };
        let Value::JsonObject(inserted_a_first) = inserted_a_first else {
            unreachable!();
        };
        assert_eq!(
            inserted_b_first, inserted_a_first,
            "member insertion order canonicalizes to the same payload"
        );
        assert!(matches!(
            plan_equality(
                &object,
                &Value::Bytes(vec![].into()),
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
                    cause: CheckedInvariantCause::ValueKindMismatch
                }
            )))
        ));
    }

    /// `planned_equality` completes true for two equal integers
    /// under a generous meter, and a meter with no `value_occurrences` left
    /// cannot admit `equality.plan-form`, so the identical comparison
    /// returns `Outcome::Stopped` instead.
    #[test]
    fn planned_equality_charges_and_a_tight_meter_is_incomplete() {
        let left = Value::Integer(Integer::one());
        let right = Value::Integer(Integer::one());

        let mut generous = generous_meter();
        let outcome = planned_equality(
            &left,
            &right,
            &mut generous,
            &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
        );
        assert!(outcome.completed().expect("charges available"));

        let mut tight = Bounds::new(
            ValueLimits {
                value_occurrences: 0,
                ..generous_limits()
            },
            crate::Cancel::new(),
        );
        let outcome = planned_equality(
            &left,
            &right,
            &mut tight,
            &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
        );
        assert!(matches!(outcome, Outcome::Stopped(_)));
    }

    /// A slot pair that is absent, null or mismatched is one pair event, as
    /// are the root pair and each present slot pair (FR-376-AC-4).
    #[trace("TC-924", "FR-376-AC-4")]
    #[test]
    fn absent_null_and_mismatched_slot_pairs_count_one_pair_each() {
        let declaration = crate::node::NodeKey::fixture(43);
        let one = || FieldValue::Present(Value::Integer(Integer::one()));
        let equal = |left: FieldValue, right: FieldValue| {
            let node = |tail: FieldValue| {
                crate::value::from_admitted_slots_fixture(
                    declaration.clone(),
                    vec![one(), tail].into_boxed_slice(),
                )
            };
            let plan = plan_equality(
                &node(left),
                &node(right),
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
            .unwrap();
            plan
        };
        for (left, right, expected) in [
            (FieldValue::Absent, FieldValue::Absent, true),
            (FieldValue::Null, FieldValue::Null, true),
            (one(), FieldValue::Absent, false),
            (FieldValue::Absent, FieldValue::Null, false),
        ] {
            assert_eq!(equal(left, right), expected);
        }
    }

    #[trace("TC-932")]

    /// two equal integers plan one pair and compare equal.
    #[test]
    fn equal_integers_plan_one_equal_pair() {
        let left = Value::Integer(Integer::one());
        let right = Value::Integer(Integer::one());
        let plan = plan_pairs(&left, &right).unwrap();
        assert!(plan);
    }

    /// TC-297 (FR-089-AC-6): a population pair is not an equality operand
    /// pair in the kernel.
    #[trace("TC-297", "FR-089-AC-6", "FR-369-AC-2", "FR-389-AC-8")]
    #[test]
    fn plan_pairs_refuses_a_population_pair() {
        use crate::identity::PopulationId;

        let left = Value::Population(PopulationId::fixture(1));
        let right = Value::Population(PopulationId::fixture(2));
        assert!(matches!(
            plan_pairs(&left, &right),
            Err(Refusal::CheckedInvariant {
                cause: CheckedInvariantCause::PopulationPair,
            })
        ));
        assert!(matches!(
            planned_equality(
                &left,
                &right,
                &mut Bounds::new(generous_limits(), crate::Cancel::new()),
                &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30)
            ),
            Outcome::Stopped(crate::Stop::Semantic(crate::SemanticStop::Refused(
                Refusal::CheckedInvariant {
                    cause: CheckedInvariantCause::PopulationPair,
                }
            )))
        ));
        assert!(matches!(
            plan_pairs(&left, &left),
            Err(Refusal::CheckedInvariant {
                cause: CheckedInvariantCause::PopulationPair,
            })
        ));
    }

    /// Trace: FR-369-AC-2
    #[test]
    fn incompatible_pairs_report_specific_causes_without_a_boolean() {
        use crate::collection::{from_admitted, CollectionKind, CollectionType};
        use crate::identity::PopulationId;
        use crate::value::ValueType;

        let collection =
            |kind| from_admitted(CollectionType::new(kind, ValueType::Integer, None), vec![]);
        let population = || Value::Population(PopulationId::fixture(1));
        let cases = [
            (
                collection(CollectionKind::Set),
                collection(CollectionKind::Bag),
                CheckedInvariantCause::CollectionKindMismatch,
            ),
            (
                population(),
                Value::Boolean(true),
                CheckedInvariantCause::ValueKindMismatch,
            ),
            (
                Value::Boolean(true),
                population(),
                CheckedInvariantCause::ValueKindMismatch,
            ),
            (
                Value::Integer(Integer::one()),
                Value::Boolean(true),
                CheckedInvariantCause::ValueKindMismatch,
            ),
        ];
        for (left, right, cause) in cases {
            let expected = Refusal::CheckedInvariant { cause };
            assert!(matches!(plan_pairs(&left, &right), Err(actual) if actual == expected));
            assert_eq!(
                plan_equality(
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
                ),
                Err(crate::Stop::Semantic(crate::SemanticStop::Refused(
                    expected.clone()
                )))
            );
            assert_eq!(
                planned_equality(
                    &left,
                    &right,
                    &mut Bounds::new(generous_limits(), crate::Cancel::new()),
                    &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30)
                ),
                Outcome::Stopped(crate::Stop::Semantic(crate::SemanticStop::Refused(
                    expected
                )))
            );
        }
    }

    /// a reference pair of different universes refuses with
    /// `ForeignReference` rather than comparing structurally, carrying the
    /// left operand's universe as `required` and the right's as `supplied`.
    #[test]
    fn foreign_reference_pair_is_refused() {
        use crate::identity::{EffectiveId, ObjectId, UniverseId};
        use crate::reference::ObjectReference;

        let object_type = EffectiveId::fixture(1);
        let object = ObjectId::new("o1").unwrap();
        let left_universe = UniverseId::fixture(10);
        let right_universe = UniverseId::fixture(20);
        let left = Value::Reference(ObjectReference::new(
            left_universe.clone(),
            object_type.clone(),
            object.clone(),
        ));
        let right = Value::Reference(ObjectReference::new(
            right_universe.clone(),
            object_type,
            object,
        ));
        let Err(refusal) = plan_pairs(&left, &right) else {
            panic!("expected ForeignReference");
        };
        let expected = Refusal::ForeignReference {
            required: left_universe,
            supplied: right_universe,
        };
        assert_eq!(refusal, expected);
        let cancel = crate::Cancel::observing(|| panic!("short reference equality polled"));
        cancel.cancel(crate::CancelCause::Requested);
        let bounds = Bounds::new(generous_limits(), cancel);
        let workspace = crate::StorageBudget::new(crate::StorageClass::Workspace, 0);
        assert_eq!(
            planned_equality(&left, &left, &bounds, &workspace),
            Outcome::Completed(true),
        );
        assert_eq!(
            planned_equality(&left, &right, &bounds, &workspace),
            Outcome::Stopped(Stop::Semantic(crate::SemanticStop::Refused(expected))),
        );
    }

    #[test]
    #[trace("FR-418-AC-22")]
    fn enum_root_equality_compares_variants_without_workspace_or_entry_polls() {
        use crate::value::EnumMember;

        let first = crate::VariantId::fixture(1);
        let left = Value::Enum(EnumMember::new(first.clone(), 0));
        let same_variant = Value::Enum(EnumMember::new(first, 1));
        let different_variant = Value::Enum(EnumMember::new(crate::VariantId::fixture(2), 0));
        let cancel = crate::Cancel::observing(|| panic!("short enum equality polled"));
        cancel.cancel(crate::CancelCause::Requested);
        let bounds = Bounds::new(generous_limits(), cancel);
        let workspace = crate::StorageBudget::new(crate::StorageClass::Workspace, 0);
        assert_eq!(
            planned_equality(&left, &same_variant, &bounds, &workspace),
            Outcome::Completed(true),
        );
        assert_eq!(
            planned_equality(&left, &different_variant, &bounds, &workspace),
            Outcome::Completed(false),
        );
    }
}
