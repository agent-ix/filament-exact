// SPDX-License-Identifier: AGPL-3.0-or-later
//! Rational operations on the shared accounting cursor that retain no result.
//!
//! A quantity or unit route composes several rational operations and retains
//! only its own final value, once. [`crate::evaluate_rational_arithmetic_v2`]
//! and [`crate::Rational::compare_v2`] each retain their result, so composing
//! them would charge one result unit per intermediate. The operations here
//! make exactly the grants of those operations (semantic sizes, capacity and
//! compute blocks, the guarded reservation, the domain refusal) and end at the
//! pending event the owner names, with no result grant.

// The shared accounting stop types are large, as in `rational.rs`.
#![allow(clippy::result_large_err)]

use core::cmp::Ordering;

use ix_trace_rs::implements;

use crate::accounting_v2::{Cursor, EventDescriptor};
use crate::rational::{
    grant_rational_arithmetic_plan, order_pairs_unretained_v2, plan_rational_arithmetic_schedule,
    run_rational_arithmetic_v2_admitted, Rational, RationalArithmeticV2Error, RationalDomain,
    RationalOrderV2Schedule, RationalV2Error,
};
use crate::reservation::{Reservation, ReservationDenied};
use crate::v2_funded::V2Funded;
use crate::{Outcome, RationalArithmetic, Undefined, ValueFundingRequest};

/// The work grants of [`evaluate_rational_arithmetic_unretained_v2`]: one per
/// capacity block, then one per compute block of every phase. A division by a
/// zero divisor is `Undefined` before any grant and has none.
///
/// The `next_pending` descriptor of that operation has the stream ordinal of
/// the cursor's pending event plus this count.
#[doc(hidden)]
#[implements("FR-418-AC-2")]
pub fn rational_arithmetic_unretained_v2_grants(
    operation: RationalArithmetic<'_>,
) -> Result<u64, RationalV2Error> {
    if let RationalArithmetic::Divide(_, divisor) = operation {
        if divisor.is_zero() {
            return Ok(0);
        }
    }
    plan_rational_arithmetic_schedule(operation)?
        .work_grants()
        .ok_or(RationalV2Error::SizeOverflow)
}

/// Evaluate rational arithmetic through the caller's one accounting cursor
/// without retaining the result.
///
/// The admissions are those of [`crate::evaluate_rational_arithmetic_v2`]: a
/// zero divisor is `Undefined::DivisionByZero` before any grant; the
/// operator's integer-bit and value-occurrence sizes ride on the first
/// capacity grant; capacity blocks and the bulk `RationalGcd` and multiply
/// phases are granted before the guarded kernel runs; a result outside
/// `domain` is refused. No `ResultRetention` grant is made, so the operation
/// consumes no result unit; the owner retains its own value once.
///
/// # Pending-event contract
///
/// Each grant is built at the cursor's pending stream ordinal and locus, with
/// the kind and phase block of the schedule (it starts at
/// `BulkCapacity(RationalCapacity)` block 0). The pending descriptor's own
/// kind and phase block are not compared; only a disagreeing stream ordinal
/// is an error (`Preflight(Invalid)`). The last grant is the last bulk
/// `RationalGcd` block and it advances the cursor to exactly `next_pending`,
/// whose stream ordinal must be the cursor's pending ordinal plus
/// [`rational_arithmetic_unretained_v2_grants`] (otherwise the last grant
/// stops as an invalid request). A rational operation always has at
/// least one capacity block and one compute block, so it is never ordinary.
/// The owner continues from `next_pending` with its next event, normally its
/// own result retention. After `Undefined` no grant was made and the cursor
/// is unmoved; after a domain `Refused` all grants were made and the cursor
/// is at `next_pending`.
#[doc(hidden)]
#[implements("FR-416-AC-2", "FR-418-AC-2", "FR-418-AC-4")]
pub fn evaluate_rational_arithmetic_unretained_v2(
    operation: RationalArithmetic<'_>,
    domain: Option<&RationalDomain>,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<Outcome<Rational>, RationalArithmeticV2Error> {
    if let RationalArithmetic::Divide(_, divisor) = operation {
        if divisor.is_zero() {
            return Ok(Outcome::Undefined(Undefined::DivisionByZero));
        }
    }
    let plan = plan_rational_arithmetic_schedule(operation)?;
    let guard_bytes = grant_rational_arithmetic_plan(&plan, cursor, Some(&next_pending))?;
    run_rational_arithmetic_v2_admitted(operation, domain, cursor, reservation, guard_bytes)
}

/// [`evaluate_rational_arithmetic_unretained_v2`] with the caller's native
/// funding.
///
/// Every request of the guarded kernel reaches `before` as a
/// [`ValueFundingRequest`], in execution order and before it executes. A
/// refusal by `before` is [`V2Funded::Funding`] carrying the caller's error
/// unchanged; grants already made stay paid and no value is returned. Every
/// other stop is [`V2Funded::Accounting`] with its existing precedence. The
/// event stream is that of [`evaluate_rational_arithmetic_unretained_v2`].
#[doc(hidden)]
#[implements("FR-416-AC-2", "FR-418-AC-2", "FR-418-AC-4")]
pub fn evaluate_rational_arithmetic_unretained_v2_with_funding<E>(
    operation: RationalArithmetic<'_>,
    domain: Option<&RationalDomain>,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
    before: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
) -> Result<Outcome<Rational>, V2Funded<E, RationalArithmeticV2Error>> {
    let mut funded = FundedReservation {
        before,
        refusal: None,
    };
    let result = evaluate_rational_arithmetic_unretained_v2(
        operation,
        domain,
        cursor,
        next_pending,
        &mut funded,
    );
    match (funded.refusal, result) {
        (Some(error), _) => Err(V2Funded::Funding(error)),
        (None, Ok(outcome)) => Ok(outcome),
        (None, Err(error)) => Err(V2Funded::Accounting(error)),
    }
}

/// The schedule of ordering `left` against `right` without retaining the
/// result: its [`first_event_unretained`] and [`grants_unretained`] give the
/// pending event the cursor must be at and the grant count.
///
/// [`first_event_unretained`]: RationalOrderV2Schedule::first_event_unretained
/// [`grants_unretained`]: RationalOrderV2Schedule::grants_unretained
#[doc(hidden)]
pub fn compare_unretained_v2_schedule(
    left: &Rational,
    right: &Rational,
) -> Result<RationalOrderV2Schedule, RationalV2Error> {
    left.order_v2_schedule(right)
}

/// Order `left` against `right` through the caller's cursor without
/// retaining the result.
///
/// The cross-product schedule and its admissions are those of
/// [`Rational::compare_v2`]; no result unit is granted. The owner retains
/// the comparison's Boolean once.
///
/// # Pending-event contract
///
/// Each grant is built at the cursor's pending stream ordinal and locus, with
/// the kind and phase block of the schedule
/// ([`RationalOrderV2Schedule::first_event_unretained`] names the first); the
/// pending descriptor's own kind and phase block are not compared, so the
/// owner need not know whether the ordering is ordinary or bulk. When it is
/// bulk the last grant is the last bulk block, which advances the cursor to
/// `next_pending`. When it is ordinary the one grant is a
/// [`ScalarSize`](crate::accounting_v2::EventKind::ScalarSize) event
/// carrying the sizes with no work and no result; it commits after the
/// kernels and advances the cursor to `next_pending`. The stream ordinal of `next_pending` is the pending
/// ordinal plus [`RationalOrderV2Schedule::grants_unretained`].
#[doc(hidden)]
#[implements("FR-418-AC-2", "FR-418-AC-4")]
pub fn compare_unretained_v2(
    left: &Rational,
    right: &Rational,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<Ordering, RationalV2Error> {
    let orderings = order_pairs_unretained_v2(&[(left, right)], cursor, next_pending, reservation)?;
    Ok(orderings[0])
}

/// [`compare_unretained_v2`] with the caller's native funding, with the
/// error shape of [`evaluate_rational_arithmetic_unretained_v2_with_funding`].
#[doc(hidden)]
#[implements("FR-418-AC-2", "FR-418-AC-4")]
pub fn compare_unretained_v2_with_funding<E>(
    left: &Rational,
    right: &Rational,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
    before: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
) -> Result<Ordering, V2Funded<E, RationalV2Error>> {
    let mut funded = FundedReservation {
        before,
        refusal: None,
    };
    let result = compare_unretained_v2(left, right, cursor, next_pending, &mut funded);
    match (funded.refusal, result) {
        (Some(error), _) => Err(V2Funded::Funding(error)),
        (None, Ok(ordering)) => Ok(ordering),
        (None, Err(error)) => Err(V2Funded::Accounting(error)),
    }
}

/// A [`Reservation`] that forwards each request to the caller's native
/// funding callback and keeps its first refusal, so the caller's error
/// returns unchanged next to the typed Exact stop.
struct FundedReservation<'a, F, E> {
    before: &'a mut F,
    refusal: Option<E>,
}

impl<F, E> FundedReservation<'_, F, E>
where
    F: FnMut(ValueFundingRequest) -> Result<(), E>,
{
    fn request(&mut self, request: ValueFundingRequest) -> Result<(), ReservationDenied> {
        (self.before)(request).map_err(|error| {
            self.refusal.get_or_insert(error);
            ReservationDenied
        })
    }
}

impl<F, E> Reservation for FundedReservation<'_, F, E>
where
    F: FnMut(ValueFundingRequest) -> Result<(), E>,
{
    fn reserve(&mut self, bytes: usize) -> Result<(), ReservationDenied> {
        self.request(ValueFundingRequest::Reserve { bytes })
    }

    fn mechanical_work(&mut self, units: u64) -> Result<(), ReservationDenied> {
        self.request(ValueFundingRequest::Work { units })
    }

    fn initialize_integer(
        &mut self,
        previous_limbs32: usize,
        initialized_limbs32: usize,
    ) -> Result<(), ReservationDenied> {
        self.request(ValueFundingRequest::InitializeInteger {
            previous_limbs32,
            initialized_limbs32,
        })
    }

    fn initialize_payload(
        &mut self,
        retention: crate::ValueRetention,
        initialized_bytes: usize,
    ) -> Result<(), ReservationDenied> {
        self.request(ValueFundingRequest::InitializePayload {
            retention,
            initialized_bytes,
        })
    }
}
