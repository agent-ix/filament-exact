// SPDX-License-Identifier: AGPL-3.0-or-later
//! Exact numeric ordering through the shared accounting cursor.
//!
//! One entry point orders two numbers of one exact kind under the one
//! accounting. The semantic sizes ride on the first grant of each kind's
//! schedule. The retaining entries end with one result unit and no work; the
//! unretained entries make every other grant and leave the result to the
//! owner, which retains its own value once.
//!
//! Every entry shares one implementation. The plain entries run it with a
//! no-op native funding callback.

// The shared accounting stop types are large, as in `numeric.rs`.
#![allow(clippy::result_large_err)]

use alloc::vec::Vec;
use core::cmp::Ordering;
use core::convert::Infallible;
use ix_trace_rs::implements;

use crate::accounting::LimitKind;
use crate::accounting_v2::{
    AdmissionResult, BulkPhase, Cursor, EventDescriptor, EventKind, GrantRequest, PreflightOutcome,
    PreflightStop, PreflightToken, SizeIncrement,
};
use crate::decimal_order::{order_decimals, DecimalOrderV2Error, DecimalOrderV2Schedule};
use crate::integer::Integer;
use crate::numeric::{IntegerV2Error, OrderedOperands, OrderingOperator};
use crate::rational::RationalV2Error;
use crate::reservation::{Reservation, ReservationDenied, Unlimited};
use crate::v2_funded::V2Funded;
use crate::value_funding::Funding;
use crate::{ValueFundingError, ValueFundingRequest};

/// Failure while ordering two exact numbers through the shared cursor.
#[doc(hidden)]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum OrderNumbersV2Error {
    /// The integer ordering stopped.
    Integer(IntegerV2Error),
    /// The rational ordering stopped.
    Rational(RationalV2Error),
    /// The decimal ordering stopped.
    Decimal(DecimalOrderV2Error),
    /// Native storage or capacity refused a size measurement.
    Physical(ValueFundingError<Infallible>),
}

impl From<IntegerV2Error> for OrderNumbersV2Error {
    fn from(error: IntegerV2Error) -> Self {
        Self::Integer(error)
    }
}

impl From<RationalV2Error> for OrderNumbersV2Error {
    fn from(error: RationalV2Error) -> Self {
        Self::Rational(error)
    }
}

impl From<DecimalOrderV2Error> for OrderNumbersV2Error {
    fn from(error: DecimalOrderV2Error) -> Self {
        Self::Decimal(error)
    }
}

/// The caller's native funding callback, with its first refusal kept so the
/// caller's error returns unchanged next to the typed Exact stop.
pub(crate) struct Sink<'a, F, E> {
    before: &'a mut F,
    refusal: Option<E>,
}

impl<'a, F, E> Sink<'a, F, E>
where
    F: FnMut(ValueFundingRequest) -> Result<(), E>,
{
    pub(crate) fn new(before: &'a mut F) -> Self {
        Self {
            before,
            refusal: None,
        }
    }

    /// Forward one request; a refusal is kept and reported as `Err(())`.
    pub(crate) fn request(&mut self, request: ValueFundingRequest) -> Result<(), ()> {
        (self.before)(request).map_err(|error| {
            self.refusal.get_or_insert(error);
        })
    }

    /// The operation's result with the caller's refusal taking precedence over
    /// any stop the refusal caused inside the kernel.
    pub(crate) fn finish<T, X>(
        mut self,
        result: Result<T, V2Funded<(), X>>,
    ) -> Result<T, V2Funded<E, X>> {
        match (self.refusal.take(), result) {
            (Some(error), _) => Err(V2Funded::Funding(error)),
            (None, Ok(value)) => Ok(value),
            (None, Err(V2Funded::Accounting(error))) => Err(V2Funded::Accounting(error)),
            (None, Err(V2Funded::Funding(()))) => {
                unreachable!("a refusal marker is only produced after a refusal was kept")
            }
        }
    }

    /// A size measurement under this callback.
    pub(crate) fn measure<T, X>(
        &mut self,
        physical: fn(ValueFundingError<Infallible>) -> X,
        measure: impl FnOnce(&mut Funding<'_, ()>) -> Result<T, ValueFundingError<()>>,
    ) -> Result<T, V2Funded<(), X>> {
        let mut policy = |request| self.request(request);
        let mut funding = Funding::new(&mut policy);
        measure(&mut funding).map_err(|error| match error {
            ValueFundingError::Policy(()) => V2Funded::Funding(()),
            ValueFundingError::Allocation { requested } => {
                V2Funded::Accounting(physical(ValueFundingError::Allocation { requested }))
            }
            ValueFundingError::Capacity { requested } => {
                V2Funded::Accounting(physical(ValueFundingError::Capacity { requested }))
            }
        })
    }
}

/// A [`Reservation`] that shows each physical request to the caller's native
/// funding callback and then to the caller's reservation.
pub(crate) struct FundedReservation<'a, 'b, F, E, R: ?Sized> {
    pub(crate) sink: &'a mut Sink<'b, F, E>,
    pub(crate) inner: &'a mut R,
}

impl<F, E, R> Reservation for FundedReservation<'_, '_, F, E, R>
where
    F: FnMut(ValueFundingRequest) -> Result<(), E>,
    R: Reservation + ?Sized,
{
    fn reserve(&mut self, bytes: usize) -> Result<(), ReservationDenied> {
        self.sink
            .request(ValueFundingRequest::Reserve { bytes })
            .map_err(|()| ReservationDenied)?;
        self.inner.reserve(bytes)
    }

    fn mechanical_work(&mut self, units: u64) -> Result<(), ReservationDenied> {
        self.sink
            .request(ValueFundingRequest::Work { units })
            .map_err(|()| ReservationDenied)?;
        self.inner.mechanical_work(units)
    }

    fn initialize_integer(
        &mut self,
        previous_limbs32: usize,
        initialized_limbs32: usize,
    ) -> Result<(), ReservationDenied> {
        self.sink
            .request(ValueFundingRequest::InitializeInteger {
                previous_limbs32,
                initialized_limbs32,
            })
            .map_err(|()| ReservationDenied)?;
        self.inner
            .initialize_integer(previous_limbs32, initialized_limbs32)
    }

    fn initialize_payload(
        &mut self,
        retention: crate::ValueRetention,
        initialized_bytes: usize,
    ) -> Result<(), ReservationDenied> {
        self.sink
            .request(ValueFundingRequest::InitializePayload {
                retention,
                initialized_bytes,
            })
            .map_err(|()| ReservationDenied)?;
        self.inner.initialize_payload(retention, initialized_bytes)
    }
}

/// A grant or cursor-position stop shared by the integer and decimal schedules.
pub(crate) enum GrantStop {
    Preflight(PreflightStop),
    Admission(AdmissionResult),
    SizeOverflow,
}

impl From<GrantStop> for IntegerV2Error {
    fn from(stop: GrantStop) -> Self {
        match stop {
            GrantStop::Preflight(stop) => Self::Preflight(stop),
            GrantStop::Admission(stop) => Self::Admission(stop),
            GrantStop::SizeOverflow => Self::SizeOverflow,
        }
    }
}

impl From<GrantStop> for DecimalOrderV2Error {
    fn from(stop: GrantStop) -> Self {
        match stop {
            GrantStop::Preflight(stop) => Self::Preflight(stop),
            GrantStop::Admission(stop) => Self::Admission(stop),
            GrantStop::SizeOverflow => Self::SizeOverflow,
        }
    }
}

pub(crate) fn successor(
    cursor: &Cursor<'_>,
    kind: EventKind,
    phase_block: Option<u64>,
) -> Result<EventDescriptor, GrantStop> {
    let ordinal = cursor
        .pending()
        .stream_ordinal
        .checked_add(1)
        .ok_or(GrantStop::SizeOverflow)?;
    Ok(EventDescriptor {
        kind,
        stream_ordinal: ordinal,
        phase_block,
        locus: cursor.pending().locus.clone(),
    })
}

/// The event of the schedule at the cursor's pending stream slot.
///
/// The grant is identified by its stream ordinal alone, so the kind and phase
/// block come from the schedule and the locus from the pending event. A caller
/// that learns the ordinary or bulk shape only after earlier work may hold a
/// cursor pending at any kind.
pub(crate) fn event_at_pending(
    cursor: &Cursor<'_>,
    kind: EventKind,
    phase_block: Option<u64>,
) -> EventDescriptor {
    EventDescriptor {
        kind,
        stream_ordinal: cursor.pending().stream_ordinal,
        phase_block,
        locus: cursor.pending().locus.clone(),
    }
}

/// One bulk work grant at the expected block, advancing to `next_pending`.
pub(crate) fn grant_block(
    cursor: &mut Cursor<'_>,
    expected: EventKind,
    block: u64,
    next_pending: EventDescriptor,
    sizes: Vec<SizeIncrement>,
) -> Result<(), GrantStop> {
    let token = match cursor.preflight(GrantRequest {
        event: event_at_pending(cursor, expected, Some(block)),
        next_pending,
        work: 1,
        results: 0,
        projection: 0,
        sizes,
    }) {
        PreflightOutcome::Ready(token) => token,
        PreflightOutcome::Stopped(stopped) => return Err(GrantStop::Preflight(stopped)),
    };
    commit(cursor, token)
}

fn commit(cursor: &mut Cursor<'_>, token: PreflightToken) -> Result<(), GrantStop> {
    match cursor.commit(token) {
        AdmissionResult::Granted(_) => Ok(()),
        stopped => Err(GrantStop::Admission(stopped)),
    }
}

/// How an admitted ordering finishes after its kernel ran.
#[allow(clippy::large_enum_variant)]
pub(crate) enum Ending {
    /// The ordinary schedule's preflighted grant: the result retention, or the
    /// size-only grant of an unretained ordering.
    Token(PreflightToken),
    /// The bulk schedule's retention, still to be preflighted and committed.
    Retention(EventDescriptor),
    /// The unretained bulk schedule has made its last grant.
    Done,
}

/// Make the grants before the kernel. `bulk_events` are the bulk blocks in
/// order, the first carrying `sizes`. The cursor is at the first bulk event, or,
/// when ordinary, at `ResultRetention` (retaining) or `ScalarSize` (not).
/// `pending_for(n)` names the slot of stream ordinal `n` after the last grant.
pub(crate) fn open_grants(
    cursor: &mut Cursor<'_>,
    bulk_events: Option<impl Iterator<Item = (EventKind, u64)>>,
    sizes: Vec<SizeIncrement>,
    retain: bool,
    pending_for: &mut dyn FnMut(u64) -> EventDescriptor,
) -> Result<Ending, GrantStop> {
    let after_next = |cursor: &Cursor<'_>, pending_for: &mut dyn FnMut(u64) -> EventDescriptor| {
        cursor
            .pending()
            .stream_ordinal
            .checked_add(1)
            .map(pending_for)
            .ok_or(GrantStop::SizeOverflow)
    };
    let mut sizes = Some(sizes);
    if let Some(events) = bulk_events {
        let mut events = events.peekable();
        while let Some((kind, block)) = events.next() {
            let next = match events.peek() {
                Some(&(next_kind, next_block)) => successor(cursor, next_kind, Some(next_block))?,
                None if retain => successor(cursor, EventKind::ResultRetention, None)?,
                None => after_next(cursor, pending_for)?,
            };
            grant_block(cursor, kind, block, next, sizes.take().unwrap_or_default())?;
        }
        if !retain {
            return Ok(Ending::Done);
        }
        return Ok(Ending::Retention(after_next(cursor, pending_for)?));
    }
    let expected = if retain {
        EventKind::ResultRetention
    } else {
        EventKind::ScalarSize
    };
    let next_pending = after_next(cursor, pending_for)?;
    match cursor.preflight(GrantRequest {
        event: event_at_pending(cursor, expected, None),
        next_pending,
        work: 0,
        results: u64::from(retain),
        projection: 0,
        sizes: sizes.take().unwrap_or_default(),
    }) {
        PreflightOutcome::Ready(token) => Ok(Ending::Token(token)),
        PreflightOutcome::Stopped(stopped) => Err(GrantStop::Preflight(stopped)),
    }
}

/// Make the last grant of an ordering whose kernel ran.
pub(crate) fn close_grants(cursor: &mut Cursor<'_>, ending: Ending) -> Result<(), GrantStop> {
    match ending {
        Ending::Done => Ok(()),
        Ending::Token(token) => commit(cursor, token),
        Ending::Retention(next_pending) => {
            let token = match cursor.preflight(GrantRequest {
                event: event_at_pending(cursor, EventKind::ResultRetention, None),
                next_pending,
                work: 0,
                results: 1,
                projection: 0,
                sizes: Vec::new(),
            }) {
                PreflightOutcome::Ready(token) => token,
                PreflightOutcome::Stopped(stopped) => return Err(GrantStop::Preflight(stopped)),
            };
            commit(cursor, token)
        }
    }
}

/// Why the comparison of two integers stopped.
pub(crate) enum CompareStop {
    /// Cancellation was observed between updates, or the caller's funding
    /// callback refused (its refusal is kept in the sink).
    Cancelled,
    /// The caller's reservation refused the comparison's work.
    ReservationDenied,
}

/// Compare two integers, showing each native `Work` request once to the
/// channel: the caller's funding callback, then the caller's reservation. When
/// `bulk`, cancellation is polled every 256 updates.
pub(crate) fn compare_integers<F, E>(
    left: &Integer,
    right: &Integer,
    bulk: bool,
    cursor: &mut Cursor<'_>,
    sink: &mut Sink<'_, F, E>,
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<Ordering, CompareStop>
where
    F: FnMut(ValueFundingRequest) -> Result<(), E>,
{
    let mut observed = 0_u64;
    let mut denied = false;
    let mut before = |request| {
        sink.request(request)?;
        if let ValueFundingRequest::Work { units } = request {
            if reservation.mechanical_work(units).is_err() {
                denied = true;
                return Err(());
            }
            if bulk {
                let mut remaining = units;
                while remaining > 0 {
                    let take = remaining.min(256 - observed);
                    observed += take;
                    remaining -= take;
                    if observed == 256 {
                        if cursor.observe_cancellation().is_some() {
                            return Err(());
                        }
                        observed = 0;
                    }
                }
            }
        }
        Ok(())
    };
    let ordering = left.compare_with_funding(right, &mut before);
    drop(before);
    ordering.map_err(|_| {
        if denied {
            CompareStop::ReservationDenied
        } else {
            CompareStop::Cancelled
        }
    })
}

/// The comparison pass of two integers: `limbs(bits) + 1` updates, in blocks
/// of 256 when above one block.
struct IntegerPlan {
    bits: u64,
    bulk: bool,
    blocks: u64,
}

impl IntegerPlan {
    fn of(left: &Integer, right: &Integer) -> Result<Self, IntegerV2Error> {
        let bits = left.magnitude_bits().max(right.magnitude_bits());
        let updates = bits
            .div_ceil(32)
            .max(1)
            .checked_add(1)
            .ok_or(IntegerV2Error::SizeOverflow)?;
        Ok(Self {
            bits,
            bulk: updates > 256,
            blocks: updates.div_ceil(256),
        })
    }

    fn events(&self) -> impl Iterator<Item = (EventKind, u64)> {
        (0..self.blocks).map(|block| (EventKind::BulkCompute(BulkPhase::IntegerComparison), block))
    }

    fn grants(&self, retain: bool) -> u64 {
        match (self.bulk, retain) {
            (true, true) => self.blocks + 1,
            (true, false) => self.blocks,
            (false, _) => 1,
        }
    }
}

pub(crate) fn order_integers<F, E>(
    left: &Integer,
    right: &Integer,
    retain: bool,
    cursor: &mut Cursor<'_>,
    pending_for: &mut dyn FnMut(u64) -> EventDescriptor,
    reservation: &mut (impl Reservation + ?Sized),
    sink: &mut Sink<'_, F, E>,
) -> Result<Ordering, IntegerV2Error>
where
    F: FnMut(ValueFundingRequest) -> Result<(), E>,
{
    let plan = IntegerPlan::of(left, right)?;
    let sizes = alloc::vec![SizeIncrement {
        kind: LimitKind::IntegerBits,
        amount: plan.bits,
    }];
    let ending = open_grants(
        cursor,
        plan.bulk.then(|| plan.events()),
        sizes,
        retain,
        pending_for,
    )?;
    if plan.bulk && cursor.observe_cancellation().is_some() {
        return Err(IntegerV2Error::CancellationObserved);
    }
    let ordering =
        compare_integers(left, right, plan.bulk, cursor, sink, reservation).map_err(|stop| {
            match stop {
                CompareStop::Cancelled => IntegerV2Error::CancellationObserved,
                CompareStop::ReservationDenied => {
                    IntegerV2Error::Kernel(crate::integer::IntegerReserveError::Denied)
                }
            }
        })?;
    close_grants(cursor, ending)?;
    Ok(ordering)
}

fn order<F, E>(
    operands: OrderedOperands<'_>,
    retain: bool,
    cursor: &mut Cursor<'_>,
    pending_for: &mut dyn FnMut(u64) -> EventDescriptor,
    reservation: &mut (impl Reservation + ?Sized),
    sink: &mut Sink<'_, F, E>,
) -> Result<Ordering, V2Funded<(), OrderNumbersV2Error>>
where
    F: FnMut(ValueFundingRequest) -> Result<(), E>,
{
    let accounting = V2Funded::Accounting;
    match operands {
        OrderedOperands::Integers(left, right) => {
            order_integers(left, right, retain, cursor, pending_for, reservation, sink)
                .map_err(|error| accounting(error.into()))
        }
        OrderedOperands::Rationals(left, right) => {
            sink.measure(OrderNumbersV2Error::Physical, |funding| {
                crate::numeric::rational_ordering_bits_funded(left, right, funding).map(|_| ())
            })?;
            let mut funded = FundedReservation {
                sink,
                inner: reservation,
            };
            let result = if retain {
                left.compare_v2(right, cursor, pending_for, &mut funded)
            } else {
                let grants = left
                    .order_v2_schedule(right)
                    .map_err(|error| accounting(error.into()))?
                    .grants_unretained()
                    .ok_or(accounting(RationalV2Error::SizeOverflow.into()))?;
                let ordinal = cursor
                    .pending()
                    .stream_ordinal
                    .checked_add(grants)
                    .ok_or(accounting(RationalV2Error::SizeOverflow.into()))?;
                crate::rational_unretained::compare_unretained_v2(
                    left,
                    right,
                    cursor,
                    pending_for(ordinal),
                    &mut funded,
                )
            };
            result.map_err(|error| accounting(error.into()))
        }
        OrderedOperands::Decimals(left, right) => {
            order_decimals(left, right, retain, cursor, pending_for, reservation, sink).map_err(
                |error| match error {
                    V2Funded::Funding(()) => V2Funded::Funding(()),
                    V2Funded::Accounting(error) => accounting(error.into()),
                },
            )
        }
    }
}

/// The first event of the schedule of [`order_numbers_v2`] over `operands`:
/// `ResultRetention` when ordinary, else the first bulk block. It is
/// informational; the entries name each grant's kind and phase block from the
/// schedule and check only the stream ordinal.
#[doc(hidden)]
#[implements("FR-418-AC-2")]
pub fn order_numbers_v2_first_event(
    operands: OrderedOperands<'_>,
) -> Result<(EventKind, Option<u64>), OrderNumbersV2Error> {
    Ok(match operands {
        OrderedOperands::Integers(left, right) => {
            if IntegerPlan::of(left, right)?.bulk {
                (
                    EventKind::BulkCompute(BulkPhase::IntegerComparison),
                    Some(0),
                )
            } else {
                (EventKind::ResultRetention, None)
            }
        }
        OrderedOperands::Rationals(left, right) => left.order_v2_schedule(right)?.first_event(),
        OrderedOperands::Decimals(left, right) => {
            DecimalOrderV2Schedule::of(left, right).first_event()
        }
    })
}

/// The number of grants of [`order_numbers_v2`], including its result
/// retention. The `pending_for` ordinal is the pending ordinal plus this count.
#[doc(hidden)]
#[implements("FR-418-AC-2")]
pub fn order_numbers_v2_grants(operands: OrderedOperands<'_>) -> Result<u64, OrderNumbersV2Error> {
    let overflow = || OrderNumbersV2Error::Integer(IntegerV2Error::SizeOverflow);
    match operands {
        OrderedOperands::Integers(left, right) => Ok(IntegerPlan::of(left, right)?.grants(true)),
        OrderedOperands::Rationals(left, right) => {
            left.order_v2_schedule(right)?.grants().ok_or_else(overflow)
        }
        OrderedOperands::Decimals(left, right) => DecimalOrderV2Schedule::of(left, right)
            .grants()
            .ok_or(OrderNumbersV2Error::Decimal(
                DecimalOrderV2Error::SizeOverflow,
            )),
    }
}

/// The event the cursor must be pending at before
/// [`order_numbers_unretained_v2_with_funding`] orders `operands`.
///
/// Ordinary schedules start at [`EventKind::ScalarSize`] with no phase block;
/// bulk schedules start at the first bulk block, as the retaining entry does.
#[doc(hidden)]
#[implements("FR-418-AC-2")]
pub fn order_numbers_unretained_v2_first_event(
    operands: OrderedOperands<'_>,
) -> Result<(EventKind, Option<u64>), OrderNumbersV2Error> {
    Ok(match operands {
        OrderedOperands::Integers(left, right) => {
            if IntegerPlan::of(left, right)?.bulk {
                (
                    EventKind::BulkCompute(BulkPhase::IntegerComparison),
                    Some(0),
                )
            } else {
                (EventKind::ScalarSize, None)
            }
        }
        OrderedOperands::Rationals(left, right) => {
            left.order_v2_schedule(right)?.first_event_unretained()
        }
        OrderedOperands::Decimals(left, right) => {
            DecimalOrderV2Schedule::of(left, right).first_event_unretained()
        }
    })
}

/// The number of grants of [`order_numbers_unretained_v2_with_funding`]: one
/// size-only grant when ordinary, one per bulk block otherwise. The
/// `next_pending` ordinal is the pending ordinal plus this count.
#[doc(hidden)]
#[implements("FR-418-AC-2")]
pub fn order_numbers_unretained_v2_grants(
    operands: OrderedOperands<'_>,
) -> Result<u64, OrderNumbersV2Error> {
    let overflow = || OrderNumbersV2Error::Integer(IntegerV2Error::SizeOverflow);
    match operands {
        OrderedOperands::Integers(left, right) => Ok(IntegerPlan::of(left, right)?.grants(false)),
        OrderedOperands::Rationals(left, right) => left
            .order_v2_schedule(right)?
            .grants_unretained()
            .ok_or_else(overflow),
        OrderedOperands::Decimals(left, right) => DecimalOrderV2Schedule::of(left, right)
            .grants_unretained()
            .ok_or(OrderNumbersV2Error::Decimal(
                DecimalOrderV2Error::SizeOverflow,
            )),
    }
}

/// Order two exact numbers through the caller's one accounting cursor.
///
/// # Event stream
///
/// The cursor's pending stream ordinal is the first grant's. Its pending kind
/// and phase block are not checked: a consumer that learns whether the
/// ordering is ordinary or bulk only after earlier work may hold any kind. Each
/// grant is built from the schedule ([`order_numbers_v2_first_event`] names the
/// first) with the locus of the pending event.
///
/// Every kind pays its semantic sizes on its first grant, then work only in a
/// bulk schedule, then one result unit with no work (`R = 1`, `W = 0`).
/// Ordering adds no routine work of its own. `pending_for(n)` is called once,
/// for the descriptor of stream ordinal `n` that follows the retention.
///
/// - `Integers`: ordinary, the first event is `ResultRetention`; bulk
///   (more than 256 comparison updates), it is
///   `BulkCompute(IntegerComparison)` block 0, followed by one grant per
///   block and the retention. Sizes: `integer_bits`.
/// - `Rationals`: the first event is that of
///   [`crate::Rational::order_v2_schedule`]. Sizes: `integer_bits` and
///   `value_occurrences`.
/// - `Decimals`: the first event is that of
///   [`crate::DecimalOrderV2Schedule`]. Sizes: `integer_bits`,
///   `decimal_digits`, `scale_expansion` and `value_occurrences`; a bulk
///   schedule pays the digit census first and gates `decimal_digits` on the
///   first alignment grant.
///
/// `reservation` is the single native channel of this entry: it admits the
/// physical blocks and work of the rational and decimal kernels and the work
/// of the integer comparison. A no-op `Reservation` (a type whose `reserve`,
/// `initialize_integer` and `mechanical_work` return `Ok`) is valid for
/// allocation-free comparisons; the no-op does not weaken accounting, because
/// W, S and R come from the cursor, not from the reservation.
#[doc(hidden)]
#[implements("FR-418-AC-2", "FR-418-AC-4")]
pub fn order_numbers_v2(
    operator: OrderingOperator,
    operands: OrderedOperands<'_>,
    cursor: &mut Cursor<'_>,
    pending_for: impl FnMut(u64) -> EventDescriptor,
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<bool, OrderNumbersV2Error> {
    order_with_channel(
        operands,
        true,
        cursor,
        pending_for,
        reservation,
        &mut |_| Ok::<(), Infallible>(()),
    )
    .map(|ordering| operator.holds(ordering))
    .map_err(V2Funded::into_accounting)
}

/// The shared run of every entry: `reservation` and `before` are the two
/// ends of one native channel. The plain entries pass their reservation and a
/// no-op `before`; the funded entries pass a permitting reservation and the
/// caller's `before`, so each request reaches exactly one caller-owned sink.
fn order_with_channel<E>(
    operands: OrderedOperands<'_>,
    retain: bool,
    cursor: &mut Cursor<'_>,
    mut pending_for: impl FnMut(u64) -> EventDescriptor,
    reservation: &mut (impl Reservation + ?Sized),
    before: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
) -> Result<Ordering, V2Funded<E, OrderNumbersV2Error>> {
    let mut sink = Sink::new(before);
    let result = order(
        operands,
        retain,
        cursor,
        &mut pending_for,
        reservation,
        &mut sink,
    );
    sink.finish(result)
}

/// [`order_numbers_v2`] with the caller's native funding as the only native
/// channel; it takes no `Reservation`.
///
/// `before` is shown each native request exactly once, in order and before it
/// executes:
///
/// - `Decimals`: the `sbits` size measurements of each operand before the
///   first grant; then the `Work`, `InitializeInteger` and `Reserve`
///   requests of the digit count of each coefficient (after its paid census
///   grants when bulk), the power of ten, the product and the comparison.
/// - `Rationals`: the cross-product size measurement before the first grant;
///   then the `InitializeInteger`, `Reserve` and `Work` requests of the two
///   cross products. The comparison pass of the products issues no request.
/// - `Integers`: the `Work` requests of the comparison.
///
/// Not issued: the Meter route's per-charge amount construction, charge log
/// and separate operand and arithmetic charge points, which the cursor's
/// grants replace, and the Meter's separate operand-level digit count, which
/// the census of each coefficient already includes.
///
/// # Errors
///
/// - A refusal by `before`, in a measurement or in a kernel request, is
///   [`V2Funded::Funding`] carrying the caller's error unchanged. It is never
///   mapped to a storage or capacity error.
/// - Cursor denial, cancellation and request-shape stops are
///   [`V2Funded::Accounting`] as `Preflight`, `Admission` or
///   `CancellationObserved` of the kind's error.
/// - A native storage or capacity refusal inside a size measurement is
///   `Accounting(OrderNumbersV2Error::Physical)` (decimal and rational
///   measurements); an allocation failure of an admitted block inside a kernel
///   is `Accounting(Decimal(Kernel(..)))` or the rational counterpart.
///
/// Grants already made stay paid, no retention is attempted after a stop and
/// no value is returned.
#[doc(hidden)]
#[implements("FR-418-AC-2", "FR-418-AC-4")]
pub fn order_numbers_v2_with_funding<E>(
    operator: OrderingOperator,
    operands: OrderedOperands<'_>,
    cursor: &mut Cursor<'_>,
    pending_for: impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
) -> Result<bool, V2Funded<E, OrderNumbersV2Error>> {
    order_with_channel(operands, true, cursor, pending_for, &mut Unlimited, before)
        .map(|ordering| operator.holds(ordering))
}

/// Order two exact numbers without retaining the result.
///
/// The grants are those of [`order_numbers_v2`] except the result retention:
/// the semantic sizes ride on the first grant, a bulk schedule pays its
/// blocks, and the owner retains its own value once. The ordering is returned
/// so the owner decides the predicate.
///
/// # Pending-event contract
///
/// The cursor's pending stream ordinal is the first grant's; its kind and
/// phase block are not checked. The schedule's first event is
/// [`order_numbers_unretained_v2_first_event`]. When bulk, the last grant is
/// the last bulk block, which advances the cursor to `next_pending`. When
/// ordinary, the one grant is a [`EventKind::ScalarSize`] event with no phase
/// block, carrying the sizes with `W = 0` and `R = 0`; it commits after the
/// kernel and advances the cursor to `next_pending`. The stream ordinal of
/// `next_pending` is the pending ordinal plus
/// [`order_numbers_unretained_v2_grants`]; any other ordinal stops the last
/// grant as an invalid request. After a denial every earlier grant stays
/// paid.
///
/// `reservation` is the single native channel of this entry, as for
/// [`order_numbers_v2`]; a no-op `Reservation` is valid for allocation-free
/// comparisons and does not weaken accounting, because W, S and R come from
/// the cursor.
#[doc(hidden)]
#[implements("FR-418-AC-2", "FR-418-AC-4")]
pub fn order_numbers_unretained_v2(
    operands: OrderedOperands<'_>,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<Ordering, OrderNumbersV2Error> {
    let mut next = Some(next_pending);
    order_with_channel(
        operands,
        false,
        cursor,
        |_| next.take().expect("the next pending slot is named once"),
        reservation,
        &mut |_| Ok::<(), Infallible>(()),
    )
    .map_err(V2Funded::into_accounting)
}

/// [`order_numbers_unretained_v2`] with the caller's native funding as the
/// only native channel; it takes no `Reservation`. The requests it shows
/// `before`, once each, and its error mapping are those of
/// [`order_numbers_v2_with_funding`].
#[doc(hidden)]
#[implements("FR-418-AC-2", "FR-418-AC-4")]
pub fn order_numbers_unretained_v2_with_funding<E>(
    operands: OrderedOperands<'_>,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
    before: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
) -> Result<Ordering, V2Funded<E, OrderNumbersV2Error>> {
    let mut next = Some(next_pending);
    order_with_channel(
        operands,
        false,
        cursor,
        |_| next.take().expect("the next pending slot is named once"),
        &mut Unlimited,
        before,
    )
}
