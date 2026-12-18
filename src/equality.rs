// SPDX-License-Identifier: AGPL-3.0-or-later
//! Occurrence-pair equality planning.
//!
//! The module holds the operand-agnostic occurrence-pair plan: [`plan_pairs`],
//! [`plan_equality`], `planned_equality`, [`EqualityPlan`] and
//! [`EqualityEvaluation`]. Anything that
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

use crate::accounting::{Charge, ChargePoint, LimitKind, Meter};
use crate::accounting_v2::{
    AdmissionResult, Cursor, EventDescriptor, EventKind, EventLocus, GrantRequest,
    PreflightOutcome, PreflightStop, SizeIncrement,
};
use crate::integer::Integer;
use crate::location::Location;
use crate::outcome::{CheckedInvariantCause, Outcome, Refusal, Stop};
use crate::scalar_funding::Failure;
use crate::value::{FieldValue, Value};
use crate::value_funding::{permitting, Funding};
use alloc::vec::Vec;
use core::cmp::Ordering;
use ix_trace_rs::implements;

#[cfg(kani)]
#[doc(hidden)]
pub mod kani_equality;

// These are the leaf decisions inside pair planning. Funding and pair counts
// stay in traversal order even after an earlier pair has compared unequal.
fn integer_equal<E>(
    left: &Integer,
    right: &Integer,
    funding: &mut Funding<'_, E>,
) -> Result<bool, crate::ValueFundingError<E>> {
    Ok(left.compare_funded(right, funding)?.is_eq())
}

fn retained_text_equal<E>(
    left: &str,
    right: &str,
    funding: &mut Funding<'_, E>,
) -> Result<bool, crate::ValueFundingError<E>> {
    Ok(funding.bytes(left.as_bytes(), right.as_bytes())?.is_eq())
}

fn uuid_equal(left: &crate::Uuid, right: &crate::Uuid) -> bool {
    left == right
}

fn fold_equal(prefix: bool, leaf: bool) -> bool {
    prefix && leaf
}

/// The complete occurrence-pair plan of one planned equality.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct EqualityPlan {
    pair_events: Integer,
}

impl EqualityPlan {
    /// Wrap an already-computed pair count. `pub`, not merely a private
    /// struct literal: `EqualityPlan` is a plain data holder with no
    /// invariant beyond "this many pairs were planned", so it carries no
    /// accounting charge of its own; a caller's own occurrence-pair walk (over its
    /// own `Value`, a distinct type from this crate's) needs this to build
    /// one from a count it computed itself, the same way this module's own
    /// [`plan_equality`] does internally.
    pub fn new(pair_events: Integer) -> Self {
        Self { pair_events }
    }

    /// The exact number of planned `equality.pair` events.
    pub fn pair_events(&self) -> &Integer {
        &self.pair_events
    }
}

/// The result and pair-event count produced by one completed metered equality.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EqualityEvaluation {
    equal: bool,
    plan: EqualityPlan,
}

impl EqualityEvaluation {
    /// The exact equality relation from the formed plan.
    pub fn equal(&self) -> bool {
        self.equal
    }

    /// The exact pair-event plan used by this evaluation.
    pub fn plan(&self) -> &EqualityPlan {
        &self.plan
    }
}

/// Form the plan of two completed operands of one type, without charge. A
/// reference pair of different universes refuses with `foreign_reference`.
///
/// **Stays `pub` and unmetered.** This
/// walks the whole occurrence-pair tree of caller-supplied values with no
/// meter, which is the risk profile of any unmetered walk. The difference
/// here is that "without charge" is this function's entire documented purpose: it lets a caller size an equality check's cost
/// (via [`EqualityPlan::pair_events`]) *before* spending [`planned_equality`]'s
/// metered budget on it. Giving it a `&mut Meter` would defeat that purpose,
/// and demoting it to `pub(crate)` deletes a capability callers rely on that has
/// no in-crate substitute (`planned_equality` needs the `equal` bool this
/// plan discards, so it cannot be rewritten to call this instead). Left
/// `pub` and documented: a caller that does not want unbounded work must
/// bound its own operand size before calling this, the same way any
/// pre-metering admission check must.
///
/// **Round 2 correction:** "size the cost before spending the budget"
/// overstates what this buys. The walk here costs exactly what
/// [`planned_equality`]'s does over the same pair -- it is not a cheaper
/// estimate. Calling this first does not let a caller *avoid* paying that
/// cost; it lets them pay it once unmetered to decide whether to pay it
/// again metered.
pub fn plan_equality(left: &Value, right: &Value) -> Result<EqualityPlan, Refusal> {
    plan_pairs(left, right).map(|plan| EqualityPlan {
        pair_events: plan.pairs,
    })
}

/// The equality schedule over completed operands of one type: charges
/// `equality.plan-form`, `equality.plan`, one `equality.pair` per planned
/// occurrence-path pair and `equality.result-retain`.
pub fn planned_equality(left: &Value, right: &Value, meter: &mut Meter) -> Outcome<bool> {
    match planned_equality_with_plan(left, right, meter) {
        Outcome::Completed(result) => Outcome::Completed(result.equal()),
        Outcome::Undefined(reason) => Outcome::Undefined(reason),
        Outcome::Refused(reason) => Outcome::Refused(reason),
        Outcome::Incomplete(record) => Outcome::Incomplete(record),
    }
}

/// Evaluate equality and return the relation and pair count from the same plan.
/// The returned record exists only after every scheduled meter charge succeeds.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub fn planned_equality_with_plan(
    left: &Value,
    right: &Value,
    meter: &mut Meter,
) -> Outcome<EqualityEvaluation> {
    permitting(|funding| {
        crate::scalar_funding::finish(planned_equality_funded(left, right, meter, funding))
    })
}

/// Form the native equality plan and retain its relation and pair count using
/// the original Meter schedule and caller mechanical admission.
/// Funding failure preserves the original callback error separately from Outcome.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub fn planned_equality_with_plan_with_funding<E>(
    left: &Value,
    right: &Value,
    meter: &mut Meter,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Outcome<EqualityEvaluation>, crate::ValueFundingError<E>> {
    crate::scalar_funding::finish(planned_equality_funded(
        left,
        right,
        meter,
        &mut Funding::new(before),
    ))
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn planned_equality_funded<E>(
    left: &Value,
    right: &Value,
    meter: &mut Meter,
    funding: &mut Funding<'_, E>,
) -> Result<EqualityEvaluation, Failure<E>> {
    let left_occ = left.occ_funded(funding)?;
    let right_occ = right.occ_funded(funding)?;
    charge_plan_form_funded(&left_occ, &right_occ, meter, funding)?;
    let plan = plan_pairs_funded(left, right, LeafRelation::Ordinary, funding)?;
    charge_pairs_funded(&plan.pairs, meter, funding)?;
    Ok(EqualityEvaluation {
        equal: plan.equal,
        plan: EqualityPlan {
            pair_events: plan.pairs,
        },
    })
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn charge_plan_form_funded<E>(
    left_occ: &Integer,
    right_occ: &Integer,
    meter: &mut Meter,
    funding: &mut Funding<'_, E>,
) -> Result<(), Failure<E>> {
    let size = if left_occ.compare_funded(right_occ, funding)?.is_lt() {
        right_occ
    } else {
        left_occ
    };
    let size = funding.copy_integer(size)?;
    let work = funding.add(left_occ, right_occ)?;
    funding.work(1)?;
    Meter::charge_funded(
        meter,
        Charge::new(ChargePoint::EqualityPlanForm)
            .exact_size_funded(LimitKind::ValueOccurrences, size, funding)?
            .work(work),
        funding,
    )?;
    Ok(())
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn charge_pairs_funded<E>(
    pairs: &Integer,
    meter: &mut Meter,
    funding: &mut Funding<'_, E>,
) -> Result<(), Failure<E>> {
    funding.work(1)?;
    meter.charge_plan_funded(pairs, funding)?;
    let mut remaining = funding.copy_integer(pairs)?;
    loop {
        funding.work(1)?;
        if remaining.is_zero() {
            break;
        }
        Meter::charge_funded(meter, Charge::new(ChargePoint::EqualityPair), funding)?;
        remaining = funding.subtract(&remaining, &Integer::one())?;
    }
    funding.work(1)?;
    Meter::charge_funded(
        meter,
        Charge::new(ChargePoint::EqualityResultRetain).results(1),
        funding,
    )?;
    Ok(())
}

/// A formed plan: its pair count and the relation's Boolean.
pub(crate) struct PlannedPairs {
    pub(crate) pairs: Integer,
    pub(crate) equal: bool,
}

/// One node of the occurrence-pair tree still to be formed.
#[derive(Clone, Copy)]
enum Pair<'a> {
    MapKeys(&'a Value, &'a Value, LeafRelation),
    Values(&'a Value, &'a Value, LeafRelation),
    Slots(&'a FieldValue, &'a FieldValue, LeafRelation),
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
pub(crate) fn plan_pairs(left: &Value, right: &Value) -> Result<PlannedPairs, Refusal> {
    plan_pairs_with_relation(left, right, LeafRelation::Ordinary)
}

#[derive(Clone, Copy)]
pub(crate) enum LeafRelation {
    Ordinary,
    Membership,
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn plan_pairs_with_relation(
    left: &Value,
    right: &Value,
    relation: LeafRelation,
) -> Result<PlannedPairs, Refusal> {
    permitting(|funding| {
        match crate::scalar_funding::split(plan_pairs_funded(left, right, relation, funding))? {
            Ok(plan) => Ok(Ok(plan)),
            Err(Stop::Refused(refusal)) => Ok(Err(refusal)),
            Err(_) => unreachable!("pair planning has no semantic meter"),
        }
    })
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub(crate) fn plan_pairs_funded<E>(
    left: &Value,
    right: &Value,
    relation: LeafRelation,
    funding: &mut Funding<'_, E>,
) -> Result<PlannedPairs, Failure<E>> {
    let mut pairs = Integer::zero();
    let mut equal = true;
    let mut pending = Vec::new();
    funding.push(&mut pending, Pair::Values(left, right, relation))?;
    // Keep the root references available directly for the first dispatch.
    // Its funded worklist entry still accounts for exactly the same storage
    // and work as a descendant.
    let mut root = Some((left, right, relation));
    while !pending.is_empty() {
        funding.work(1)?;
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
                    pairs = funding.add(&pairs, &Integer::one())?;
                    continue;
                }
                Pair::Slots(
                    FieldValue::Present(_) | FieldValue::Absent | FieldValue::Null,
                    _,
                    _,
                ) => {
                    pairs = funding.add(&pairs, &Integer::one())?;
                    equal = false;
                    continue;
                }
                Pair::Values(left, right, relation) | Pair::MapKeys(left, right, relation) => {
                    (left, right, relation)
                }
            }
        };
        pairs = funding.add(&pairs, &Integer::one())?;
        funding.work(1)?;
        let leaf = match (left, right) {
            (Value::Float(l), Value::Float(r)) if l.width() == r.width() => match relation {
                LeafRelation::Ordinary => l.numeric_equal(*r),
                LeafRelation::Membership => l.bits() == r.bits(),
            },
            (Value::Boolean(l), Value::Boolean(r)) => l == r,
            (Value::Integer(l), Value::Integer(r)) => integer_equal(l, r, funding)?,
            (Value::Rational(l), Value::Rational(r)) => l.equal_funded(r, funding)?,
            (Value::Decimal(l), Value::Decimal(r)) => l.numerically_equal_funded(r, funding)?,
            (Value::Quantity(l), Value::Quantity(r))
                if l.unit().equal_funded(r.unit(), funding)? =>
            {
                l.magnitude().equal_funded(r.magnitude(), funding)?
            }
            (Value::Text(l), Value::Text(r))
                if l.text_type().profile() == r.text_type().profile() =>
            {
                retained_text_equal(l.retained(), r.retained(), funding)?
            }
            (Value::String(l), Value::String(r)) => {
                funding.bytes(l.as_bytes(), r.as_bytes())?.is_eq()
            }
            (Value::Bytes(l), Value::Bytes(r)) => funding.bytes(l, r)?.is_eq(),
            (Value::JsonObject(l), Value::JsonObject(r)) => funding
                .bytes(l.canonical_text().as_bytes(), r.canonical_text().as_bytes())?
                .is_eq(),
            (Value::Uuid(l), Value::Uuid(r)) => uuid_equal(l, r),
            (Value::Timestamp(l), Value::Timestamp(r)) => l == r,
            // Identity and equality use the `VariantId` only
            // -- the paired rank is ignored here, exactly as it is
            // absent from `ValueType::Enum`'s own admission-checked identity.
            (Value::Enum(l), Value::Enum(r)) => l.variant().equal_funded(r.variant(), funding)?,
            (Value::Reference(l), Value::Reference(r)) => {
                if !l.universe().compare_funded(r.universe(), funding)?.is_eq() {
                    return Err(Failure::Semantic(Stop::Refused(
                        Refusal::ForeignReference {
                            required: l.universe().copy_funded(funding)?,
                            supplied: r.universe().copy_funded(funding)?,
                        },
                    )));
                }
                l.compare_funded(r, funding)?.is_eq()
            }
            (Value::ClockReference(l), Value::ClockReference(r)) => funding
                .bytes(l.text().as_bytes(), r.text().as_bytes())?
                .is_eq(),
            (Value::Option(l), Value::Option(r)) => match (l.payload(), r.payload()) {
                (Some(l), Some(r)) => {
                    funding.push(&mut pending, Pair::Values(l, r, relation))?;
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
                    .compare_funded(r.declaration(), funding)?
                    .is_eq() =>
            {
                false
            }
            (Value::Composite(l), Value::Composite(r)) if l.slots().len() == r.slots().len() => {
                let slots = l.slots().iter().zip(r.slots()).rev();
                for (l, r) in slots {
                    funding.push(&mut pending, Pair::Slots(l, r, relation))?;
                }
                continue;
            }
            (Value::Union(l), Value::Union(r))
                if l.declaration()
                    .compare_funded(r.declaration(), funding)?
                    .is_eq() =>
            {
                if !l.variant().equal_funded(r.variant(), funding)? {
                    false
                } else if l.payload().len() != r.payload().len() {
                    return Err(Failure::Semantic(Stop::Refused(
                        Refusal::CheckedInvariant {
                            cause: CheckedInvariantCause::ValueKindMismatch,
                        },
                    )));
                } else {
                    for (l, r) in l.payload().iter().zip(r.payload()).rev() {
                        funding.push(&mut pending, Pair::Values(l, r, relation))?;
                    }
                    continue;
                }
            }
            (Value::Collection(l), Value::Collection(r)) => {
                let kind = l.collection_type().kind();
                if kind != r.collection_type().kind() {
                    return Err(Failure::Semantic(Stop::Refused(
                        Refusal::CheckedInvariant {
                            cause: CheckedInvariantCause::CollectionKindMismatch,
                        },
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
                        funding.push(&mut pending, Pair::Values(l, r, element_relation))?;
                    }
                    continue;
                }
            }
            (Value::Map(l), Value::Map(r)) => {
                if !l.map_type().equal_funded(r.map_type(), funding)?
                    || l.entries().len() != r.entries().len()
                {
                    false
                } else {
                    let matches =
                        map_entry_matches_funded(l.entries(), r.entries(), relation, funding)?;
                    if let Some(matches) = matches {
                        for (left_key, left_value, right_key, right_value) in
                            matches.into_iter().rev()
                        {
                            funding
                                .push(&mut pending, Pair::MapKeys(left_key, right_key, relation))?;
                            funding.push(
                                &mut pending,
                                Pair::Values(left_value, right_value, relation),
                            )?;
                        }
                        continue;
                    } else {
                        false
                    }
                }
            }
            (Value::Population(_), Value::Population(_)) => {
                return Err(Failure::Semantic(Stop::Refused(
                    Refusal::CheckedInvariant {
                        cause: CheckedInvariantCause::PopulationPair,
                    },
                )));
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
                return Err(Failure::Semantic(Stop::Refused(
                    Refusal::CheckedInvariant {
                        cause: CheckedInvariantCause::ValueKindMismatch,
                    },
                )));
            }
        };
        equal = fold_equal(equal, leaf);
    }
    Ok(PlannedPairs { pairs, equal })
}

#[implements("FR-410-AC-6", "FR-418-AC-2", "FR-418-AC-9")]
fn map_entry_matches_funded<'a, E>(
    left: &'a [(Value, Value)],
    right: &'a [(Value, Value)],
    relation: LeafRelation,
    funding: &mut Funding<'_, E>,
) -> Result<Option<Vec<MapEntryMatch<'a>>>, Failure<E>> {
    let invariant = || {
        Failure::Semantic(Stop::Refused(Refusal::CheckedInvariant {
            cause: CheckedInvariantCause::ValueKindMismatch,
        }))
    };
    let sort = |entries: &[(Value, Value)], funding: &mut Funding<'_, E>| {
        funding.sorted_indices::<Failure<E>>(entries.len(), |l, r, funding| {
            crate::key::compare_membership_keys_funded(&entries[l].0, &entries[r].0, funding)?
                .ok_or_else(invariant)
        })
    };
    let left_order = sort(left, funding)?;
    let right_order = sort(right, funding)?;
    let mut matches = Vec::new();
    for (l, r) in left_order.into_iter().zip(right_order) {
        funding.work(1)?;
        let left_entry = &left[l];
        let right_entry = &right[r];
        let order = match (&left_entry.0, &right_entry.0, relation) {
            (Value::Float(l), Value::Float(r), LeafRelation::Ordinary)
                if l.width() == r.width() =>
            {
                funding.work(1)?;
                Some(if l.numeric_equal(*r) {
                    Ordering::Equal
                } else {
                    l.total_order_key().cmp(&r.total_order_key())
                })
            }
            _ => {
                crate::key::compare_membership_keys_funded(&left_entry.0, &right_entry.0, funding)?
            }
        }
        .ok_or_else(invariant)?;
        if order != Ordering::Equal {
            return Ok(None);
        }
        funding.push(
            &mut matches,
            (&left_entry.0, &left_entry.1, &right_entry.0, &right_entry.1),
        )?;
    }
    Ok(Some(matches))
}

/// A cursor-based equality stopped before completing.
#[doc(hidden)]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EqualityV2Error {
    /// Pre-route cancellation or semantic-size checks stopped execution.
    Preflight(PreflightStop),
    /// A structural-visit admission, or cancellation, stopped execution.
    Admission(AdmissionResult),
    /// The operands are not comparable (a checked invariant or a foreign
    /// reference); visits paid before the refusal stay paid.
    Refused(Refusal),
    /// A checked size or stream ordinal does not fit host counters.
    SizeOverflow,
}

/// Evaluate equality through the caller's cursor and return the relation.
/// See [`planned_equality_with_plan_v2`] for the schedule. No result-retention
/// (R) grant is issued: the owning operator retains the Boolean through its
/// own retention event.
#[doc(hidden)]
#[allow(clippy::result_large_err)]
#[implements("FR-418-AC-2")]
pub fn planned_equality_v2(
    left: &Value,
    right: &Value,
    cursor: &mut Cursor<'_>,
    location: &Location,
    pending_for: impl FnMut(u64) -> EventDescriptor,
) -> Result<bool, EqualityV2Error> {
    planned_equality_with_plan_v2(left, right, cursor, location, pending_for)
        .map(|evaluation| evaluation.equal())
}

/// Evaluate equality through the caller's cursor.
///
/// The root pair belongs to the enclosing span. Every further reached pair
/// (a composite slot, option payload, union payload, collection element or
/// map key or value) is one admitted `StructuralVisit` of one work unit,
/// granted when the pair is reached and before it is compared, at the
/// checked `location`. Leaf comparisons add no work. The walk stops at the
/// first mismatch, and a mismatch decided by shape (different declaration,
/// variant, length or map type) never descends. The first visit carries the
/// equality's size, the smaller operand's occurrence count (S). Map pairs
/// are visited in key order, so equivalent layouts give the same stop. The
/// result is not retained here and no result-retention (R) grant is issued:
/// the owning operator retains the Boolean through its own retention event,
/// so the last slot named by `pending_for` is the settlement slot.
///
/// `pending_for(n)` gives the fixed pending descriptor for stream slot `n`,
/// the slot after the grant now being made; the last call names the slot at
/// which the walk settles. The cursor's pending slot at entry is the first
/// visit's slot.
///
/// The returned plan's pair count is the number of pairs tested, root
/// included; it is smaller than the full plan after a mismatch.
#[doc(hidden)]
#[allow(clippy::result_large_err)]
#[implements("FR-418-AC-2")]
pub fn planned_equality_with_plan_v2(
    left: &Value,
    right: &Value,
    cursor: &mut Cursor<'_>,
    location: &Location,
    pending_for: impl FnMut(u64) -> EventDescriptor,
) -> Result<EqualityEvaluation, EqualityV2Error> {
    let occurrences = left.occ().min(right.occ());
    let occurrences = occurrences.to_u64().ok_or(EqualityV2Error::SizeOverflow)?;
    let walk = walk_gated_v2(
        left,
        right,
        LeafRelation::Ordinary,
        cursor,
        location,
        pending_for,
        Some(alloc::vec![SizeIncrement {
            kind: LimitKind::ValueOccurrences,
            amount: occurrences,
        }]),
    )?;
    Ok(EqualityEvaluation {
        equal: walk.equal,
        plan: EqualityPlan {
            pair_events: Integer::from(walk.pairs),
        },
    })
}

/// Walk two values, granting one structural visit per reached non-root pair.
/// `sizes` ride on the first grant.
#[allow(clippy::result_large_err)]
pub(crate) fn walk_gated_v2(
    left: &Value,
    right: &Value,
    relation: LeafRelation,
    cursor: &mut Cursor<'_>,
    location: &Location,
    mut pending_for: impl FnMut(u64) -> EventDescriptor,
    mut sizes: Option<Vec<SizeIncrement>>,
) -> Result<Walk, EqualityV2Error> {
    let mut gate = || -> Result<(), EqualityV2Error> {
        let ordinal = cursor.pending().stream_ordinal;
        let next_ordinal = ordinal
            .checked_add(1)
            .ok_or(EqualityV2Error::SizeOverflow)?;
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
        grant_visit(cursor, event, next_pending, sizes.take())
    };
    match permitting(|funding| walk_pairs_v2(left, right, relation, funding, &mut gate)) {
        Ok(walk) => Ok(walk),
        Err(WalkStop::Gate(error)) => Err(error),
        Err(WalkStop::Refused(refusal)) => Err(EqualityV2Error::Refused(refusal)),
    }
}

#[allow(clippy::result_large_err)]
pub(crate) fn grant_visit(
    cursor: &mut Cursor<'_>,
    event: EventDescriptor,
    next_pending: EventDescriptor,
    sizes: Option<Vec<SizeIncrement>>,
) -> Result<(), EqualityV2Error> {
    let token = match cursor.preflight(GrantRequest {
        event,
        next_pending,
        work: 1,
        results: 0,
        projection: 0,
        sizes: sizes.unwrap_or_default(),
    }) {
        PreflightOutcome::Ready(token) => token,
        PreflightOutcome::Stopped(stopped) => return Err(EqualityV2Error::Preflight(stopped)),
    };
    match cursor.commit(token) {
        AdmissionResult::Granted(_) => Ok(()),
        stopped => Err(EqualityV2Error::Admission(stopped)),
    }
}

pub(crate) struct Walk {
    pub(crate) pairs: u64,
    pub(crate) equal: bool,
}

enum WalkStop {
    Gate(EqualityV2Error),
    Refused(Refusal),
}

#[cfg(test)]
std::thread_local! {
    /// Pairs compared or expanded on this thread, for visit-order tests.
    static REACHED: core::cell::Cell<u64> = const { core::cell::Cell::new(0) };
}

/// What reaching one pair decided.
enum Reached {
    /// The pair is decided; `true` when its sides are equal.
    Decided(bool),
    /// Its children were pushed for later visits.
    Expanded,
}

fn walk_pairs_v2(
    left: &Value,
    right: &Value,
    relation: LeafRelation,
    funding: &mut Funding<'_, core::convert::Infallible>,
    gate: &mut impl FnMut() -> Result<(), EqualityV2Error>,
) -> Result<Result<Walk, WalkStop>, crate::ValueFundingError<core::convert::Infallible>> {
    let mut pending = Vec::new();
    funding.push(&mut pending, Pair::Values(left, right, relation))?;
    let mut pairs = 0_u64;
    let mut equal = true;
    let mut root = true;
    while let Some(pair) = pending.pop() {
        pairs += 1;
        // The visit is granted before the pair is compared or expanded, so a
        // denied or cancelled visit leaves no comparison or storage behind.
        if !root {
            if let Err(error) = gate() {
                return Ok(Err(WalkStop::Gate(error)));
            }
        }
        root = false;
        let reached = match reach_pair_v2(pair, &mut pending, funding) {
            Ok(reached) => Ok(reached),
            Err(Failure::Funding(error)) => return Err(error),
            Err(Failure::Semantic(Stop::Refused(refusal))) => Err(refusal),
            Err(Failure::Semantic(_)) => unreachable!("pair reaching has no semantic meter"),
        };
        match reached {
            Ok(Reached::Decided(true)) | Ok(Reached::Expanded) => {}
            Ok(Reached::Decided(false)) => {
                equal = false;
                break;
            }
            Err(refusal) => return Ok(Err(WalkStop::Refused(refusal))),
        }
    }
    Ok(Ok(Walk { pairs, equal }))
}

fn reach_pair_v2<'a>(
    pair: Pair<'a>,
    pending: &mut Vec<Pair<'a>>,
    funding: &mut Funding<'_, core::convert::Infallible>,
) -> Result<Reached, Failure<core::convert::Infallible>> {
    #[cfg(test)]
    REACHED.with(|count| count.set(count.get() + 1));
    let (left, right, relation) = match pair {
        Pair::Slots(FieldValue::Present(left), FieldValue::Present(right), relation) => {
            (left, right, relation)
        }
        Pair::Slots(FieldValue::Absent, FieldValue::Absent, _)
        | Pair::Slots(FieldValue::Null, FieldValue::Null, _) => return Ok(Reached::Decided(true)),
        Pair::Slots(_, _, _) => return Ok(Reached::Decided(false)),
        Pair::Values(left, right, relation) | Pair::MapKeys(left, right, relation) => {
            (left, right, relation)
        }
    };
    let invariant = |cause| Failure::Semantic(Stop::Refused(Refusal::CheckedInvariant { cause }));
    let leaf = match (left, right) {
        (Value::Float(l), Value::Float(r)) if l.width() == r.width() => match relation {
            LeafRelation::Ordinary => l.numeric_equal(*r),
            LeafRelation::Membership => l.bits() == r.bits(),
        },
        (Value::Boolean(l), Value::Boolean(r)) => l == r,
        (Value::Integer(l), Value::Integer(r)) => integer_equal(l, r, funding)?,
        (Value::Rational(l), Value::Rational(r)) => l.equal_funded(r, funding)?,
        (Value::Decimal(l), Value::Decimal(r)) => l.numerically_equal_funded(r, funding)?,
        (Value::Quantity(l), Value::Quantity(r)) if l.unit().equal_funded(r.unit(), funding)? => {
            l.magnitude().equal_funded(r.magnitude(), funding)?
        }
        (Value::Text(l), Value::Text(r)) if l.text_type().profile() == r.text_type().profile() => {
            retained_text_equal(l.retained(), r.retained(), funding)?
        }
        (Value::String(l), Value::String(r)) => funding.bytes(l.as_bytes(), r.as_bytes())?.is_eq(),
        (Value::Bytes(l), Value::Bytes(r)) => funding.bytes(l, r)?.is_eq(),
        (Value::JsonObject(l), Value::JsonObject(r)) => funding
            .bytes(l.canonical_text().as_bytes(), r.canonical_text().as_bytes())?
            .is_eq(),
        (Value::Uuid(l), Value::Uuid(r)) => uuid_equal(l, r),
        (Value::Timestamp(l), Value::Timestamp(r)) => l == r,
        (Value::Enum(l), Value::Enum(r)) => l.variant().equal_funded(r.variant(), funding)?,
        (Value::Reference(l), Value::Reference(r)) => {
            if !l.universe().compare_funded(r.universe(), funding)?.is_eq() {
                return Err(Failure::Semantic(Stop::Refused(
                    Refusal::ForeignReference {
                        required: l.universe().copy_funded(funding)?,
                        supplied: r.universe().copy_funded(funding)?,
                    },
                )));
            }
            l.compare_funded(r, funding)?.is_eq()
        }
        (Value::ClockReference(l), Value::ClockReference(r)) => funding
            .bytes(l.text().as_bytes(), r.text().as_bytes())?
            .is_eq(),
        (Value::Option(l), Value::Option(r)) => match (l.payload(), r.payload()) {
            (Some(l), Some(r)) => {
                funding.push(pending, Pair::Values(l, r, relation))?;
                return Ok(Reached::Expanded);
            }
            (l, r) => l.is_some() == r.is_some(),
        },
        (Value::Composite(l), Value::Composite(r))
            if !l
                .declaration()
                .compare_funded(r.declaration(), funding)?
                .is_eq() =>
        {
            false
        }
        (Value::Composite(l), Value::Composite(r)) if l.slots().len() == r.slots().len() => {
            for (l, r) in l.slots().iter().zip(r.slots()).rev() {
                funding.push(pending, Pair::Slots(l, r, relation))?;
            }
            return Ok(Reached::Expanded);
        }
        (Value::Union(l), Value::Union(r))
            if l.declaration()
                .compare_funded(r.declaration(), funding)?
                .is_eq() =>
        {
            if !l.variant().equal_funded(r.variant(), funding)? {
                false
            } else if l.payload().len() != r.payload().len() {
                return Err(invariant(CheckedInvariantCause::ValueKindMismatch));
            } else {
                for (l, r) in l.payload().iter().zip(r.payload()).rev() {
                    funding.push(pending, Pair::Values(l, r, relation))?;
                }
                return Ok(Reached::Expanded);
            }
        }
        (Value::Collection(l), Value::Collection(r)) => {
            let kind = l.collection_type().kind();
            if kind != r.collection_type().kind() {
                return Err(invariant(CheckedInvariantCause::CollectionKindMismatch));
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
                for (l, r) in l.iter().zip(r).rev() {
                    funding.push(pending, Pair::Values(l, r, element_relation))?;
                }
                return Ok(Reached::Expanded);
            }
        }
        (Value::Map(l), Value::Map(r)) => {
            if !l.map_type().equal_funded(r.map_type(), funding)?
                || l.entries().len() != r.entries().len()
            {
                false
            } else if let Some(matches) =
                map_entry_matches_funded(l.entries(), r.entries(), relation, funding)?
            {
                // Keys are reached before their values.
                for (left_key, left_value, right_key, right_value) in matches.into_iter().rev() {
                    funding.push(pending, Pair::Values(left_value, right_value, relation))?;
                    funding.push(pending, Pair::MapKeys(left_key, right_key, relation))?;
                }
                return Ok(Reached::Expanded);
            } else {
                false
            }
        }
        (Value::Population(_), Value::Population(_)) => {
            return Err(invariant(CheckedInvariantCause::PopulationPair));
        }
        _ => return Err(invariant(CheckedInvariantCause::ValueKindMismatch)),
    };
    Ok(Reached::Decided(leaf))
}

#[cfg(test)]
mod tests {
    use alloc::borrow::ToOwned;

    #[cfg(feature = "test-support")]
    use alloc::vec::Vec;
    use core::num::NonZeroU64;
    use ix_trace_rs::trace;

    use super::*;
    use crate::accounting::{InjectedDenial, ScalarLimits};
    use crate::collection::{
        form, from_admitted, from_admitted_map, CardinalityBound, CollectionKind, CollectionType,
        MapType,
    };
    use crate::key::compare_keys;
    use crate::value::ValueType;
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
                            Value::String((*key).to_owned()),
                            Value::Integer((*value).into()),
                        )
                    })
                    .collect(),
            )
            .expect("unique map keys")
        };
        let first = make_map(&[("b", 2), ("a", 1)]);
        let empty = from_admitted_map(map_type.clone(), Vec::new()).expect("empty map");
        let reordered = make_map(&[("a", 1), ("b", 2)]);
        let changed = make_map(&[("a", 1), ("b", 3)]);
        let changed_keys = make_map(&[("a", 1), ("c", 2)]);
        let changed_count = make_map(&[("a", 1)]);

        assert_eq!(
            plan_equality(&first, &reordered).unwrap().pair_events(),
            &Integer::from(5_i64)
        );
        assert!(plan_pairs(&first, &reordered).unwrap().equal);
        assert!(!plan_pairs(&first, &changed).unwrap().equal);
        assert!(!plan_pairs(&first, &changed_keys).unwrap().equal);
        assert!(!plan_pairs(&first, &changed_count).unwrap().equal);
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
                        Value::String((*key).to_owned()),
                        Value::Integer((*value).into()),
                    )
                })
                .collect(),
        )
        .unwrap();
        assert!(!plan_pairs(&first, &bounded).unwrap().equal);
        assert!(ValueType::map(map_type.clone()).admits(&first));
        assert!(!ValueType::map(
            MapType::new(ValueType::String, ValueType::Boolean, None).unwrap()
        )
        .admits(&first));
        let Value::Map(empty) = empty else {
            panic!("empty map constructor returns Value::Map");
        };
        assert_eq!(empty.map_type(), &map_type);
        assert!(empty.entries().is_empty());
        let Value::Map(first_map) = first else {
            panic!("map constructor returns Value::Map");
        };
        assert_eq!(first_map.entries().len(), 2);
        assert!(matches!(&first_map.entries()[0].0, Value::String(key) if key == "b"));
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
                    Value::String("same".to_owned()),
                    Value::Integer(1_i64.into()),
                ),
                (
                    Value::String("other".to_owned()),
                    Value::Integer(2_i64.into()),
                ),
                (
                    Value::String("same".to_owned()),
                    Value::Integer(3_i64.into()),
                ),
            ],
        )
        .expect_err("duplicate map key must be rejected");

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
                        Value::String((*key).to_owned()),
                        Value::Integer((*value).into()),
                    )
                })
                .collect(),
        )
        .expect_err("report the smallest source index with an earlier equal key");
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
        )
        .expect_err("same NaN membership key must be refused");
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
        let left_map = from_admitted_map(map_type.clone(), left).unwrap();
        let right_map = from_admitted_map(map_type, right).unwrap();
        let (plan, comparisons) =
            crate::key::observe_key_comparisons(|| plan_pairs(&left_map, &right_map));
        assert!(plan.unwrap().equal);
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
                (Value::String("a".to_owned()), Value::Integer(1_i64.into())),
                (Value::Integer(7_i64.into()), Value::Integer(2_i64.into())),
            ],
        )
        .expect_err("Integer is not admitted by String key type");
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
        let declared = ValueType::map(bounded_type.clone());
        let one = from_admitted_map(
            bounded_type.clone(),
            vec![(Value::String("a".to_owned()), Value::Integer(1_i64.into()))],
        )
        .unwrap();
        assert!(declared.admits(&one));

        let two = from_admitted_map(
            bounded_type.clone(),
            ["a", "b"]
                .into_iter()
                .enumerate()
                .map(|(index, key)| {
                    (
                        Value::String(key.to_owned()),
                        Value::Integer((index as i64).into()),
                    )
                })
                .collect(),
        )
        .unwrap();
        assert!(!declared.admits(&two));

        let unbounded = from_admitted_map(
            MapType::new(ValueType::String, ValueType::Integer, None).unwrap(),
            vec![(Value::String("a".to_owned()), Value::Integer(1_i64.into()))],
        )
        .unwrap();
        assert!(!declared.admits(&unbounded));

        let wrong_values = from_admitted_map(
            bounded_type.clone(),
            vec![(Value::String("a".to_owned()), Value::Boolean(true))],
        )
        .unwrap();
        assert!(!declared.admits(&wrong_values));

        let sequence = from_admitted(
            CollectionType::new(CollectionKind::Sequence, ValueType::Integer, None),
            vec![Value::Integer(1_i64.into())],
        );
        assert!(!declared.admits(&sequence));
        let wrong_map_type = from_admitted_map(
            MapType::new(
                ValueType::String,
                ValueType::Boolean,
                Some(CardinalityBound::at_most(1)),
            )
            .unwrap(),
            vec![(Value::String("a".to_owned()), Value::Boolean(true))],
        )
        .unwrap();
        assert!(!declared.admits(&wrong_map_type));
        let map = from_admitted_map(
            bounded_type,
            vec![(Value::String("a".to_owned()), Value::Integer(1_i64.into()))],
        )
        .unwrap();
        for kind in CollectionKind::ALL {
            assert!(
                !ValueType::collection(CollectionType::new(kind, ValueType::Integer, None,))
                    .admits(&map)
            );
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
                            Value::String((*key).to_owned()),
                            Value::Integer((*value).into()),
                        )
                    })
                    .collect(),
            )
            .unwrap()
        };
        let first = make_inner(&[("b", 2), ("a", 1)]);
        let reordered = make_inner(&[("a", 1), ("b", 2)]);
        let smaller = make_inner(&[("a", 0)]);
        let set_type = CollectionType::new(
            CollectionKind::Set,
            ValueType::map(inner_type.clone()),
            None,
        );
        let set = form(
            &set_type,
            vec![first.clone(), reordered, smaller],
            &mut generous_meter(),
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
                if key == "a" && value == &Integer::zero()
        ));

        let outer_type =
            MapType::new(ValueType::String, ValueType::map(inner_type.clone()), None).unwrap();
        let outer_left = from_admitted_map(
            outer_type.clone(),
            vec![(Value::String("nested".to_owned()), first)],
        )
        .unwrap();
        let outer_right = from_admitted_map(
            outer_type,
            vec![(
                Value::String("nested".to_owned()),
                make_inner(&[("a", 1), ("b", 2)]),
            )],
        )
        .unwrap();
        assert!(plan_pairs(&outer_left, &outer_right).unwrap().equal);
        assert_eq!(
            compare_keys(&outer_left, &outer_right),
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
            )
            .unwrap()
        };
        let negative_zero = map_for(0x8000_0000_0000_0000);
        let positive_zero = map_for(0);

        assert!(plan_pairs(&negative_zero, &positive_zero).unwrap().equal);
        assert_ne!(
            compare_keys(&negative_zero, &positive_zero),
            Some(Ordering::Equal)
        );

        let set_type = CollectionType::new(CollectionKind::Set, ValueType::map(map_type), None);
        let set = form(
            &set_type,
            vec![negative_zero, positive_zero],
            &mut generous_meter(),
        )
        .completed()
        .expect("map membership keys distinguish signed zeros");
        let Value::Collection(set) = set else {
            panic!("form returns a collection");
        };
        assert_eq!(set.elements().len(), 2);
    }

    fn generous_limits() -> ScalarLimits {
        ScalarLimits {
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
        }
    }

    fn generous_meter() -> Meter {
        Meter::new(generous_limits())
    }

    fn e21_list_shape_operands(first_head_unequal: bool) -> (Value, Value) {
        let declaration = crate::node::NodeKey::fixture(42);
        let list = |heads: [i64; 8]| {
            heads
                .into_iter()
                .rev()
                .fold(None, |tail: Option<Value>, head| {
                    let tail = tail.map_or(FieldValue::Absent, FieldValue::Present);
                    Some(crate::value::from_admitted_slots(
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

    /// `plan_equality` reports the exact pair count of two equal
    /// integers without charging.
    #[test]
    fn plan_equality_reports_pairs_without_charge() {
        let left = Value::Integer(Integer::one());
        let right = Value::Integer(Integer::one());
        let plan = plan_equality(&left, &right).unwrap();
        assert_eq!(plan.pair_events(), &Integer::one());
    }

    /// Structural equality uses IEEE numeric equality at float leaves: NaN is
    /// unequal to itself, while signed zero compares equal.
    #[trace("TC-194", "FR-149-AC-25")]
    #[test]
    fn float_leaves_use_ieee_numeric_equality() {
        use crate::ieee::IeeeValue;

        let equal = |left, right| {
            plan_equality(&Value::Float(left), &Value::Float(right))
                .expect("same-width float equality has a plan")
                .pair_events()
                == &Integer::one()
                && {
                    let mut meter = generous_meter();
                    planned_equality(&Value::Float(left), &Value::Float(right), &mut meter)
                        .completed()
                        .expect("meter admits one pair")
                }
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
            )
            .expect("the completed values fit their bounds")
            .completed()
            .expect("the collection is admitted")
        };
        let equal = |left: &Value, right: &Value| {
            let mut meter = generous_meter();
            planned_equality(left, right, &mut meter)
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
        let composed = Value::String("é".to_owned());
        let decomposed = Value::String("e\u{301}".to_owned());
        let equal_copy = Value::String("e\u{301}".to_owned());
        let compare = |left: &Value, right: &Value| {
            let mut meter = generous_meter();
            planned_equality(left, right, &mut meter)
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
                    &crate::text::TextPayload::from_utf8(source.as_bytes()).expect("UTF-8"),
                    &text_type,
                    &mut meter,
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
        let empty = Value::Bytes(Vec::new());
        let zero = Value::Bytes(vec![0x00]);
        let bytes = Value::Bytes(vec![0x00, 0xff]);
        let equal = Value::Bytes(vec![0x00, 0xff]);
        let changed = Value::Bytes(vec![0x00, 0xfe]);
        let extended = Value::Bytes(vec![0x00, 0xff, 0x00]);
        let compare = |left: &Value, right: &Value| {
            let mut meter = generous_meter();
            planned_equality(left, right, &mut meter)
                .completed()
                .expect("admitted same-kind values compare")
        };

        assert!(compare(&bytes, &equal));
        assert!(!compare(&bytes, &changed));
        assert!(!compare(&bytes, &extended));
        assert!(!compare(&empty, &zero));
        assert_eq!(
            plan_equality(&bytes, &equal).unwrap().pair_events(),
            &Integer::one()
        );
        assert!(matches!(
            plan_equality(
                &bytes,
                &Value::JsonObject(JsonObject::from_json_text("[]").unwrap())
            ),
            Err(Refusal::CheckedInvariant {
                cause: CheckedInvariantCause::ValueKindMismatch
            })
        ));
    }

    /// FR-149-AC-23: JsonObject equality follows its canonical JCS payload.
    #[trace("FSpec-FR-149-AC-23", "FSpec-FR-149-AC-24")]
    #[test]
    #[cfg(feature = "json-object")]
    fn native_json_object_equality_compares_canonical_payloads() {
        let json = |text| Value::JsonObject(JsonObject::from_json_text(text).unwrap());
        let object = json("{\"a\":1,\"b\":[true,null]}");
        let same = json("{\"a\":1,\"b\":[true,null]}");
        let reversed_array = json("{\"a\":1,\"b\":[null,true]}");
        let changed = json("{\"a\":2,\"b\":[true,null]}");
        let missing_member = json("{\"a\":1}");
        let extra_member = json("{\"a\":1,\"b\":[true,null],\"c\":{}}");
        let empty = json("{}");
        let empty_copy = json("{}");
        let compare = |left: &Value, right: &Value| {
            let mut meter = generous_meter();
            planned_equality(left, right, &mut meter)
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
            JsonObject::from_json_text("not JSON"),
            Err(JsonObjectError::InvalidJson)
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
        assert_eq!(
            plan_equality(&object, &same).unwrap().pair_events(),
            &Integer::one()
        );
        assert!(matches!(
            plan_equality(&object, &Value::Bytes(vec![])),
            Err(Refusal::CheckedInvariant {
                cause: CheckedInvariantCause::ValueKindMismatch
            })
        ));
    }

    /// `planned_equality` completes true for two equal integers
    /// under a generous meter, and a meter with no `value_occurrences` left
    /// cannot admit `equality.plan-form`, so the identical comparison
    /// returns `Outcome::Incomplete` instead.
    #[test]
    fn planned_equality_charges_and_a_tight_meter_is_incomplete() {
        let left = Value::Integer(Integer::one());
        let right = Value::Integer(Integer::one());

        let mut generous = generous_meter();
        let outcome = planned_equality(&left, &right, &mut generous);
        assert!(outcome.completed().expect("charges available"));

        let mut tight = Meter::new(ScalarLimits {
            value_occurrences: 0,
            ..generous_limits()
        });
        let outcome = planned_equality(&left, &right, &mut tight);
        assert!(matches!(outcome, Outcome::Incomplete(_)));
    }

    #[trace("TC-932", "FR-375-AC-9")]
    #[test]
    fn kernel_result_bearing_evaluation_returns_relation_plan_and_charge_order() {
        for (first_head_unequal, expected) in [(false, true), (true, false)] {
            let (left, right) = e21_list_shape_operands(first_head_unequal);
            assert_eq!(left.occ(), Integer::from(16_u64));
            assert_eq!(right.occ(), Integer::from(16_u64));
            let plan = plan_equality(&left, &right).unwrap();
            assert_eq!(plan.pair_events(), &Integer::from(17_u64));

            let mut meter = generous_meter();
            let Outcome::Completed(result) = planned_equality_with_plan(&left, &right, &mut meter)
            else {
                panic!("equality schedule should complete with generous limits");
            };
            assert_eq!(result.equal(), expected);
            assert_eq!(result.plan().pair_events(), &Integer::from(17_u64));
            assert_eq!(meter.admission_count(), 20);
            assert_eq!(meter.consumed(LimitKind::WorkUnits), 51);
            assert_eq!(meter.consumed(LimitKind::ResultUnits), 1);
            assert_eq!(meter.consumed(LimitKind::ValueOccurrences), 17);
            #[cfg(feature = "test-support")]
            {
                let mut expected_points =
                    vec![ChargePoint::EqualityPlanForm, ChargePoint::EqualityPlan];
                expected_points.extend([ChargePoint::EqualityPair; 17]);
                expected_points.push(ChargePoint::EqualityResultRetain);
                let actual_points: Vec<_> = meter
                    .admitted_charges()
                    .iter()
                    .map(|charge| charge.point)
                    .collect();
                assert_eq!(actual_points, expected_points);
            }

            // The production meter has no log. Denying result retention
            // exposes the admitted prefix through its public counters: both
            // setup charges and all 17 pair charges must precede the denial.
            let denial = InjectedDenial {
                point: ChargePoint::EqualityResultRetain,
                occurrence: NonZeroU64::new(1).unwrap(),
            };
            let mut stopped_meter = Meter::new(generous_limits()).with_injected_denial(denial);
            let stopped = planned_equality_with_plan(&left, &right, &mut stopped_meter);
            assert!(matches!(stopped, Outcome::Incomplete(ref incomplete)
                if incomplete.charge_point == ChargePoint::EqualityResultRetain));
            assert_eq!(stopped_meter.admission_count(), 19);
            assert_eq!(stopped_meter.consumed(LimitKind::WorkUnits), 50);
            assert_eq!(stopped_meter.consumed(LimitKind::ResultUnits), 0);
        }
    }

    /// A slot pair that is absent, null or mismatched is one pair event, as
    /// are the root pair and each present slot pair (FR-376-AC-4).
    #[trace("TC-924", "FR-376-AC-4")]
    #[test]
    fn absent_null_and_mismatched_slot_pairs_count_one_pair_each() {
        let declaration = crate::node::NodeKey::fixture(43);
        let one = || FieldValue::Present(Value::Integer(Integer::one()));
        let pair_events = |left: FieldValue, right: FieldValue| {
            let node = |tail: FieldValue| {
                crate::value::from_admitted_slots(
                    declaration.clone(),
                    vec![one(), tail].into_boxed_slice(),
                )
            };
            let plan = plan_equality(&node(left), &node(right)).unwrap();
            plan.pair_events().clone()
        };
        let three = Integer::from(3_u64);
        for (left, right) in [
            (FieldValue::Absent, FieldValue::Absent),
            (FieldValue::Null, FieldValue::Null),
            (one(), FieldValue::Absent),
            (FieldValue::Absent, FieldValue::Null),
        ] {
            assert_eq!(pair_events(left, right), three);
        }
    }

    #[test]
    fn plan_reservation_refusals_are_atomic_before_pair_charges() {
        let (left, right) = e21_list_shape_operands(true);
        for (limits, expected_kind, expected_limit, expected_next) in [
            (
                ScalarLimits {
                    work_units: 50,
                    ..generous_limits()
                },
                LimitKind::WorkUnits,
                50,
                19_u64,
            ),
            (
                ScalarLimits {
                    result_units: 0,
                    projection_bytes: 0,
                    ..generous_limits()
                },
                LimitKind::ResultUnits,
                0,
                1_u64,
            ),
        ] {
            let mut meter = Meter::new(limits);
            let outcome = planned_equality_with_plan(&left, &right, &mut meter);
            assert!(matches!(outcome, Outcome::Incomplete(ref incomplete)
                if incomplete.limit_kind == expected_kind
                    && incomplete.limit == expected_limit
                    && incomplete.consumed == if expected_kind == LimitKind::WorkUnits { 32 } else { 0 }
                    && incomplete.next_charge == Integer::from(expected_next)
                    && incomplete.charge_point == ChargePoint::EqualityPlan));
            assert_eq!(meter.admission_count(), 1);
            assert_eq!(meter.consumed(LimitKind::WorkUnits), 32);
            assert_eq!(meter.consumed(LimitKind::ResultUnits), 0);
            assert_eq!(meter.consumed(LimitKind::ValueOccurrences), 16);
        }
    }

    #[cfg(feature = "test-support")]
    #[trace("TC-932", "FR-375-AC-10")]
    #[test]
    fn pair_and_result_refusals_stop_at_the_first_denied_charge() {
        let (left, right) = e21_list_shape_operands(true);
        let pair_denial = InjectedDenial {
            point: ChargePoint::EqualityPair,
            occurrence: NonZeroU64::new(17).unwrap(),
        };
        let mut pair_meter = Meter::new(generous_limits()).with_injected_denial(pair_denial);
        let pair_outcome = planned_equality_with_plan(&left, &right, &mut pair_meter);
        assert!(matches!(pair_outcome, Outcome::Incomplete(ref incomplete)
            if incomplete.charge_point == ChargePoint::EqualityPair));
        assert_eq!(pair_meter.admission_count(), 18);
        assert_eq!(pair_meter.consumed(LimitKind::WorkUnits), 49);
        assert_eq!(pair_meter.consumed(LimitKind::ResultUnits), 0);
        let pair_points: Vec<_> = pair_meter
            .admitted_charges()
            .iter()
            .map(|charge| charge.point)
            .collect();
        let mut expected_pair_prefix =
            vec![ChargePoint::EqualityPlanForm, ChargePoint::EqualityPlan];
        expected_pair_prefix.extend([ChargePoint::EqualityPair; 16]);
        assert_eq!(pair_points, expected_pair_prefix);

        let retain_denial = InjectedDenial {
            point: ChargePoint::EqualityResultRetain,
            occurrence: NonZeroU64::new(1).unwrap(),
        };
        let mut retain_meter = Meter::new(generous_limits()).with_injected_denial(retain_denial);
        let retain_outcome = planned_equality_with_plan(&left, &right, &mut retain_meter);
        assert!(matches!(retain_outcome, Outcome::Incomplete(ref incomplete)
            if incomplete.charge_point == ChargePoint::EqualityResultRetain));
        assert_eq!(retain_meter.admission_count(), 19);
        assert_eq!(retain_meter.consumed(LimitKind::WorkUnits), 50);
        assert_eq!(retain_meter.consumed(LimitKind::ResultUnits), 0);
        let retain_points: Vec<_> = retain_meter
            .admitted_charges()
            .iter()
            .map(|charge| charge.point)
            .collect();
        let mut expected_retain_prefix = expected_pair_prefix;
        expected_retain_prefix.push(ChargePoint::EqualityPair);
        assert_eq!(retain_points, expected_retain_prefix);
    }

    /// two equal integers plan one pair and compare equal.
    #[test]
    fn equal_integers_plan_one_equal_pair() {
        let left = Value::Integer(Integer::one());
        let right = Value::Integer(Integer::one());
        let plan = plan_pairs(&left, &right).unwrap();
        assert_eq!(plan.pairs, Integer::one());
        assert!(plan.equal);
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
            planned_equality(&left, &right, &mut Meter::new(generous_limits())),
            Outcome::Refused(Refusal::CheckedInvariant {
                cause: CheckedInvariantCause::PopulationPair,
            })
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
            assert_eq!(plan_equality(&left, &right), Err(expected.clone()));
            assert_eq!(
                planned_equality(&left, &right, &mut Meter::new(generous_limits())),
                Outcome::Refused(expected)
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
        assert_eq!(
            refusal,
            Refusal::ForeignReference {
                required: left_universe,
                supplied: right_universe,
            }
        );
    }
}

#[cfg(test)]
mod v2_tests {
    use alloc::borrow::ToOwned;
    use ix_trace_rs::trace;

    use super::*;
    use crate::accounting::ScalarLimits;
    use crate::accounting_v2::{Counter, DeniedCounter, PreflightStop, SelectedAccount};
    use crate::collection::{
        from_admitted, from_admitted_map, CollectionKind, CollectionType, MapType,
    };
    use crate::value::ValueType;
    use crate::{NodeKey, Origin, PathSegment, Role};

    fn location() -> Location {
        Location::new(
            NodeKey::new("test", alloc::vec![PathSegment::Text("1".to_owned())], 0).unwrap(),
            Origin::new(Role::from("equality"), 0),
        )
    }

    fn descriptor(ordinal: u64) -> EventDescriptor {
        EventDescriptor {
            kind: EventKind::StructuralVisit,
            stream_ordinal: ordinal,
            phase_block: None,
            locus: EventLocus::Checked(location()),
        }
    }

    fn account(work: u64, occurrences: u64) -> SelectedAccount {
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
                result_units: u64::MAX,
                projection_bytes: u64::MAX,
            },
            descriptor(0),
        )
        .expect("valid first event")
    }

    fn int(value: i64) -> Value {
        Value::Integer(value.into())
    }

    fn seq(items: Vec<Value>) -> Value {
        from_admitted(
            CollectionType::new(CollectionKind::Sequence, ValueType::Integer, None),
            items,
        )
    }

    fn nested(rows: &[&[i64]]) -> Value {
        seq(rows
            .iter()
            .map(|row| seq(row.iter().map(|n| int(*n)).collect()))
            .collect())
    }

    fn map(entries: &[(&str, i64)]) -> Value {
        from_admitted_map(
            MapType::new(ValueType::String, ValueType::Integer, None).unwrap(),
            entries
                .iter()
                .map(|(key, value)| (Value::String((*key).to_owned()), int(*value)))
                .collect(),
        )
        .expect("unique keys")
    }

    fn run(
        account: &mut SelectedAccount,
        left: &Value,
        right: &Value,
    ) -> Result<EqualityEvaluation, EqualityV2Error> {
        planned_equality_with_plan_v2(left, right, &mut account.cursor(), &location(), descriptor)
    }

    fn work(account: &mut SelectedAccount) -> u64 {
        account
            .cursor()
            .snapshot()
            .consumed(LimitKind::WorkUnits)
            .unwrap()
    }

    fn evaluation(result: Result<EqualityEvaluation, EqualityV2Error>) -> (bool, Integer) {
        let evaluation = result.expect("admitted");
        (evaluation.equal(), evaluation.plan().pair_events().clone())
    }

    /// Nested equal values pay one visit per reached child pair; the root,
    /// the leaf comparisons and the result add no work.
    #[trace("FR-418-AC-2")]
    #[test]
    fn nested_equal_values_pay_one_visit_per_child_pair() {
        let value = nested(&[&[1, 2], &[3]]);
        let mut account = account(5, u64::MAX);
        let (equal, pairs) = evaluation(run(&mut account, &value, &value.clone()));
        assert!(equal);
        assert_eq!(pairs, Integer::from(6_i64));
        assert_eq!(work(&mut account), 5);
        assert_eq!(account.cursor().pending().stream_ordinal, 5);
        assert_eq!(
            account.cursor().snapshot().consumed(LimitKind::ResultUnits),
            Some(0)
        );
    }

    /// The walk stops at the first mismatch in traversal order.
    #[trace("FR-418-AC-2")]
    #[test]
    fn first_mismatch_stops_the_walk() {
        let left = nested(&[&[1, 2], &[3]]);
        let right = nested(&[&[1, 9], &[3]]);
        let mut account = account(3, u64::MAX);
        let (equal, pairs) = evaluation(run(&mut account, &left, &right));
        assert!(!equal);
        assert_eq!(pairs, Integer::from(4_i64));
        assert_eq!(work(&mut account), 3);
    }

    /// A mismatch decided by collection shape descends nowhere.
    #[trace("FR-418-AC-2")]
    #[test]
    fn length_mismatch_is_decided_without_visits() {
        let mut account = account(0, u64::MAX);
        let (equal, pairs) = evaluation(run(&mut account, &seq(vec![int(1)]), &seq(vec![])));
        assert!(!equal);
        assert_eq!(pairs, Integer::from(1_i64));
        assert_eq!(work(&mut account), 0);
        assert_eq!(account.cursor().pending().stream_ordinal, 0);
    }

    /// A shared sub-structure is visited at every occurrence.
    #[trace("FR-418-AC-2")]
    #[test]
    fn shared_structure_is_paid_per_occurrence() {
        let shared = seq(vec![int(1), int(2)]);
        let value = seq(vec![shared.clone(), shared]);
        let mut account = account(6, u64::MAX);
        let (equal, _) = evaluation(run(&mut account, &value, &value.clone()));
        assert!(equal);
        assert_eq!(work(&mut account), 6);
    }

    /// One unit short of the visit schedule denies the first unpaid visit and
    /// keeps the prefix paid.
    #[trace("FR-418-AC-2")]
    #[test]
    fn one_short_visit_denies_and_keeps_prior_spend() {
        let value = nested(&[&[1, 2], &[3]]);
        let mut account = account(4, u64::MAX);
        let denied = run(&mut account, &value, &value.clone()).unwrap_err();
        let EqualityV2Error::Admission(AdmissionResult::Denied(record)) = denied else {
            panic!("expected a work denial");
        };
        assert_eq!(
            record.denied,
            DeniedCounter {
                counter: Counter::Work,
                limit: 4,
                consumed: 4,
                next: 1,
            }
        );
        assert_eq!(record.event.stream_ordinal, 4);
        assert_eq!(record.event.kind, EventKind::StructuralVisit);
        assert_eq!(work(&mut account), 4);
        assert_eq!(account.cursor().pending().stream_ordinal, 4);
    }

    /// The smaller operand's occurrence count is the size gate and is checked
    /// with the first visit, before any work is paid.
    #[trace("FR-418-AC-2")]
    #[test]
    fn occurrence_size_denies_before_work() {
        let value = nested(&[&[1, 2], &[3]]);
        let occurrences = value.occ().to_u64().unwrap();
        let mut account = account(10, occurrences - 1);
        let denied = run(&mut account, &value, &value.clone()).unwrap_err();
        assert!(matches!(
            denied,
            EqualityV2Error::Preflight(PreflightStop::Denied(_))
        ));
        assert_eq!(work(&mut account), 0);

        let mut exact = self::account(10, occurrences);
        assert!(evaluation(run(&mut exact, &value, &value.clone())).0);
    }

    /// Operands that differ only in physical entry order stop at the same
    /// logical event.
    #[trace("FR-410-AC-1", "FR-418-AC-2")]
    #[test]
    fn equivalent_map_layouts_stop_at_the_same_event() {
        let one = map(&[("a", 1), ("b", 2), ("c", 3)]);
        let one_shuffled = map(&[("c", 3), ("a", 1), ("b", 2)]);
        let other = map(&[("a", 1), ("b", 9), ("c", 3)]);
        let other_shuffled = map(&[("b", 9), ("c", 3), ("a", 1)]);
        let mut first = account(u64::MAX, u64::MAX);
        let mut second = self::account(u64::MAX, u64::MAX);
        let (equal_first, pairs_first) = evaluation(run(&mut first, &one, &other));
        let (equal_second, pairs_second) =
            evaluation(run(&mut second, &one_shuffled, &other_shuffled));
        assert!(!equal_first && !equal_second);
        assert_eq!(pairs_first, pairs_second);
        assert_eq!(first.cursor().snapshot(), second.cursor().snapshot());
        // a-key, a-value, b-key, b-value (mismatch): four visits.
        assert_eq!(work(&mut first), 4);
    }

    /// Kind-mismatched operands refuse when reached, after the visit that
    /// reaches them.
    #[trace("FR-418-AC-2")]
    #[test]
    fn checked_invariant_refuses_after_its_visit() {
        let left = seq(vec![int(1)]);
        let right = seq(vec![Value::Boolean(true)]);
        let mut account = account(1, u64::MAX);
        let refused = run(&mut account, &left, &right).unwrap_err();
        assert_eq!(
            refused,
            EqualityV2Error::Refused(Refusal::CheckedInvariant {
                cause: CheckedInvariantCause::ValueKindMismatch
            })
        );
        assert_eq!(work(&mut account), 1);
    }

    /// The pending descriptor of each next slot comes from the callback.
    #[trace("FR-418-AC-2")]
    #[test]
    fn pending_descriptors_come_from_the_callback() {
        let value = nested(&[&[1]]);
        let mut account = account(2, u64::MAX);
        let mut asked = Vec::new();
        planned_equality_v2(
            &value,
            &value.clone(),
            &mut account.cursor(),
            &location(),
            |ordinal| {
                asked.push(ordinal);
                EventDescriptor {
                    locus: EventLocus::Settlement(location()),
                    ..descriptor(ordinal)
                }
            },
        )
        .expect("admitted");
        assert_eq!(asked, [1, 2]);
        assert_eq!(
            account.cursor().pending().locus,
            EventLocus::Settlement(location())
        );
    }
}

#[cfg(test)]
mod v2_order_tests {
    use alloc::borrow::ToOwned;
    use ix_trace_rs::trace;

    use super::*;
    use crate::accounting::ScalarLimits;
    use crate::accounting_v2::{EventLocus, SelectedAccount};
    use crate::collection::{from_admitted, CollectionKind, CollectionType};
    use crate::value::ValueType;
    use crate::{NodeKey, Origin, PathSegment, Role};

    fn location() -> Location {
        Location::new(
            NodeKey::new("test", alloc::vec![PathSegment::Text("1".to_owned())], 0).unwrap(),
            Origin::new(Role::from("equality"), 0),
        )
    }

    fn slot(ordinal: u64) -> EventDescriptor {
        EventDescriptor {
            kind: EventKind::StructuralVisit,
            stream_ordinal: ordinal,
            phase_block: None,
            locus: EventLocus::Checked(location()),
        }
    }

    fn seq(items: Vec<Value>) -> Value {
        from_admitted(
            CollectionType::new(CollectionKind::Sequence, ValueType::Integer, None),
            items,
        )
    }

    /// A denied visit has compared and expanded nothing: with W one short,
    /// only the root and the paid visits' pairs were reached.
    #[trace("FR-418-AC-2")]
    #[test]
    fn denied_visit_leaves_its_pair_uncompared() {
        let inner = || {
            seq(vec![
                Value::Integer(1_i64.into()),
                Value::Integer(2_i64.into()),
            ])
        };
        let value = seq(vec![inner(), inner()]);
        let mut account = SelectedAccount::new(
            ScalarLimits {
                integer_bits: u64::MAX,
                decimal_digits: u64::MAX,
                scale_expansion: u64::MAX,
                text_input_bytes: u64::MAX,
                text_scalars: u64::MAX,
                normalized_scalars: u64::MAX,
                unit_edges: u64::MAX,
                value_occurrences: u64::MAX,
                work_units: 2,
                result_units: u64::MAX,
                projection_bytes: u64::MAX,
            },
            slot(0),
        )
        .unwrap();
        REACHED.with(|count| count.set(0));
        let denied = planned_equality_v2(
            &value,
            &value.clone(),
            &mut account.cursor(),
            &location(),
            slot,
        );
        assert!(matches!(
            denied,
            Err(EqualityV2Error::Admission(AdmissionResult::Denied(_)))
        ));
        // Root plus the two paid visits; the third visit's pair is not reached.
        assert_eq!(REACHED.with(core::cell::Cell::get), 3);
    }
}
