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

use crate::accounting::LimitKind;
use crate::accounting_v2::{Cursor, EventDescriptor, SizeIncrement};
use crate::rational::{
    grant_rational_arithmetic_plan, grant_rational_gcd_schedule, order_pairs_unretained_v2,
    outside_domain_target, plan_rational_arithmetic_schedule, rational_gcd_schedule_grants,
    run_rational_arithmetic_v2_admitted, run_rational_v2_kernel, Rational,
    RationalArithmeticV2Error, RationalDomain, RationalOrderV2Schedule, RationalV2Error,
};
use crate::reservation::{Reservation, ReservationDenied};
use crate::v2_funded::V2Funded;
use crate::{Integer, Outcome, RationalArithmetic, Refusal, Undefined, ValueFundingRequest};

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
    if cursor.observe_cancellation().is_some() {
        return Err(RationalV2Error::CancellationObserved.into());
    }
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

/// The size gate of normalizing `numerator / denominator`: the larger part's
/// bit length, which sizes the `RationalGcd` envelope.
fn normalize_bits(numerator: &Integer, denominator: &Integer) -> u64 {
    numerator.magnitude_bits().max(denominator.magnitude_bits())
}

/// The work grants of [`normalize_rational_unretained_v2`]: one per
/// `RationalGcd` capacity block (`ceil(capacity / 512)` bytes, the first
/// carrying the `IntegerBits` size gate) then one per compute block
/// (`ceil(64 * (b + 1)^3 / 256)` for `b` the larger part's bits, zero read as
/// one). A normalization is always bulk. A zero denominator is `Undefined`
/// before any grant and has none.
///
/// The `next_pending` descriptor of that operation has the stream ordinal of
/// the cursor's pending event plus this count.
#[doc(hidden)]
#[implements("FR-418-AC-2")]
pub fn normalize_rational_unretained_v2_grants(
    numerator: &Integer,
    denominator: &Integer,
) -> Result<u64, RationalV2Error> {
    if denominator.is_zero() {
        return Ok(0);
    }
    rational_gcd_schedule_grants(normalize_bits(numerator, denominator))
}

/// Normalize `numerator / denominator` through the caller's cursor without
/// retaining the result.
///
/// The grants are those of [`Rational::new_v2`]: the `IntegerBits` size gate
/// (the larger part's bit length) rides on the first `RationalGcd` capacity
/// block, the capacity and compute blocks are granted before the guarded
/// Euclidean kernel runs, and no `ResultRetention` is granted, so the
/// operation consumes no result unit; the owner retains its own value once. A
/// zero denominator is `Undefined::DivisionByZero` before any grant. A result
/// outside `domain` is `Outcome::Refused`, after all grants.
///
/// # Pending-event contract
///
/// The cursor may be pending at any event kind; each grant is recorded at the
/// schedule's own `BulkCapacity(RationalGcd)` or `BulkCompute(RationalGcd)`
/// kind and block at the pending ordinal and locus, and only an ordinal
/// mismatch is an error. The first grant is at ordinal `p` and the last, the
/// last compute block, at `p + grants - 1` (grants from
/// [`normalize_rational_unretained_v2_grants`]); it advances the cursor to
/// `next_pending`, whose stream ordinal must be `p + grants`, the owner's next
/// event. After `Undefined` no grant was made and the cursor is unmoved;
/// after `Refused` all grants were made and the cursor is at `next_pending`.
#[doc(hidden)]
#[implements("FR-416-AC-2", "FR-418-AC-2", "FR-418-AC-4")]
pub fn normalize_rational_unretained_v2(
    numerator: &Integer,
    denominator: &Integer,
    domain: Option<&RationalDomain>,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<Outcome<Rational>, RationalV2Error> {
    if denominator.is_zero() {
        return Ok(Outcome::Undefined(Undefined::DivisionByZero));
    }
    let bits = normalize_bits(numerator, denominator);
    let sizes = alloc::vec![SizeIncrement {
        kind: LimitKind::IntegerBits,
        amount: bits,
    }];
    let capacity_bytes = grant_rational_gcd_schedule(bits, sizes, cursor, Some(&next_pending))?;
    let value =
        run_rational_v2_kernel(numerator, denominator, cursor, reservation, capacity_bytes)?;
    if let Some(domain) = domain {
        let outside =
            outside_domain_target(domain, &value, cursor, reservation).map_err(|stop| {
                stop.into_error(RationalV2Error::CancellationObserved, |error| {
                    RationalV2Error::Kernel(error.into())
                })
            })?;
        if let Some(target) = outside {
            return Ok(Outcome::Refused(Refusal::RationalOutOfDomain { target }));
        }
    }
    Ok(Outcome::Completed(value))
}

/// [`normalize_rational_unretained_v2`] with the caller's native funding, with
/// the error shape of
/// [`evaluate_rational_arithmetic_unretained_v2_with_funding`].
#[doc(hidden)]
#[implements("FR-416-AC-2", "FR-418-AC-2", "FR-418-AC-4")]
pub fn normalize_rational_unretained_v2_with_funding<E>(
    numerator: &Integer,
    denominator: &Integer,
    domain: Option<&RationalDomain>,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
    before: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
) -> Result<Outcome<Rational>, V2Funded<E, RationalV2Error>> {
    let mut funded = FundedReservation {
        before,
        refusal: None,
    };
    let result = normalize_rational_unretained_v2(
        numerator,
        denominator,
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
pub(crate) struct FundedReservation<'a, F, E> {
    pub(crate) before: &'a mut F,
    pub(crate) refusal: Option<E>,
}

impl<F, E> FundedReservation<'_, F, E> {
    /// Join the operation's result with the caller's first refusal, which
    /// takes precedence as `V2Funded::Funding` and keeps its error unchanged.
    pub(crate) fn finish<T, X>(self, result: Result<T, X>) -> Result<T, V2Funded<E, X>> {
        match (self.refusal, result) {
            (Some(error), _) => Err(V2Funded::Funding(error)),
            (None, Ok(value)) => Ok(value),
            (None, Err(error)) => Err(V2Funded::Accounting(error)),
        }
    }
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
