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

use crate::accounting::v2::{
    AdmissionResult, CancellationStatus, Cursor, EventDescriptor, EventKind, GrantRequest,
    PreflightOutcome, PreflightStop,
};
use crate::accounting::{Charge, ChargePoint, LimitKind, Meter};
use crate::integer::Integer;
use crate::outcome::{CheckedInvariantCause, Outcome, Refusal, Stop};
use crate::scalar_funding::Failure;
use crate::v2_funded::V2Funded;
use crate::value::{FieldValue, Value};
use crate::value_funding::{permitting, Funding};
use alloc::vec::Vec;
use core::cell::RefCell;
use core::cmp::Ordering;
use core::convert::Infallible;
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

/// Failure while comparing values through the shared accounting cursor.
/// Admission stops remain distinct from semantic outcomes and physical errors.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EqualityV2Error {
    /// A pre-route stop occurred before the next structural visit.
    Preflight(PreflightStop),
    /// A logical denial or cancellation occurred while committing a visit.
    Admission(AdmissionResult),
    /// A value pair has undefined semantics.
    Undefined(crate::Undefined),
    /// A value pair is malformed under the exact value invariants.
    Refused(Refusal),
    /// The exact operation's semantic size or value limit denied the pair.
    Incomplete(crate::Incomplete),
    /// A physical workspace allocation or capacity calculation failed.
    Physical(crate::ValueFundingError<Infallible>),
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum EqualityAdmissionFailure {
    Preflight(PreflightStop),
    Admission(AdmissionResult),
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

/// Compare two values through the caller's shared accounting cursor.
///
/// The caller has already admitted the enclosing span or collection-member
/// event. The root pair is covered by that event; each subsequently reached
/// child pair commits one `CollectionVisit` before its comparison. Every
/// descriptor inherits the checked locus from the cursor's pending event, while
/// its stream ordinal distinguishes reached pairs. Comparison stops at the
/// first mismatch, preserving reference order and short-circuit behavior.
///
/// The result is then retained by one final `ResultRetention` event of
/// R = 1 (W = 0, P = 0, no size), per the STD-794 result-retention row and
/// FR-149. It is the first and only event when the root pair is decided
/// without a child visit. A denied or cancelled retention leaves every earlier
/// visit paid and returns the stop with no value.
///
/// The caller supplies the fixed pending descriptor for each successor slot;
/// `next_pending(n)` is called for the slot after each grant, so the last
/// slot named is the one after the retention, where the comparison settles.
#[implements("FR-418-AC-2")]
pub fn planned_equality_v2(
    left: &Value,
    right: &Value,
    cursor: &mut Cursor<'_>,
    next_pending: impl FnMut(u64) -> EventDescriptor,
) -> Result<bool, EqualityV2Error> {
    planned_equality_v2_with_funding(left, right, cursor, next_pending, &mut |_| {
        Ok::<(), Infallible>(())
    })
    .map_err(V2Funded::into_accounting)
}

/// [`planned_equality_v2`] with the caller's native funding.
///
/// Every native request of the pair walk reaches `before` as a
/// [`ValueFundingRequest`](crate::ValueFundingRequest), in traversal order and
/// before the request executes; each reached child pair is admitted on the
/// cursor after the walk's own request for it. The final result retention is
/// cursor-only and issues no request.
///
/// The walk polls the cursor's cancellation before every request it shows to
/// `before` (bounded native work between two polls is one request), so a
/// caller that cannot reborrow the exclusive cursor inside `before` still
/// stops at the next safe point. A poll adds no event and no debit. Observed
/// cancellation stops with the same `Preflight(Cancelled)` the next visit
/// grant would return, issues no further request, and leaves earlier visits
/// paid.
///
/// A refusal by `before` stops with [`V2Funded::Funding`] carrying the
/// caller's error unchanged. Visits already granted stay paid, no retention is
/// attempted and no value is returned. Cursor denial, cancellation and
/// semantic stops return [`V2Funded::Accounting`] with their existing
/// precedence.
#[implements("FR-418-AC-2")]
pub fn planned_equality_v2_with_funding<E>(
    left: &Value,
    right: &Value,
    cursor: &mut Cursor<'_>,
    mut next_pending: impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<bool, V2Funded<E, EqualityV2Error>> {
    let equal = planned_equality_walk_v2(left, right, cursor, &mut next_pending, before)?;
    admit_event_v2(cursor, &mut next_pending, EventKind::ResultRetention, 0, 1)
        .map_err(|error| V2Funded::Accounting(map_v2_equality_funding_error(error)))?;
    Ok(equal)
}

/// [`planned_equality_v2_with_funding`] without the final result retention.
///
/// The walk, its visits, native requests, polls and stops are exactly those of
/// the retaining entry. No `ResultRetention` is granted (R stays 0), so the
/// cursor is left pending at the slot after the last visit, or at the entry
/// slot when the root pair is decided without a child visit. The owner
/// retains its own result once at that ordinal. A caller that compares many
/// pairs under one result (closure identity, converted operands) uses this
/// form for each pair.
#[doc(hidden)]
#[implements("FR-418-AC-2")]
pub fn planned_equality_unretained_v2_with_funding<E>(
    left: &Value,
    right: &Value,
    cursor: &mut Cursor<'_>,
    mut next_pending: impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<bool, V2Funded<E, EqualityV2Error>> {
    planned_equality_walk_v2(left, right, cursor, &mut next_pending, before)
}

/// The pair walk shared by the retaining and unretained entries.
fn planned_equality_walk_v2<E>(
    left: &Value,
    right: &Value,
    cursor: &mut Cursor<'_>,
    next_pending: &mut impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<bool, V2Funded<E, EqualityV2Error>> {
    // The funding policy and the child admission both need the cursor, but
    // never at the same time: the walk calls them one after the other.
    let shared = RefCell::new(&mut *cursor);
    let mut policy = |request| {
        if let Some(stop) = observe_cancelled_v2(&mut shared.borrow_mut()) {
            return Err(V2Policy::Admission(stop));
        }
        before(request).map_err(V2Policy::Caller)
    };
    let mut funding = Funding::new(&mut policy);
    let mut admit_child = |capacity_bytes: Option<usize>| {
        if let Some(bytes) = capacity_bytes {
            pregrant_map_capacity_v2(&mut shared.borrow_mut(), &mut *next_pending, bytes)
        } else {
            admit_structural_visit_v2(&mut shared.borrow_mut(), &mut *next_pending)
        }
        .map_err(|error| match error {
            crate::ValueFundingError::Policy(failure) => {
                crate::ValueFundingError::Policy(V2Policy::Admission(failure))
            }
            crate::ValueFundingError::Allocation { requested } => {
                crate::ValueFundingError::Allocation { requested }
            }
            crate::ValueFundingError::Capacity { requested } => {
                crate::ValueFundingError::Capacity { requested }
            }
        })
    };
    let equal = match plan_pairs_funded_inner(
        left,
        right,
        LeafRelation::Ordinary,
        &mut funding,
        &mut admit_child,
        true,
    ) {
        Ok(plan) => plan.equal,
        Err(error) => return Err(map_v2_funded_failure(error)),
    };
    Ok(equal)
}

/// The cursor's cancellation, as the stop its next grant would return.
fn observe_cancelled_v2(cursor: &mut Cursor<'_>) -> Option<EqualityAdmissionFailure> {
    cursor.observe_cancellation().map(|record| {
        EqualityAdmissionFailure::Preflight(PreflightStop::Cancelled(CancellationStatus {
            policy: record.policy,
            cause: record.cause,
            paid: record.paid,
        }))
    })
}

/// One Exact-owned collection membership test under v2.
///
/// The tested member itself is admitted before comparing the root pair. Any
/// reached structural child pair is then admitted separately. Float leaves
/// retain membership's bit-identity relation.
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
pub(crate) fn member_equality_v2(
    candidate: &Value,
    member: &Value,
    cursor: &mut Cursor<'_>,
    mut next_pending: impl FnMut(u64) -> EventDescriptor,
) -> Result<bool, EqualityV2Error> {
    admit_structural_visit_v2(cursor, &mut next_pending).map_err(map_v2_equality_funding_error)?;
    let mut no_op_policy = |_| Ok::<(), EqualityAdmissionFailure>(());
    let mut funding = Funding::new(&mut no_op_policy);
    let mut admit_child = |_| admit_structural_visit_v2(cursor, &mut next_pending);
    match plan_pairs_funded_inner(
        member,
        candidate,
        LeafRelation::Membership,
        &mut funding,
        &mut admit_child,
        true,
    ) {
        Ok(plan) => Ok(plan.equal),
        Err(error) => Err(map_v2_equality_failure(error)),
    }
}

/// Either the caller's funding refusal or the cursor's own admission stop,
/// threaded through one pair walk as its single policy error.
enum V2Policy<E> {
    Caller(E),
    Admission(EqualityAdmissionFailure),
}

fn map_v2_funded_failure<E>(error: Failure<V2Policy<E>>) -> V2Funded<E, EqualityV2Error> {
    use crate::ValueFundingError as Physical;
    match error {
        Failure::Semantic(stop) => {
            V2Funded::Accounting(map_v2_equality_failure(
                Failure::<EqualityAdmissionFailure>::Semantic(stop),
            ))
        }
        Failure::Funding(Physical::Policy(V2Policy::Caller(error))) => V2Funded::Funding(error),
        Failure::Funding(Physical::Policy(V2Policy::Admission(failure))) => {
            V2Funded::Accounting(map_v2_equality_funding_error(Physical::Policy(failure)))
        }
        Failure::Funding(Physical::Allocation { requested }) => {
            V2Funded::Accounting(EqualityV2Error::Physical(Physical::Allocation {
                requested,
            }))
        }
        Failure::Funding(Physical::Capacity { requested }) => {
            V2Funded::Accounting(EqualityV2Error::Physical(Physical::Capacity { requested }))
        }
    }
}

fn map_v2_equality_failure(error: Failure<EqualityAdmissionFailure>) -> EqualityV2Error {
    match error {
        Failure::Semantic(Stop::Undefined(reason)) => EqualityV2Error::Undefined(reason),
        Failure::Semantic(Stop::Refused(reason)) => EqualityV2Error::Refused(reason),
        Failure::Semantic(Stop::Incomplete(record)) => EqualityV2Error::Incomplete(record),
        Failure::Funding(error) => map_v2_equality_funding_error(error),
    }
}

fn map_v2_equality_funding_error(
    error: crate::ValueFundingError<EqualityAdmissionFailure>,
) -> EqualityV2Error {
    match error {
        crate::ValueFundingError::Policy(EqualityAdmissionFailure::Preflight(stop)) => {
            EqualityV2Error::Preflight(stop)
        }
        crate::ValueFundingError::Policy(EqualityAdmissionFailure::Admission(result)) => {
            EqualityV2Error::Admission(result)
        }
        crate::ValueFundingError::Allocation { requested } => {
            EqualityV2Error::Physical(crate::ValueFundingError::Allocation { requested })
        }
        crate::ValueFundingError::Capacity { requested } => {
            EqualityV2Error::Physical(crate::ValueFundingError::Capacity { requested })
        }
    }
}

fn admit_structural_visit_v2(
    cursor: &mut Cursor<'_>,
    next_pending: &mut impl FnMut(u64) -> EventDescriptor,
) -> Result<(), crate::ValueFundingError<EqualityAdmissionFailure>> {
    admit_event_v2(cursor, next_pending, EventKind::CollectionVisit, 1, 0)
}

fn admit_event_v2(
    cursor: &mut Cursor<'_>,
    next_pending: &mut impl FnMut(u64) -> EventDescriptor,
    kind: EventKind,
    work: u64,
    results: u64,
) -> Result<(), crate::ValueFundingError<EqualityAdmissionFailure>> {
    let ordinal = cursor.pending().stream_ordinal;
    let Some(next_ordinal) = ordinal.checked_add(1) else {
        return Err(crate::ValueFundingError::Policy(
            EqualityAdmissionFailure::Admission(AdmissionResult::Invalid(
                crate::accounting::v2::InvalidRequest::OrdinalOverflow,
            )),
        ));
    };
    let descriptor = EventDescriptor {
        kind,
        stream_ordinal: ordinal,
        phase_block: None,
        locus: cursor.pending().locus.clone(),
    };
    let next_pending = next_pending(next_ordinal);
    let request = GrantRequest {
        event: descriptor,
        next_pending,
        work,
        results,
        projection: 0,
        sizes: Vec::new(),
    };
    let token = match cursor.preflight(request) {
        PreflightOutcome::Ready(token) => token,
        PreflightOutcome::Stopped(stop) => {
            return Err(crate::ValueFundingError::Policy(
                EqualityAdmissionFailure::Preflight(stop),
            ));
        }
    };
    match cursor.commit(token) {
        AdmissionResult::Granted(_) => Ok(()),
        result => Err(crate::ValueFundingError::Policy(
            EqualityAdmissionFailure::Admission(result),
        )),
    }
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
    Values(&'a Value, &'a Value, LeafRelation),
    Slots(&'a FieldValue, &'a FieldValue, LeafRelation),
    SlotFrame(&'a [FieldValue], &'a [FieldValue], usize, LeafRelation),
    ValueFrame(&'a [Value], &'a [Value], usize, LeafRelation),
}

type MapEntryMatch<'a> = (&'a Value, &'a Value);

const MAP_TASK_CAPACITY_BYTES: usize = 64;
const MAP_CAPACITY_BLOCK_BYTES: usize = 512;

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
    let mut admit_child = |_| Ok(());
    plan_pairs_funded_inner(left, right, relation, funding, &mut admit_child, false)
}

fn plan_pairs_funded_inner<E>(
    left: &Value,
    right: &Value,
    relation: LeafRelation,
    funding: &mut Funding<'_, E>,
    admit_child: &mut impl FnMut(Option<usize>) -> Result<(), crate::ValueFundingError<E>>,
    short_circuit: bool,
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
        match pair {
            Pair::SlotFrame(left, right, index, relation) => {
                if index < left.len() {
                    funding.push(
                        &mut pending,
                        Pair::SlotFrame(left, right, index + 1, relation),
                    )?;
                    funding.push(
                        &mut pending,
                        Pair::Slots(&left[index], &right[index], relation),
                    )?;
                }
                continue;
            }
            Pair::ValueFrame(left, right, index, relation) => {
                if index < left.len() {
                    funding.push(
                        &mut pending,
                        Pair::ValueFrame(left, right, index + 1, relation),
                    )?;
                    funding.push(
                        &mut pending,
                        Pair::Values(&left[index], &right[index], relation),
                    )?;
                }
                continue;
            }
            _ => {}
        }
        if root.is_none() {
            admit_child(None)?;
        }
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
                    if short_circuit {
                        return Ok(PlannedPairs { pairs, equal });
                    }
                    continue;
                }
                Pair::Values(left, right, relation) => (left, right, relation),
                Pair::SlotFrame(..) | Pair::ValueFrame(..) => {
                    unreachable!("frames are expanded before visit admission")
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
                funding.push(
                    &mut pending,
                    Pair::SlotFrame(l.slots(), r.slots(), 0, relation),
                )?;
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
                    funding.push(
                        &mut pending,
                        Pair::ValueFrame(l.payload(), r.payload(), 0, relation),
                    )?;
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
                    funding.push(&mut pending, Pair::ValueFrame(l, r, 0, element_relation))?;
                    continue;
                }
            }
            (Value::Map(l), Value::Map(r)) => {
                if !l.map_type().equal_funded(r.map_type(), funding)?
                    || l.entries().len() != r.entries().len()
                {
                    false
                } else {
                    // The canonical task bound is two 64-byte tasks per map
                    // entry. Pregrant it before either index vector grows;
                    // key sorting/matching itself is not a child visit.
                    let occurrences = l
                        .occ()
                        .to_u64()
                        .zip(r.occ().to_u64())
                        .map(|(left, right)| left.max(right))
                        .and_then(|count| usize::try_from(count).ok())
                        .ok_or_else(|| {
                            Failure::Funding(crate::ValueFundingError::Capacity {
                                requested: usize::MAX,
                            })
                        })?;
                    let task_bytes = occurrences
                        .checked_mul(2)
                        .and_then(|tasks| tasks.checked_mul(MAP_TASK_CAPACITY_BYTES))
                        .ok_or_else(|| {
                            Failure::Funding(crate::ValueFundingError::Capacity {
                                requested: usize::MAX,
                            })
                        })?;
                    admit_child(Some(task_bytes))?;
                    let matches =
                        map_entry_matches_funded(l.entries(), r.entries(), relation, funding)?;
                    if let Some(matches) = matches {
                        for (left_value, right_value) in matches.into_iter().rev() {
                            // Map key comparison establishes correspondence;
                            // only the matched value pair is a child visit.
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
        if short_circuit && !equal {
            return Ok(PlannedPairs { pairs, equal });
        }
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
        funding.push(&mut matches, (&left_entry.1, &right_entry.1))?;
    }
    Ok(Some(matches))
}

fn pregrant_map_capacity_v2(
    cursor: &mut Cursor<'_>,
    next_pending: &mut impl FnMut(u64) -> EventDescriptor,
    bytes: usize,
) -> Result<(), crate::ValueFundingError<EqualityAdmissionFailure>> {
    if bytes <= MAP_CAPACITY_BLOCK_BYTES {
        return Ok(());
    }
    let blocks = bytes.div_ceil(MAP_CAPACITY_BLOCK_BYTES);
    for block in 0..blocks {
        let ordinal = cursor.pending().stream_ordinal;
        let Some(next_ordinal) = ordinal.checked_add(1) else {
            return Err(crate::ValueFundingError::Policy(
                EqualityAdmissionFailure::Admission(AdmissionResult::Invalid(
                    crate::accounting::v2::InvalidRequest::OrdinalOverflow,
                )),
            ));
        };
        let request = GrantRequest {
            event: EventDescriptor {
                kind: EventKind::BulkCapacity(crate::accounting_v2::BulkPhase::CompositeCapacity),
                stream_ordinal: ordinal,
                phase_block: Some(block as u64),
                locus: cursor.pending().locus.clone(),
            },
            next_pending: next_pending(next_ordinal),
            work: 1,
            results: 0,
            projection: 0,
            sizes: Vec::new(),
        };
        let token = match cursor.preflight(request) {
            PreflightOutcome::Ready(token) => token,
            PreflightOutcome::Stopped(stop) => {
                return Err(crate::ValueFundingError::Policy(
                    EqualityAdmissionFailure::Preflight(stop),
                ));
            }
        };
        match cursor.commit(token) {
            AdmissionResult::Granted(_) => {}
            stopped => {
                return Err(crate::ValueFundingError::Policy(
                    EqualityAdmissionFailure::Admission(stopped),
                ));
            }
        }
    }
    Ok(())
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
            &Integer::from(3_i64)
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

    /// TC-992: native String equality compares exact scalar sequences.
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
