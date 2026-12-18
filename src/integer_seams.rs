// SPDX-License-Identifier: AGPL-3.0-or-later
//! Cursor-funded seams that an owning route needs of an integer and that
//! retain no result: its decimal digit census and an exact copy of it.
//!
//! Both entries admit every grant on the caller's cursor and end at the
//! pending event the owner names, so the owner retains once. Neither pays a
//! `ResultRetention` grant. The cursor may be pending at any event kind; each
//! grant is recorded at its schedule's own kind and phase block at the
//! pending ordinal and locus, and only the ordinal of the pending event must
//! be the grant's.

// The shared accounting stop types are large, as in `numeric.rs`.
#![allow(clippy::result_large_err)]

use alloc::vec::Vec;
use ix_trace_rs::implements;

use crate::accounting::LimitKind;
use crate::accounting_v2::{
    AdmissionResult, BulkPhase, CancellationStatus, Cursor, EventDescriptor, EventKind,
    GrantRequest, PreflightOutcome, PreflightStop, SizeIncrement,
};
use crate::bulk_blocks;
use crate::identity_copy::IdentityCopyError;
use crate::integer::{Integer, IntegerReserveError};
use crate::rational_unretained::FundedReservation;
use crate::reservation::{forward_funding_request, Reservation, Unlimited};
use crate::v2_funded::V2Funded;
use crate::value_funding::Funding;
use crate::ValueFundingRequest;

/// Bounded physical work between two cancellation polls: the updates one
/// compute block grants.
const POLL_INTERVAL: u64 = bulk_blocks::COMPUTE_BLOCK_UPDATES;
/// `log10(2)` rounded up to five places: the digit count of a `b`-bit value is
/// at most `floor(b * 30103 / 100000) + 1`.
const LOG10_2_UP: u128 = 30_103;
const LOG10_2_SCALE: u128 = 100_000;
/// Bytes of one base-10^9 radix chunk of the census.
const CHUNK_BYTES: u64 = 4;

/// Failure of a cursor-funded integer seam.
#[doc(hidden)]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum IntegerSeamV2Error {
    /// Cancellation, a semantic-size denial or a request-shape failure stopped
    /// the operation before a grant committed.
    Preflight(PreflightStop),
    /// A logical grant was denied or cancelled while committing.
    Admission(AdmissionResult),
    /// Cancellation was observed between grants and the kernel, or at a
    /// bounded physical request of the kernel. The unspent slot is the
    /// cursor's pending descriptor.
    CancellationObserved,
    /// The reservation denied a physical request, or the actual allocation of
    /// a block the schedule admitted failed.
    Kernel(IntegerReserveError),
    /// The size-derived reference envelope or a counter amount overflowed.
    SizeOverflow,
}

/// The grants of one seam, in event order.
struct Step {
    kind: EventKind,
    block: Option<u64>,
    work: u64,
    sizes: Vec<SizeIncrement>,
}

/// One size gate at `ScalarSize`, then `capacity` blocks of `capacity_kind`
/// and `compute` blocks of `compute_kind`, one W each.
fn steps(
    sizes: Vec<SizeIncrement>,
    capacity: (EventKind, u64),
    compute: (EventKind, u64),
) -> impl Iterator<Item = Step> {
    let block = |(kind, count): (EventKind, u64)| {
        (0..count).map(move |block| Step {
            kind,
            block: Some(block),
            work: 1,
            sizes: Vec::new(),
        })
    };
    core::iter::once(Step {
        kind: EventKind::ScalarSize,
        block: None,
        work: 0,
        sizes,
    })
    .chain(block(capacity))
    .chain(block(compute))
}

/// Commit every step on `cursor`; the last step ends at `last_next`.
fn grant_steps(
    cursor: &mut Cursor<'_>,
    steps: impl Iterator<Item = Step>,
    last_next: EventDescriptor,
) -> Result<(), IntegerSeamV2Error> {
    let mut steps = steps.peekable();
    while let Some(step) = steps.next() {
        let pending = cursor.pending().clone();
        let following = match steps.peek() {
            Some(next) => EventDescriptor {
                kind: next.kind,
                stream_ordinal: pending
                    .stream_ordinal
                    .checked_add(1)
                    .ok_or(IntegerSeamV2Error::SizeOverflow)?,
                phase_block: next.block,
                locus: pending.locus.clone(),
            },
            None => last_next.clone(),
        };
        let token = match cursor.preflight(GrantRequest {
            event: EventDescriptor {
                kind: step.kind,
                stream_ordinal: pending.stream_ordinal,
                phase_block: step.block,
                locus: pending.locus.clone(),
            },
            next_pending: following,
            work: step.work,
            results: 0,
            projection: 0,
            sizes: step.sizes,
        }) {
            PreflightOutcome::Ready(token) => token,
            PreflightOutcome::Stopped(stop) => return Err(IntegerSeamV2Error::Preflight(stop)),
        };
        match cursor.commit(token) {
            AdmissionResult::Granted(_) => {}
            stopped => return Err(IntegerSeamV2Error::Admission(stopped)),
        }
    }
    Ok(())
}

/// The descriptor of the next ScalarSize event after the pending one.
fn scalar_after(cursor: &Cursor<'_>) -> Result<EventDescriptor, IntegerSeamV2Error> {
    let pending = cursor.pending();
    Ok(EventDescriptor {
        kind: EventKind::ScalarSize,
        stream_ordinal: pending
            .stream_ordinal
            .checked_add(1)
            .ok_or(IntegerSeamV2Error::SizeOverflow)?,
        phase_block: None,
        locus: pending.locus.clone(),
    })
}

pub(crate) fn cancellation_status(cursor: &mut Cursor<'_>) -> Option<CancellationStatus> {
    cursor
        .observe_cancellation()
        .map(|record| CancellationStatus {
            policy: record.policy,
            cause: record.cause,
            paid: record.paid,
        })
}

/// Why a physical kernel stopped.
enum Stop {
    Cancelled,
    Denied,
}

/// Run `kernel` over a [`Funding`] that shows each native request to
/// `reservation` and polls the cursor's cancellation at every reserve and
/// initialization and after every [`POLL_INTERVAL`] work units.
fn run_kernel<T>(
    cursor: &mut Cursor<'_>,
    reservation: &mut dyn Reservation,
    kernel: impl FnOnce(&mut Funding<'_, Stop>) -> Result<T, IdentityCopyError<Stop>>,
) -> Result<T, IntegerSeamV2Error> {
    let mut since_poll = 0_u64;
    let mut poll = |request: ValueFundingRequest| {
        let due = match request {
            ValueFundingRequest::Work { units } => {
                since_poll = since_poll.saturating_add(units);
                if since_poll >= POLL_INTERVAL {
                    since_poll %= POLL_INTERVAL;
                    true
                } else {
                    false
                }
            }
            _ => true,
        };
        if due && cursor.observe_cancellation().is_some() {
            return Err(Stop::Cancelled);
        }
        forward_funding_request(reservation, request).map_err(|_| Stop::Denied)
    };
    let mut funding = Funding::new(&mut poll);
    // A copy writes in steps of one poll interval, so a request and a poll
    // come at least every 256 units.
    funding.slice = Some(POLL_INTERVAL as usize);
    match kernel(&mut funding) {
        Ok(value) => Ok(value),
        Err(IdentityCopyError::Policy(Stop::Cancelled)) => {
            Err(IntegerSeamV2Error::CancellationObserved)
        }
        Err(IdentityCopyError::Policy(Stop::Denied)) => {
            Err(IntegerSeamV2Error::Kernel(IntegerReserveError::Denied))
        }
        Err(IdentityCopyError::Allocation { requested }) => Err(IntegerSeamV2Error::Kernel(
            IntegerReserveError::Allocation { requested },
        )),
        Err(IdentityCopyError::Capacity { .. }) => Err(IntegerSeamV2Error::SizeOverflow),
    }
}

/// The decimal digit count of `value`, run on the caller's reservation with
/// cancellation polled at every request and every 256 work units. The caller
/// has paid the census grants before the call.
pub(crate) fn census_digits(
    value: &Integer,
    cursor: &mut Cursor<'_>,
    reservation: &mut dyn Reservation,
) -> Result<u64, IntegerSeamV2Error> {
    run_kernel(cursor, reservation, |funding| {
        value.decimal_digits_funded(funding)
    })
}

fn observe_before_plan(cursor: &mut Cursor<'_>) -> Result<(), IntegerSeamV2Error> {
    match cancellation_status(cursor) {
        Some(status) => Err(IntegerSeamV2Error::Preflight(PreflightStop::Cancelled(
            status,
        ))),
        None => Ok(()),
    }
}

/// The reference envelope of the decimal digit census of an integer of `bits`
/// magnitude bits: `(updates, bytes)`, derived from the bit width alone in
/// constant time. An owner that sizes a count of digits before any work uses
/// it as the bound on the census it will pay for.
///
/// The conversion adds the limbs of the magnitude, most significant first,
/// into base-10^9 chunks. For `l` limbs whose top limb has `t` bits, after
/// `k` limbs the value has at most `t + 32 (k - 1)` bits and so at most
/// `c_k = ceil((floor(bits * 30103 / 100000) + 1) / 9)` chunks. The work is
/// exactly `2 + l + sum(c_k)` update units, bounded by
/// `2 + 2 l + ceil(30103 * (l t + 16 l (l - 1)) / 900000)`; the chunk storage
/// is at most `4 * c_l` bytes. Zero is two updates and no storage.
///
/// # Errors
///
/// [`IntegerSeamV2Error::SizeOverflow`] if a counter overflows.
pub(crate) fn census_envelope(bits: u64) -> Result<(u64, u64), IntegerSeamV2Error> {
    let overflow = || IntegerSeamV2Error::SizeOverflow;
    if bits == 0 {
        return Ok((2, 0));
    }
    let limbs = u128::from(bits.div_ceil(32));
    let top = u128::from(bits) - 32 * (limbs - 1);
    let prefix_bits = limbs
        .checked_mul(top)
        .and_then(|head| head.checked_add(16u128.checked_mul(limbs)?.checked_mul(limbs - 1)?))
        .ok_or_else(overflow)?;
    let chunk_sum = LOG10_2_UP
        .checked_mul(prefix_bits)
        .ok_or_else(overflow)?
        .div_ceil(900_000);
    let work = 2u128
        .checked_add(limbs.checked_mul(2).ok_or_else(overflow)?)
        .and_then(|work| work.checked_add(chunk_sum))
        .ok_or_else(overflow)?;
    let digits = u128::from(bits) * LOG10_2_UP / LOG10_2_SCALE + 1;
    let bytes = digits.div_ceil(9) * u128::from(CHUNK_BYTES);
    Ok((
        u64::try_from(work).map_err(|_| overflow())?,
        u64::try_from(bytes).map_err(|_| overflow())?,
    ))
}

/// The size-derived schedule of the decimal digit census of one integer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IntegerDecimalDigitsV2Schedule {
    /// `IntegerBits` of the size gate: the integer's magnitude bits.
    pub bits: u64,
    /// Capacity blocks (512 bytes of radix chunks each), one W each; zero in
    /// an ordinary schedule.
    pub capacity_blocks: u64,
    /// Compute blocks (256 updates each), one W each; zero in an ordinary
    /// schedule.
    pub compute_blocks: u64,
}

impl IntegerDecimalDigitsV2Schedule {
    /// The size-derived schedule of `value`'s census.
    ///
    /// The envelope is that of [`census_envelope`]: `2 + l + sum(c_k)` update
    /// units over at most `4 * c_l` bytes of chunk storage. The schedule is
    /// bulk when the work exceeds 256 updates or the storage 512 bytes, and
    /// then, as for every bulk schedule, grants `ceil(bytes / 512)` capacity
    /// blocks and `ceil(work / 256)` compute blocks.
    ///
    /// # Errors
    ///
    /// [`IntegerSeamV2Error::SizeOverflow`] if a counter overflows.
    pub fn of(value: &Integer) -> Result<Self, IntegerSeamV2Error> {
        let bits = value.magnitude_bits();
        let (work, bytes) = census_envelope(bits)?;
        let (capacity_blocks, compute_blocks) = bulk_blocks::blocks(work, bytes);
        Ok(Self {
            bits,
            capacity_blocks,
            compute_blocks,
        })
    }

    /// W of the whole census: one per capacity and compute block.
    #[must_use]
    pub fn work_grants(&self) -> u64 {
        self.capacity_blocks.saturating_add(self.compute_blocks)
    }

    /// Grants of the census: the size gate, the blocks and the digit-count
    /// size grant.
    #[must_use]
    pub fn grants(&self) -> u64 {
        self.work_grants().saturating_add(2)
    }
}

/// The decimal digit count of `value` (`digits(x)`, with zero one digit)
/// through the caller's accounting cursor, without retaining a result.
///
/// # Event stream
///
/// The cursor may be pending at any event kind; its ordinal `p` is that of
/// the first grant. The operation consumes, in order:
///
/// 1. `ScalarSize` S at `p`: `IntegerBits = magnitude_bits(value)`, W 0. A
///    size denial returns [`IntegerSeamV2Error::Preflight`] before any work.
/// 2. In a bulk schedule only (see [`IntegerDecimalDigitsV2Schedule::of`]):
///    `BulkCapacity(IntegerDecimalCapacity)` blocks `0..c` and then
///    `BulkCompute(IntegerDecimal)` blocks `0..w`, one W each, all before the
///    conversion runs.
/// 3. The exact conversion, which polls cancellation at every reserve and
///    initialization and every 256 work units.
/// 4. `ScalarSize` S: `DecimalDigits = digits(value)`, W 0, the amount the
///    owner's Meter census charges. A denial returns the preflight stop with
///    every earlier grant paid and no count.
///
/// There are `2 + c + w` grants, at ordinals `p ..= p + 1 + c + w`;
/// `pending_for(n)` is called once, for the descriptor of ordinal
/// `n = p + 2 + c + w` that follows the last grant, which is the owner's
/// continuation. No result unit is consumed (R = 0).
///
/// # Errors
///
/// [`IntegerSeamV2Error`]: cancellation before planning is a `Preflight`
/// cancelled stop with nothing paid.
#[doc(hidden)]
#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
pub fn integer_decimal_digits_v2(
    value: &Integer,
    cursor: &mut Cursor<'_>,
    pending_for: impl FnMut(u64) -> EventDescriptor,
) -> Result<u64, IntegerSeamV2Error> {
    decimal_digits_reserved(value, cursor, pending_for, &mut Unlimited)
}

/// [`integer_decimal_digits_v2`] with the caller's native funding.
///
/// Every native request of the conversion reaches `before` exactly once, in
/// execution order and before it takes effect: one `Work` per update unit, an
/// `InitializeInteger` and a `Reserve` for each new radix chunk, and the
/// closing work unit. A refusal by `before` is [`V2Funded::Funding`] carrying
/// the caller's error unchanged, with the grants already made paid and no
/// count; every other stop is [`V2Funded::Accounting`]. The grants, the
/// pending contract and the cancellation points are those of
/// [`integer_decimal_digits_v2`].
#[doc(hidden)]
#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9", "FR-418-AC-11")]
pub fn integer_decimal_digits_v2_with_funding<E>(
    value: &Integer,
    cursor: &mut Cursor<'_>,
    pending_for: impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
) -> Result<u64, V2Funded<E, IntegerSeamV2Error>> {
    let mut funded = FundedReservation {
        before,
        refusal: None,
    };
    let result = decimal_digits_reserved(value, cursor, pending_for, &mut funded);
    funded.finish(result)
}

fn decimal_digits_reserved(
    value: &Integer,
    cursor: &mut Cursor<'_>,
    mut pending_for: impl FnMut(u64) -> EventDescriptor,
    reservation: &mut dyn Reservation,
) -> Result<u64, IntegerSeamV2Error> {
    observe_before_plan(cursor)?;
    let schedule = IntegerDecimalDigitsV2Schedule::of(value)?;
    let digits_gate = scalar_after_blocks(cursor, schedule.work_grants())?;
    grant_steps(
        cursor,
        steps(
            alloc::vec![SizeIncrement {
                kind: LimitKind::IntegerBits,
                amount: schedule.bits,
            }],
            (
                EventKind::BulkCapacity(BulkPhase::IntegerDecimalCapacity),
                schedule.capacity_blocks,
            ),
            (
                EventKind::BulkCompute(BulkPhase::IntegerDecimal),
                schedule.compute_blocks,
            ),
        ),
        digits_gate,
    )?;
    if cancellation_status(cursor).is_some() {
        return Err(IntegerSeamV2Error::CancellationObserved);
    }
    let digits = census_digits(value, cursor, reservation)?;
    let next = pending_for(
        cursor
            .pending()
            .stream_ordinal
            .checked_add(1)
            .ok_or(IntegerSeamV2Error::SizeOverflow)?,
    );
    grant_steps(
        cursor,
        steps(
            alloc::vec![SizeIncrement {
                kind: LimitKind::DecimalDigits,
                amount: digits,
            }],
            (EventKind::ScalarSize, 0),
            (EventKind::ScalarSize, 0),
        ),
        next,
    )?;
    Ok(digits)
}

/// The descriptor of the ScalarSize event that follows `blocks` block grants
/// after the pending event: pending ordinal + 1 + `blocks`.
fn scalar_after_blocks(
    cursor: &Cursor<'_>,
    blocks: u64,
) -> Result<EventDescriptor, IntegerSeamV2Error> {
    let mut event = scalar_after(cursor)?;
    event.stream_ordinal = event
        .stream_ordinal
        .checked_add(blocks)
        .ok_or(IntegerSeamV2Error::SizeOverflow)?;
    Ok(event)
}

/// The size-derived schedule of an exact copy of one integer.
///
/// It is the one integer copy rule of the crate, shared with
/// [`crate::copy_value_v2`] of an integer value: the same bulk decision, the
/// same capacity blocks and the same compute blocks, so the same integer
/// costs the same W through either entry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IntegerCopyV2Schedule {
    /// `IntegerBits` of the size gate: the integer's magnitude bits.
    pub bits: u64,
    /// Payload bytes the copy reserves: `4 * limbs`, zero for an inline value.
    pub bytes: u64,
    /// Native copy updates: one per base-2^32 limb, at least one.
    pub updates: u64,
    /// Capacity blocks, one W each: `ceil(bytes / 512)` when the copy is
    /// bulk, else none.
    pub capacity_blocks: u64,
    /// Compute blocks, one W each: `ceil(updates / 256)` when the copy is
    /// bulk, else none.
    pub compute_blocks: u64,
}

impl IntegerCopyV2Schedule {
    /// The schedule of copying `value`: more than 256 updates or more than
    /// 512 bytes is bulk (both inclusive for the ordinary treatment).
    ///
    /// # Errors
    ///
    /// [`IntegerSeamV2Error::SizeOverflow`] if the payload size is not a
    /// `u64`.
    pub fn of(value: &Integer) -> Result<Self, IntegerSeamV2Error> {
        let schedule = crate::value_copy::copy_integer_v2_schedule(value)
            .map_err(|_| IntegerSeamV2Error::SizeOverflow)?;
        Ok(Self {
            bits: schedule.integer_bits,
            bytes: schedule.heap_bytes,
            updates: schedule.updates,
            capacity_blocks: schedule.capacity_blocks,
            compute_blocks: schedule.compute_blocks,
        })
    }

    /// W of the whole copy: one per capacity and compute block.
    #[must_use]
    pub fn work_grants(&self) -> u64 {
        self.capacity_blocks.saturating_add(self.compute_blocks)
    }

    /// Grants of the copy: the size gate and the work blocks.
    #[must_use]
    pub fn grants(&self) -> u64 {
        self.work_grants().saturating_add(1)
    }
}

/// An exact copy of `value` allocated through the owner's reservation, with
/// the grants on the caller's cursor and no result retention.
///
/// # Event stream
///
/// The cursor may be pending at any event kind; its ordinal `p` is that of
/// the first grant. The operation consumes, in order:
///
/// 1. `ScalarSize` S at `p`: `IntegerBits = magnitude_bits(value)`, W 0, so a
///    size denial returns [`IntegerSeamV2Error::Preflight`] before the copy.
/// 2. In a bulk schedule only (more than 256 updates or 512 bytes; see
///    [`IntegerCopyV2Schedule::of`]): `BulkCapacity(IntegerCopyCapacity)`
///    blocks `0..c`, `c = ceil(bytes / 512)`, then
///    `BulkCompute(IntegerCopy)` blocks `0..w`, `w = ceil(limbs / 256)`, one W
///    each. The same integer is charged the same W by
///    [`crate::copy_value_v2`].
/// 3. The exact copy. A value outside the `i128` range first requests one
///    `Reserve` of `4 * limbs` bytes, then writes in slices of at most 256
///    limbs, each slice preceded by one `Work` and one `InitializeInteger`
///    of its own units. An inline value is one `Work` and one
///    `InitializeInteger(0, 1)`. Each request is shown to `reservation`
///    before it takes effect, and cancellation is polled at every
///    request, so a cancelled copy stops within 256 further units.
///
/// There are `1 + c + w` grants at ordinals `p ..= p + c + w`;
/// `pending_for(n)` is called once, for `n = p + 1 + c + w`, the owner's
/// continuation. No result unit is consumed (R = 0).
#[doc(hidden)]
#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
pub fn reserve_integer_copy_v2(
    value: &Integer,
    cursor: &mut Cursor<'_>,
    pending_for: impl FnMut(u64) -> EventDescriptor,
    reservation: &mut dyn Reservation,
) -> Result<Integer, IntegerSeamV2Error> {
    copy_reserved(value, cursor, pending_for, reservation)
}

/// [`reserve_integer_copy_v2`] with the caller's native funding as its only
/// reservation: `before` is shown each native request of the copy once, in
/// order. A refusal is [`V2Funded::Funding`] with the grants already made
/// paid and no copy; every other stop is [`V2Funded::Accounting`].
#[doc(hidden)]
#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9", "FR-418-AC-11")]
pub fn reserve_integer_copy_v2_with_funding<E>(
    value: &Integer,
    cursor: &mut Cursor<'_>,
    pending_for: impl FnMut(u64) -> EventDescriptor,
    before: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
) -> Result<Integer, V2Funded<E, IntegerSeamV2Error>> {
    let mut funded = FundedReservation {
        before,
        refusal: None,
    };
    let result = copy_reserved(value, cursor, pending_for, &mut funded);
    funded.finish(result)
}

fn copy_reserved(
    value: &Integer,
    cursor: &mut Cursor<'_>,
    mut pending_for: impl FnMut(u64) -> EventDescriptor,
    reservation: &mut dyn Reservation,
) -> Result<Integer, IntegerSeamV2Error> {
    observe_before_plan(cursor)?;
    let schedule = IntegerCopyV2Schedule::of(value)?;
    let next = pending_for(
        cursor
            .pending()
            .stream_ordinal
            .checked_add(schedule.grants())
            .ok_or(IntegerSeamV2Error::SizeOverflow)?,
    );
    grant_steps(
        cursor,
        steps(
            alloc::vec![SizeIncrement {
                kind: LimitKind::IntegerBits,
                amount: schedule.bits,
            }],
            (
                EventKind::BulkCapacity(BulkPhase::IntegerCopyCapacity),
                schedule.capacity_blocks,
            ),
            (
                EventKind::BulkCompute(BulkPhase::IntegerCopy),
                schedule.compute_blocks,
            ),
        ),
        next,
    )?;
    if cancellation_status(cursor).is_some() {
        return Err(IntegerSeamV2Error::CancellationObserved);
    }
    run_kernel(cursor, reservation, |funding| funding.copy_integer(value))
}
