// SPDX-License-Identifier: AGPL-3.0-or-later
//! An owned copy of a borrowed [`Value`], [`Rational`] or [`Decimal`] on the
//! shared accounting cursor.
//!
//! A caller that holds a borrowed value and must return an owned one (an
//! operand read, a projection) copies it here instead of calling `Clone`,
//! which funds nothing. The copy is the crate's own `Value::copy_funded` (and
//! the rational and decimal copiers it calls), the code that `Clone` runs with
//! an unlimited policy: this module adds the size plan, the logical grants and
//! the cancellation polls around it, and writes no second copier.
//!
//! What the copy writes. A scalar's heap payload (integer limbs, rational,
//! decimal and quantity parts, text, string, bytes, JSON spelling, identity
//! strings) is copied into fresh storage. A record, tuple, union, option,
//! collection or map node is immutable and shared behind a [`crate::ValueArc`]:
//! the copy takes one more reference, with no heap and no walk of the nested
//! values, exactly as `Clone` does. The copy is equal to the source and has
//! the representation the shared copier produces (a rational keeps its stored
//! numerator and denominator, with no reduction); a scalar copy shares no
//! allocation with the source.
//!
//! The copy retains nothing: the caller owns the returned value, so no
//! `ResultRetention` (R) is requested and the operation consumes no result
//! unit. A caller that retains the copy for its own result requests its R.

// The shared accounting stop types are large, as in `numeric.rs`.
#![allow(clippy::result_large_err)]

use alloc::vec::Vec;
use core::convert::Infallible;
use ix_trace_rs::implements;

use crate::accounting::LimitKind;
use crate::accounting_v2::{
    AdmissionResult, BulkPhase, CancellationStatus, Cursor, EventDescriptor, EventKind,
    GrantRequest, PreflightOutcome, PreflightStop, PreflightToken, SizeIncrement,
};
use crate::bulk_blocks;
use crate::identity::UniverseId;
use crate::reservation::{forward_funding_request, Reservation, ReservationDenied};
use crate::v2_funded::V2Funded;
use crate::value_funding::Funding;
use crate::{
    Decimal, Integer, Quantity, Rational, TextProvenance, Value, ValueFundingError,
    ValueFundingRequest,
};

/// Units one native copy step writes before the next request and poll: the
/// updates of one compute block.
const SLICE_UNITS: usize = 256;
const LIMB_BITS: u64 = 32;

/// Why a value, rational or decimal copy stopped.
///
/// Every variant is an accounting or physical stop of the operation itself. A
/// refusal by the caller's own funding callback is never one of them: it is
/// [`V2Funded::Funding`], carrying the caller's error unchanged.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ValueCopyV2Error {
    /// Cancellation, shape or semantic-size (S) checks stopped the operation
    /// before a grant, or cancellation was already requested on entry.
    Preflight(PreflightStop),
    /// A logical grant was denied, or cancellation was seen while committing
    /// one. The paid prefix stays readable from the cursor.
    Admission(AdmissionResult),
    /// Cancellation was observed between two native steps, or after the last
    /// one; the copy is dropped. The paid grants stay paid.
    CancellationObserved,
    /// A size, block count or stream ordinal does not fit its counter.
    SizeOverflow,
    /// The allocator refused a block or a capacity cannot be represented.
    Physical(ValueFundingError<Infallible>),
    /// The [`Reservation`] given to a non-funded entry refused a request.
    ReservationDenied,
}

/// The size-derived grants of one copy, from stored metadata alone.
///
/// Every field is a function of the value's contents, never of spare capacity
/// or cached images, so equal values plan equally.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ValueCopyV2Schedule {
    /// `ValueOccurrences`: `occ(value)`, the stored node count.
    pub value_occurrences: u64,
    /// `IntegerBits`: the widest integer the copy writes, zero when none.
    pub integer_bits: u64,
    /// `TextInputBytes`: the longest text, string, bytes or JSON spelling the
    /// copy writes, zero when none.
    pub text_input_bytes: u64,
    /// `TextScalars`: a text value's retained scalar count, zero otherwise.
    pub text_scalars: u64,
    /// Heap bytes the copy allocates: the exact-capacity limb storage of each
    /// integer part ([`Integer::copy_footprint`], zero for an inline integer),
    /// the length of each string or byte payload, and the heap an identity payload
    /// writes (owned text and arrays; structural nodes are shared by reference
    /// count and write none).
    pub heap_bytes: u64,
    /// Native copy updates: one per base-2^32 limb (at least one per integer
    /// part) or byte written, the units of the copier's own `Work` requests.
    pub updates: u64,
    /// `BulkCapacity(ValueCopyCapacity)` blocks: `ceil(heap_bytes / 512)` when
    /// bulk, else zero.
    pub capacity_blocks: u64,
    /// `BulkCompute(ValueCopy)` blocks: `ceil(updates / 256)` when bulk, else
    /// zero.
    pub compute_blocks: u64,
}

impl ValueCopyV2Schedule {
    /// Whether the copy is bulk: more than 256 updates or more than 512
    /// bytes. Both thresholds are inclusive for the ordinary treatment.
    #[must_use]
    pub const fn is_bulk(self) -> bool {
        bulk_blocks::is_bulk(self.updates, self.heap_bytes)
    }

    /// One W per capacity and compute block; zero for an ordinary copy.
    #[must_use]
    pub const fn work_grants(self) -> u64 {
        self.capacity_blocks + self.compute_blocks
    }

    /// All grants: the work blocks of a bulk copy, or the one `ScalarSize`
    /// grant (S only, W 0) of an ordinary copy. The owner's continuation is at
    /// the pending ordinal plus this count.
    #[must_use]
    pub const fn grants(self) -> u64 {
        if self.is_bulk() {
            self.work_grants()
        } else {
            1
        }
    }

    /// The kind of the first grant, which carries the sizes.
    #[must_use]
    pub const fn first_event(self) -> EventKind {
        if !self.is_bulk() {
            EventKind::ScalarSize
        } else if self.capacity_blocks > 0 {
            EventKind::BulkCapacity(BulkPhase::ValueCopyCapacity)
        } else {
            EventKind::BulkCompute(BulkPhase::ValueCopy)
        }
    }

    /// The S requests of the first grant in `ScalarLimits` field order:
    /// `IntegerBits` and the text counts only when the copy writes such a
    /// payload, `ValueOccurrences` always.
    #[must_use]
    pub fn sizes(self) -> Vec<SizeIncrement> {
        let mut sizes = Vec::new();
        for (kind, amount) in [
            (LimitKind::IntegerBits, self.integer_bits),
            (LimitKind::TextInputBytes, self.text_input_bytes),
            (LimitKind::TextScalars, self.text_scalars),
        ] {
            if amount > 0 {
                sizes.push(SizeIncrement { kind, amount });
            }
        }
        sizes.push(SizeIncrement {
            kind: LimitKind::ValueOccurrences,
            amount: self.value_occurrences,
        });
        sizes
    }

    /// The kind and phase block of grant `index` of a bulk copy: the capacity
    /// blocks, then the compute blocks.
    fn block(self, index: u64) -> (EventKind, Option<u64>) {
        if index < self.capacity_blocks {
            (
                EventKind::BulkCapacity(BulkPhase::ValueCopyCapacity),
                Some(index),
            )
        } else {
            (
                EventKind::BulkCompute(BulkPhase::ValueCopy),
                Some(index - self.capacity_blocks),
            )
        }
    }
}

/// What the copy writes, accumulated over the root's payload.
#[derive(Default)]
struct Cost {
    bits: u64,
    text_bytes: u64,
    scalars: u64,
    heap: u64,
    updates: u64,
}

impl Cost {
    fn schedule(&self, occurrences: u64) -> ValueCopyV2Schedule {
        let mut schedule = ValueCopyV2Schedule {
            value_occurrences: occurrences,
            integer_bits: self.bits,
            text_input_bytes: self.text_bytes,
            text_scalars: self.scalars,
            heap_bytes: self.heap,
            updates: self.updates,
            capacity_blocks: 0,
            compute_blocks: 0,
        };
        (schedule.capacity_blocks, schedule.compute_blocks) =
            bulk_blocks::blocks(self.updates, self.heap);
        schedule
    }

    fn add(&mut self, bytes: u64, updates: u64) -> Result<(), ValueCopyV2Error> {
        self.heap = self
            .heap
            .checked_add(bytes)
            .ok_or(ValueCopyV2Error::SizeOverflow)?;
        self.updates = self
            .updates
            .checked_add(updates)
            .ok_or(ValueCopyV2Error::SizeOverflow)?;
        Ok(())
    }

    fn integer(&mut self, value: &Integer) -> Result<(), ValueCopyV2Error> {
        let bits = value.magnitude_bits();
        self.bits = self.bits.max(bits);
        let limbs = bits.div_ceil(LIMB_BITS).max(1);
        self.add(count(value.copy_footprint().bytes)?, limbs)
    }

    fn rational(&mut self, value: &Rational) -> Result<(), ValueCopyV2Error> {
        self.integer(value.numerator())?;
        self.integer(value.denominator())
    }

    fn decimal(&mut self, value: &Decimal) -> Result<(), ValueCopyV2Error> {
        self.integer(value.representation().coefficient())?;
        self.integer(value.normalized().coefficient())
    }

    fn quantity(&mut self, value: &Quantity) -> Result<(), ValueCopyV2Error> {
        self.rational(value.magnitude())?;
        self.identity(value.unit().copy_written_bytes())
    }

    /// A string or byte payload of `length` bytes.
    fn text(&mut self, length: usize) -> Result<(), ValueCopyV2Error> {
        let length = count(length)?;
        self.text_bytes = self.text_bytes.max(length);
        self.add(length, length)
    }

    /// An identity payload of `bytes` written bytes.
    fn identity(&mut self, bytes: usize) -> Result<(), ValueCopyV2Error> {
        let bytes = count(bytes)?;
        self.add(bytes, bytes)
    }
}

fn count(length: usize) -> Result<u64, ValueCopyV2Error> {
    u64::try_from(length).map_err(|_| ValueCopyV2Error::SizeOverflow)
}

/// The [`ValueCopyV2Schedule`] of copying `value`, from stored sizes alone.
///
/// The plan reads the root's stored metadata and visits no nested value and no
/// structural node. It charges only the heap the copy writes: a payload is
/// measured by its stored length or limb count, and a node shared by reference
/// count (a record, tuple or collection node, a population, a declared unit,
/// an enum owner or a reference universe node) costs nothing. The plan is
/// constant time except for the stored terms of a compound unit and the
/// stored components of a reference's effective identity, which it sums once
/// each and which are bounded by the stored value itself; it needs no poll.
#[doc(hidden)]
#[implements("FR-418-AC-2")]
pub fn copy_value_v2_schedule(value: &Value) -> Result<ValueCopyV2Schedule, ValueCopyV2Error> {
    let occurrences = value
        .stored_occurrences()
        .ok_or(ValueCopyV2Error::SizeOverflow)?;
    let mut cost = Cost::default();
    match value {
        Value::Integer(integer) => cost.integer(integer)?,
        Value::Rational(rational) => cost.rational(rational)?,
        Value::Decimal(decimal) => cost.decimal(decimal)?,
        Value::Quantity(quantity) => cost.quantity(quantity)?,
        Value::Text(text) => {
            cost.text(text.payload().as_str().len())?;
            if let TextProvenance::SourceLiteral(spelling) = text.payload().provenance() {
                cost.text(spelling.len())?;
            }
            if let Some(retained) = text.retained_storage() {
                cost.text(retained.len())?;
            }
            cost.scalars = text.retained_scalar_count();
        }
        Value::String(text) => cost.text(text.len())?,
        Value::Bytes(bytes) => cost.text(bytes.len())?,
        Value::JsonObject(object) => cost.text(object.canonical_text().len())?,
        Value::ClockReference(reference) => {
            cost.identity(UniverseId::copy_written_bytes().saturating_add(reference.text().len()))?
        }
        Value::Enum(member) => cost.identity(member.variant().copy_written_bytes())?,
        Value::Reference(reference) => cost.identity(
            UniverseId::copy_written_bytes()
                .saturating_add(reference.object_type().copy_written_bytes())
                .saturating_add(reference.object().as_str().len()),
        )?,
        // Scalars with no heap, and shared nodes copied by reference count.
        Value::UnavailableSequenceOccurrence
        | Value::Boolean(_)
        | Value::Float(_)
        | Value::Uuid(_)
        | Value::Timestamp(_)
        | Value::Population(_)
        | Value::Option(_)
        | Value::Composite(_)
        | Value::Union(_)
        | Value::Collection(_)
        | Value::Map(_) => {}
    }
    Ok(cost.schedule(occurrences))
}

/// The [`ValueCopyV2Schedule`] of copying one [`Integer`]: the single rule of
/// the integer copy entries ([`copy_value_v2`] of an integer and
/// [`crate::reserve_integer_copy_v2`]), so both charge the same W.
pub(crate) fn copy_integer_v2_schedule(
    value: &Integer,
) -> Result<ValueCopyV2Schedule, ValueCopyV2Error> {
    let mut cost = Cost::default();
    cost.integer(value)?;
    Ok(cost.schedule(1))
}

/// The [`ValueCopyV2Schedule`] of copying `value` as a [`Rational`]: both
/// parts in one schedule, one size gate on the pair, one occurrence.
#[doc(hidden)]
#[implements("FR-418-AC-2")]
pub fn copy_rational_v2_schedule(
    value: &Rational,
) -> Result<ValueCopyV2Schedule, ValueCopyV2Error> {
    let mut cost = Cost::default();
    cost.rational(value)?;
    Ok(cost.schedule(1))
}

/// The [`ValueCopyV2Schedule`] of copying `value` as a [`Decimal`]: the
/// retained and the normalized coefficient in one schedule, one occurrence.
#[doc(hidden)]
#[implements("FR-418-AC-2")]
pub fn copy_decimal_v2_schedule(value: &Decimal) -> Result<ValueCopyV2Schedule, ValueCopyV2Error> {
    let mut cost = Cost::default();
    cost.decimal(value)?;
    Ok(cost.schedule(1))
}

/// Copy `value` through the caller's cursor, asking `reservation` before each
/// native request, with no result retention.
///
/// This is [`copy_value_v2_with_funding`] with a [`Reservation`] as the native
/// policy: a refusal by it is [`ValueCopyV2Error::ReservationDenied`]. The
/// grants, the pending-event contract and the cancellation points are those of
/// [`copy_value_v2_with_funding`].
#[doc(hidden)]
#[implements("FR-418-AC-2")]
pub fn copy_value_v2(
    value: &Value,
    cursor: &mut Cursor<'_>,
    pending_for: impl FnMut(u64) -> EventDescriptor,
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<Value, ValueCopyV2Error> {
    let mut before = |request: ValueFundingRequest| forward_funding_request(reservation, request);
    unfunded(copy_value_v2_with_funding(
        value,
        cursor,
        pending_for,
        &mut before,
    ))
}

/// Copy `value` through the caller's cursor and native funding, with no
/// result retention.
///
/// The returned value equals `value` and has the representation of
/// `Value::clone`; the native copy is the one `Clone` runs, so a scalar's heap
/// payload is fresh storage and a record, tuple, union, option, collection or
/// map node is shared by reference count. The caller owns the copy: no R is
/// requested.
///
/// # Grants
///
/// The plan is [`copy_value_v2_schedule`]. An *ordinary* copy (at most 256
/// updates and 512 bytes) makes one `ScalarSize` grant carrying the S sizes
/// with W 0, before the native copy, and commits it after the copy. A *bulk*
/// copy grants, before the copy, one W per capacity block
/// (`BulkCapacity(ValueCopyCapacity)`, one per started 512 bytes) and then one
/// W per compute block (`BulkCompute(ValueCopy)`, one per started 256
/// updates); the S sizes ride on the first. A size over its limit denies the
/// first grant ([`ValueCopyV2Error::Preflight`]) before any work or
/// allocation; a denied block is [`ValueCopyV2Error::Admission`].
///
/// # Pending-event contract
///
/// The cursor may be pending at any event kind; each grant is recorded at
/// the schedule's own kind and block at the pending stream ordinal and locus,
/// and only an ordinal mismatch is an error. `pending_for(n)` is called once,
/// before the first grant, with `n` the pending ordinal plus
/// [`ValueCopyV2Schedule::grants`], and returns the owner's next event: the
/// last grant advances the cursor to it. Inner pending events are built by
/// the operation with the pending locus. It is not called when the operation
/// stops on entry.
///
/// # Native requests and stops
///
/// Every native request of the copier reaches `before` once, in execution
/// order and before it takes effect: a `Work { 1 }` for the root, then those
/// of the payload's copier (reserve, initialize, work). A refusal is
/// [`V2Funded::Funding`] carrying the caller's error unchanged; the grants
/// already made stay paid, an ordinary copy's one grant is not committed, and
/// no value is returned. Every other stop is [`V2Funded::Accounting`] with a
/// [`ValueCopyV2Error`]: cancellation on entry before anything is consumed
/// (`Preflight`), at a grant (`Preflight` or `Admission`), before every native
/// request, and once after the last one (`CancellationObserved`).
///
/// A single native request is one uninterruptible native step: the copier
/// writes a string, byte or limb payload with one copy after its one `Work`
/// request, so cancellation is observed between payloads, not inside one.
#[doc(hidden)]
#[implements("FR-418-AC-2")]
pub fn copy_value_v2_with_funding<E>(
    value: &Value,
    cursor: &mut Cursor<'_>,
    pending_for: impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
) -> Result<Value, V2Funded<E, ValueCopyV2Error>> {
    copy_with(
        || copy_value_v2_schedule(value),
        cursor,
        pending_for,
        before,
        |funding| value.copy_funded(funding),
    )
}

/// Copy `value` through the caller's cursor, asking `reservation` before each
/// native request, with no result retention: [`copy_rational_v2_with_funding`]
/// with a [`Reservation`] as the native policy.
#[doc(hidden)]
#[implements("FR-418-AC-2")]
pub fn copy_rational_v2(
    value: &Rational,
    cursor: &mut Cursor<'_>,
    pending_for: impl FnMut(u64) -> EventDescriptor,
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<Rational, ValueCopyV2Error> {
    let mut before = |request: ValueFundingRequest| forward_funding_request(reservation, request);
    unfunded(copy_rational_v2_with_funding(
        value,
        cursor,
        pending_for,
        &mut before,
    ))
}

/// Copy a borrowed [`Rational`] into an owned one through the caller's cursor
/// and native funding, with no result retention.
///
/// The copy keeps the stored numerator and denominator exactly: nothing is
/// reduced and no greatest common divisor is run, so the only W is the copy
/// schedule. Both integer parts are one schedule
/// ([`copy_rational_v2_schedule`]): one size gate on the pair (`IntegerBits`
/// the wider part, `ValueOccurrences` 1), one bulk decision on their total
/// bytes and limbs, and one set of capacity and compute blocks. The grants,
/// pending-event contract, stops and cancellation points are those of
/// [`copy_value_v2_with_funding`]; the native requests are the rational's
/// `Work { 1 }` and then each part's limb work, initialization and reserve.
#[doc(hidden)]
#[implements("FR-418-AC-2")]
pub fn copy_rational_v2_with_funding<E>(
    value: &Rational,
    cursor: &mut Cursor<'_>,
    pending_for: impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
) -> Result<Rational, V2Funded<E, ValueCopyV2Error>> {
    copy_with(
        || copy_rational_v2_schedule(value),
        cursor,
        pending_for,
        before,
        |funding| funding.copy_rational(value),
    )
}

/// Copy `value` through the caller's cursor, asking `reservation` before each
/// native request, with no result retention: [`copy_decimal_v2_with_funding`]
/// with a [`Reservation`] as the native policy.
#[doc(hidden)]
#[implements("FR-418-AC-2")]
pub fn copy_decimal_v2(
    value: &Decimal,
    cursor: &mut Cursor<'_>,
    pending_for: impl FnMut(u64) -> EventDescriptor,
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<Decimal, ValueCopyV2Error> {
    let mut before = |request: ValueFundingRequest| forward_funding_request(reservation, request);
    unfunded(copy_decimal_v2_with_funding(
        value,
        cursor,
        pending_for,
        &mut before,
    ))
}

/// Copy a borrowed [`Decimal`] into an owned one through the caller's cursor
/// and native funding, with no result retention. Both stored coefficients and
/// scales are kept as they are, nothing is renormalized, and the two
/// coefficients are one schedule ([`copy_decimal_v2_schedule`]); the contract
/// is that of [`copy_rational_v2_with_funding`].
#[doc(hidden)]
#[implements("FR-418-AC-2")]
pub fn copy_decimal_v2_with_funding<E>(
    value: &Decimal,
    cursor: &mut Cursor<'_>,
    pending_for: impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
) -> Result<Decimal, V2Funded<E, ValueCopyV2Error>> {
    copy_with(
        || copy_decimal_v2_schedule(value),
        cursor,
        pending_for,
        before,
        |funding| funding.copy_decimal(value),
    )
}

/// The accounting error of an operation whose only funding is a reservation.
fn unfunded<T>(
    result: Result<T, V2Funded<ReservationDenied, ValueCopyV2Error>>,
) -> Result<T, ValueCopyV2Error> {
    match result {
        Ok(copy) => Ok(copy),
        Err(V2Funded::Accounting(error)) => Err(error),
        Err(V2Funded::Funding(ReservationDenied)) => Err(ValueCopyV2Error::ReservationDenied),
    }
}

/// The grants, the polled native copy and the commit of every copy entry.
fn copy_with<T, E>(
    plan: impl FnOnce() -> Result<ValueCopyV2Schedule, ValueCopyV2Error>,
    cursor: &mut Cursor<'_>,
    mut pending_for: impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
    copy: impl FnOnce(&mut Funding<'_, Stop<E>>) -> Result<T, ValueFundingError<Stop<E>>>,
) -> Result<T, V2Funded<E, ValueCopyV2Error>> {
    if let Some(record) = cursor.observe_cancellation() {
        return Err(V2Funded::Accounting(ValueCopyV2Error::Preflight(
            PreflightStop::Cancelled(CancellationStatus {
                policy: record.policy,
                cause: record.cause,
                paid: record.paid,
            }),
        )));
    }
    let schedule = plan().map_err(V2Funded::Accounting)?;
    let pending = cursor.pending().clone();
    let last = pending
        .stream_ordinal
        .checked_add(schedule.grants())
        .ok_or(V2Funded::Accounting(ValueCopyV2Error::SizeOverflow))?;
    let continuation = pending_for(last);
    let accounting = V2Funded::Accounting;
    let token = if schedule.is_bulk() {
        grant_blocks(cursor, schedule, &pending, continuation).map_err(accounting)?;
        None
    } else {
        let request = GrantRequest {
            event: EventDescriptor {
                kind: EventKind::ScalarSize,
                stream_ordinal: pending.stream_ordinal,
                phase_block: None,
                locus: pending.locus.clone(),
            },
            next_pending: continuation,
            work: 0,
            results: 0,
            projection: 0,
            sizes: schedule.sizes(),
        };
        match cursor.preflight(request) {
            PreflightOutcome::Ready(token) => Some(token),
            PreflightOutcome::Stopped(stop) => {
                return Err(accounting(ValueCopyV2Error::Preflight(stop)))
            }
        }
    };
    let copied = run_copy(cursor, before, copy)?;
    commit_ordinary(cursor, token).map_err(accounting)?;
    Ok(copied)
}

fn commit_ordinary(
    cursor: &mut Cursor<'_>,
    token: Option<PreflightToken>,
) -> Result<(), ValueCopyV2Error> {
    match token.map(|token| cursor.commit(token)) {
        None | Some(AdmissionResult::Granted(_)) => Ok(()),
        Some(stopped) => Err(ValueCopyV2Error::Admission(stopped)),
    }
}

/// Grant every capacity then compute block of a bulk copy, the sizes riding on
/// the first, the last ending at `continuation`.
fn grant_blocks(
    cursor: &mut Cursor<'_>,
    schedule: ValueCopyV2Schedule,
    pending: &EventDescriptor,
    continuation: EventDescriptor,
) -> Result<(), ValueCopyV2Error> {
    let total = schedule.work_grants();
    let mut sizes = Some(schedule.sizes());
    let mut continuation = Some(continuation);
    for index in 0..total {
        let ordinal = pending
            .stream_ordinal
            .checked_add(index)
            .ok_or(ValueCopyV2Error::SizeOverflow)?;
        let descriptor = |index: u64, ordinal: u64| {
            let (kind, phase_block) = schedule.block(index);
            EventDescriptor {
                kind,
                stream_ordinal: ordinal,
                phase_block,
                locus: pending.locus.clone(),
            }
        };
        let next_pending = if index + 1 < total {
            descriptor(index + 1, ordinal + 1)
        } else {
            continuation.take().ok_or(ValueCopyV2Error::SizeOverflow)?
        };
        let request = GrantRequest {
            event: descriptor(index, ordinal),
            next_pending,
            work: 1,
            results: 0,
            projection: 0,
            sizes: sizes.take().unwrap_or_default(),
        };
        let token = match cursor.preflight(request) {
            PreflightOutcome::Ready(token) => token,
            PreflightOutcome::Stopped(stop) => return Err(ValueCopyV2Error::Preflight(stop)),
        };
        match cursor.commit(token) {
            AdmissionResult::Granted(_) => {}
            stopped => return Err(ValueCopyV2Error::Admission(stopped)),
        }
    }
    Ok(())
}

/// Why the native copier stopped inside the polling policy.
enum Stop<E> {
    Caller(E),
    Cancelled,
}

/// Run the shared copier with every request polled for cancellation first and
/// shown to the caller's `before` next.
fn run_copy<T, E>(
    cursor: &mut Cursor<'_>,
    before: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
    copy: impl FnOnce(&mut Funding<'_, Stop<E>>) -> Result<T, ValueFundingError<Stop<E>>>,
) -> Result<T, V2Funded<E, ValueCopyV2Error>> {
    let result = {
        let mut gate = |request: ValueFundingRequest| {
            if cursor.observe_cancellation().is_some() {
                return Err(Stop::Cancelled);
            }
            before(request).map_err(Stop::Caller)
        };
        let mut funding = Funding::new(&mut gate);
        funding.slice = Some(SLICE_UNITS);
        copy(&mut funding)
    };
    let copied = match result {
        Ok(copied) => copied,
        Err(ValueFundingError::Policy(Stop::Caller(error))) => {
            return Err(V2Funded::Funding(error))
        }
        Err(ValueFundingError::Policy(Stop::Cancelled)) => {
            return Err(V2Funded::Accounting(ValueCopyV2Error::CancellationObserved))
        }
        Err(ValueFundingError::Allocation { requested }) => {
            return Err(V2Funded::Accounting(ValueCopyV2Error::Physical(
                ValueFundingError::Allocation { requested },
            )))
        }
        Err(ValueFundingError::Capacity { requested }) => {
            return Err(V2Funded::Accounting(ValueCopyV2Error::Physical(
                ValueFundingError::Capacity { requested },
            )))
        }
    };
    if cursor.observe_cancellation().is_some() {
        return Err(V2Funded::Accounting(ValueCopyV2Error::CancellationObserved));
    }
    Ok(copied)
}
