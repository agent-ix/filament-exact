// SPDX-License-Identifier: AGPL-3.0-or-later
//! Integer power through the shared accounting cursor.
//!
//! The result size is checked before any work; the whole size-derived
//! reference envelope is granted before the value-dependent kernel starts; the
//! kernel then runs through the reserved multiply and polls cancellation at
//! bounded intervals.

use alloc::vec::Vec;
use ix_trace_rs::implements;

use crate::accounting::LimitKind;
use crate::accounting_v2::{
    AdmissionResult, BulkPhase, Cursor, EventDescriptor, EventKind, GrantRequest, PreflightOutcome,
    PreflightStop, PreflightToken, SizeIncrement,
};
use crate::integer::{Integer, IntegerInterval, IntegerReserveError};
use crate::reservation::{Reservation, ReservationDenied};

/// Bounded physical primitives between two cancellation polls.
const POLL_INTERVAL: u64 = 256;
/// Updates in one compute block and bytes in one capacity block.
const COMPUTE_BLOCK_UPDATES: u64 = 256;
const CAPACITY_BLOCK_BYTES: u64 = 512;
/// Limbs hold 32 bits.
const LIMB_BITS: u64 = 32;
const LIMB_BYTES: u64 = 4;

/// Failure while evaluating an integer power through the shared cursor.
#[doc(hidden)]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum IntegerPowV2Error {
    /// Cancellation, a semantic-size denial or a request-shape failure stopped
    /// the operation before a grant committed.
    Preflight(PreflightStop),
    /// A logical grant was denied or cancelled while committing.
    Admission(AdmissionResult),
    /// The cursor was not positioned at the operation's first event.
    CursorMismatch {
        expected: EventKind,
        expected_phase_block: Option<u64>,
        actual: EventKind,
        actual_phase_block: Option<u64>,
    },
    /// Cancellation was observed between grants and the kernel, or inside a
    /// bounded physical chunk of the kernel. The unspent slot is the cursor's
    /// pending descriptor.
    CancellationObserved,
    /// The reserved exact kernel failed to allocate a block it was admitted.
    Kernel(IntegerReserveError),
    /// The size-derived reference envelope or a counter amount overflowed.
    SizeOverflow,
    /// The result is outside the declared domain.
    DomainRefused,
}

/// `base ^ |exponent|` through the caller's accounting cursor.
///
/// # Event stream
///
/// The cursor's pending event must be a `ScalarSize` event (S). The operation
/// then consumes, in order:
///
/// 1. `ScalarSize` (S): `IntegerBits` high-water `bits(|base|^|exponent|)`
///    from [`Integer::power_product_bits`], saturated at `u64::MAX`, and
///    `ValueOccurrences` 2. Denial here means no work and no allocation.
/// 2. Bulk only: the envelope grants below, 1 W each.
/// 3. The kernel, which pays nothing and polls cancellation.
/// 4. With `bound`: `ScalarSize` (S) `ValueOccurrences` 3, checked after the
///    value exists. A result outside `bound` returns
///    [`IntegerPowV2Error::DomainRefused`] without committing this event.
///
/// The result is returned, not stored, so no `ResultRetention` (R) event is
/// issued. `pending_for(n)` is called once, for the descriptor of stream
/// ordinal `n` that follows the last event above; every event inside the
/// operation uses a descriptor the operation builds itself, with the locus of
/// the pending event it started from.
///
/// # Reference envelope
///
/// Let `b = bits(|base|)` (`Integer::magnitude_bits`), `e = |exponent|` and
/// `limbs(k) = max(1, ceil(k*b / 32))`, the u32 limbs of `|base|^k` bounded
/// from sizes alone. The reference algorithm is left-to-right binary
/// exponentiation: `k = 1`, then for each bit of `e` below its top bit, high
/// to low, square (`k -> 2k`, operands `limbs(k) x limbs(k)`) and, if the bit
/// is set, multiply by the base (`k -> k+1`, operands `limbs(2k) x limbs(1)`).
///
/// One multiply step with operand limbs `n x m` has `A = n + m + 1` and
/// `X = n*m`, and pays one W for each block of:
///
/// | phase (`BulkPhase`) | blocks |
/// |---|---|
/// | `MultiplyCapacity` (`BulkCapacity`) | `ceil(4A / 512)` |
/// | `MultiplyInitialization` | `ceil(A / 256)` |
/// | `MultiplyCrossProduct` | `ceil(X / 256)` |
/// | `MultiplyFinish` | `ceil(A / 256)` |
///
/// emitted in that phase order with block ordinals from 0, per step, steps in
/// algorithm order. Total W is the sum over steps; unused credit is never
/// refunded. The envelope's total updates are `sum(2A + X)` and its total
/// capacity is `sum(4A)` bytes. The operation is ordinary, with no W at all,
/// when total updates are at most 256 and total capacity at most 512 bytes;
/// otherwise it is bulk and pays the whole schedule before the kernel runs.
/// All arithmetic is checked and failure is `SizeOverflow` after the first S.
///
/// Trivial cases (`exponent == 0`, `base == 0`, `|base| == 1`) have no steps,
/// are ordinary and run no kernel.
#[implements("FR-396-AC-10", "FR-418-AC-2")]
#[doc(hidden)]
pub fn evaluate_integer_pow_v2(
    base: &Integer,
    exponent: &Integer,
    bound: Option<&IntegerInterval>,
    cursor: &mut Cursor<'_>,
    mut pending_for: impl FnMut(u64) -> EventDescriptor,
) -> Result<Integer, IntegerPowV2Error> {
    evaluate_with_kernel(
        base,
        exponent,
        bound,
        cursor,
        &mut pending_for,
        || {},
        |reservation, exponent| square_and_multiply(base, exponent, reservation),
    )
}

/// One multiply step of the reference algorithm, in blocks per phase.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct MultiplyStep {
    capacity: u64,
    initialization: u64,
    cross_product: u64,
    finish: u64,
}

/// The size-derived grants of one power, in algorithm order.
#[derive(Debug, Default)]
struct Envelope {
    steps: Vec<MultiplyStep>,
    updates: u64,
    capacity_bytes: u64,
}

impl Envelope {
    fn of(base_bits: u64, exponent: u64) -> Option<Self> {
        let limbs = |power: u64| {
            power
                .checked_mul(base_bits)
                .map(|bits| bits.div_ceil(LIMB_BITS).max(1))
        };
        let base_limbs = limbs(1)?;
        let mut envelope = Self::default();
        let mut power = 1_u64;
        let top = exponent.checked_ilog2()?;
        for bit in (0..top).rev() {
            let operand = limbs(power)?;
            envelope.push(operand, operand)?;
            power = power.checked_mul(2)?;
            if exponent >> bit & 1 == 1 {
                envelope.push(limbs(power)?, base_limbs)?;
                power = power.checked_add(1)?;
            }
        }
        Some(envelope)
    }

    fn push(&mut self, n: u64, m: u64) -> Option<()> {
        let a = n.checked_add(m)?.checked_add(1)?;
        let cross = n.checked_mul(m)?;
        let bytes = a.checked_mul(LIMB_BYTES)?;
        self.updates = self
            .updates
            .checked_add(a.checked_mul(2)?.checked_add(cross)?)?;
        self.capacity_bytes = self.capacity_bytes.checked_add(bytes)?;
        self.steps.push(MultiplyStep {
            capacity: bytes.div_ceil(CAPACITY_BLOCK_BYTES),
            initialization: a.div_ceil(COMPUTE_BLOCK_UPDATES),
            cross_product: cross.div_ceil(COMPUTE_BLOCK_UPDATES),
            finish: a.div_ceil(COMPUTE_BLOCK_UPDATES),
        });
        Some(())
    }

    fn is_bulk(&self) -> bool {
        self.updates > COMPUTE_BLOCK_UPDATES || self.capacity_bytes > CAPACITY_BLOCK_BYTES
    }

    /// The bulk events in stream order; none when the power is ordinary.
    fn bulk_events(&self) -> impl Iterator<Item = (EventKind, u64)> + '_ {
        let steps: &[MultiplyStep] = if self.is_bulk() { &self.steps } else { &[] };
        steps.iter().flat_map(|step| {
            let phase = |kind: EventKind, blocks: u64| (0..blocks).map(move |block| (kind, block));
            phase(
                EventKind::BulkCapacity(BulkPhase::MultiplyCapacity),
                step.capacity,
            )
            .chain(phase(
                EventKind::BulkCompute(BulkPhase::MultiplyInitialization),
                step.initialization,
            ))
            .chain(phase(
                EventKind::BulkCompute(BulkPhase::MultiplyCrossProduct),
                step.cross_product,
            ))
            .chain(phase(
                EventKind::BulkCompute(BulkPhase::MultiplyFinish),
                step.finish,
            ))
        })
    }
}

/// The result when no multiply is needed.
fn trivial_power(base: &Integer, exponent: &Integer) -> Option<Integer> {
    if exponent.is_zero() {
        return Some(Integer::one());
    }
    if base.is_zero() {
        return Some(Integer::zero());
    }
    if base.magnitude_bits() == 1 {
        return Some(if base.is_negative() && !exponent.is_even() {
            Integer::from(-1_i64)
        } else {
            Integer::one()
        });
    }
    None
}

fn exponent_magnitude(exponent: &Integer) -> Option<u64> {
    let magnitude = exponent.magnitude();
    match magnitude.as_slice() {
        [] => Some(0),
        [low] => Some(u64::from(*low)),
        [low, high] => Some(u64::from(*low) | u64::from(*high) << LIMB_BITS),
        _ => None,
    }
}

/// An event the operation builds for its own stream, `None` for the first
/// event after the operation.
type Upcoming = Option<(EventKind, Option<u64>)>;

fn next_pending(
    cursor: &Cursor<'_>,
    upcoming: Upcoming,
    pending_for: &mut impl FnMut(u64) -> EventDescriptor,
) -> Result<EventDescriptor, IntegerPowV2Error> {
    let ordinal = cursor
        .pending()
        .stream_ordinal
        .checked_add(1)
        .ok_or(IntegerPowV2Error::SizeOverflow)?;
    Ok(match upcoming {
        Some((kind, phase_block)) => EventDescriptor {
            kind,
            stream_ordinal: ordinal,
            phase_block,
            locus: cursor.pending().locus.clone(),
        },
        None => pending_for(ordinal),
    })
}

fn preflight(
    cursor: &mut Cursor<'_>,
    work: u64,
    sizes: Vec<SizeIncrement>,
    next_pending: EventDescriptor,
) -> Result<PreflightToken, IntegerPowV2Error> {
    match cursor.preflight(GrantRequest {
        event: cursor.pending().clone(),
        next_pending,
        work,
        results: 0,
        projection: 0,
        sizes,
    }) {
        PreflightOutcome::Ready(token) => Ok(token),
        PreflightOutcome::Stopped(stop) => Err(IntegerPowV2Error::Preflight(stop)),
    }
}

fn commit(cursor: &mut Cursor<'_>, token: PreflightToken) -> Result<(), IntegerPowV2Error> {
    match cursor.commit(token) {
        AdmissionResult::Granted(_) => Ok(()),
        stopped => Err(IntegerPowV2Error::Admission(stopped)),
    }
}

fn grant(
    cursor: &mut Cursor<'_>,
    work: u64,
    sizes: Vec<SizeIncrement>,
    next_pending: EventDescriptor,
) -> Result<(), IntegerPowV2Error> {
    let token = preflight(cursor, work, sizes, next_pending)?;
    commit(cursor, token)
}

fn evaluate_with_kernel<F: FnMut(u64) -> EventDescriptor>(
    base: &Integer,
    exponent: &Integer,
    bound: Option<&IntegerInterval>,
    cursor: &mut Cursor<'_>,
    pending_for: &mut F,
    before_kernel: impl FnOnce(),
    kernel: impl FnOnce(&mut PhysicalReservation<'_, '_>, u64) -> Result<Integer, IntegerReserveError>,
) -> Result<Integer, IntegerPowV2Error> {
    let pending = cursor.pending();
    if pending.kind != EventKind::ScalarSize || pending.phase_block.is_some() {
        return Err(IntegerPowV2Error::CursorMismatch {
            expected: EventKind::ScalarSize,
            expected_phase_block: None,
            actual: pending.kind,
            actual_phase_block: pending.phase_block,
        });
    }

    let result_bits = Integer::power_product_bits(&Integer::one(), base, exponent)
        .to_u64()
        .unwrap_or(u64::MAX);
    let trivial = trivial_power(base, exponent);
    let exponent_value = exponent_magnitude(exponent);
    let envelope = match &trivial {
        Some(_) => Some(Envelope::default()),
        None => exponent_value.and_then(|value| Envelope::of(base.magnitude_bits(), value)),
    };
    let domain_event: Upcoming = bound.map(|_| (EventKind::ScalarSize, None));
    // An overflowed envelope is bulk by size, so the first S names its start.
    let overflow_start: Upcoming = Some((
        EventKind::BulkCapacity(BulkPhase::MultiplyCapacity),
        Some(0),
    ));
    let bulk_start = |envelope: &Envelope| {
        envelope
            .bulk_events()
            .next()
            .map(|(kind, block)| (kind, Some(block)))
            .or(domain_event)
    };
    let first_upcoming = envelope.as_ref().map_or(overflow_start, bulk_start);
    let first_next = next_pending(cursor, first_upcoming, pending_for)?;
    grant(
        cursor,
        0,
        alloc::vec![
            SizeIncrement {
                kind: LimitKind::IntegerBits,
                amount: result_bits,
            },
            SizeIncrement {
                kind: LimitKind::ValueOccurrences,
                amount: 2,
            },
        ],
        first_next,
    )?;
    let envelope = envelope.ok_or(IntegerPowV2Error::SizeOverflow)?;

    let mut events = envelope.bulk_events().peekable();
    while events.next().is_some() {
        let upcoming = events
            .peek()
            .map(|(kind, block)| (*kind, Some(*block)))
            .or(domain_event);
        let following = next_pending(cursor, upcoming, pending_for)?;
        grant(cursor, 1, Vec::new(), following)?;
    }

    let result = match trivial {
        Some(result) => result,
        None => {
            before_kernel();
            if cursor.observe_cancellation().is_some() {
                return Err(IntegerPowV2Error::CancellationObserved);
            }
            let exponent_value = exponent_value.ok_or(IntegerPowV2Error::SizeOverflow)?;
            let mut reservation = PhysicalReservation {
                cursor,
                since_poll: 0,
                cancelled: false,
            };
            match kernel(&mut reservation, exponent_value) {
                Ok(result) => result,
                Err(IntegerReserveError::Denied) if reservation.cancelled => {
                    return Err(IntegerPowV2Error::CancellationObserved);
                }
                Err(error) => return Err(IntegerPowV2Error::Kernel(error)),
            }
        }
    };

    if let Some(interval) = bound {
        let following = next_pending(cursor, None, pending_for)?;
        let token = preflight(
            cursor,
            0,
            alloc::vec![SizeIncrement {
                kind: LimitKind::ValueOccurrences,
                amount: 3,
            }],
            following,
        )?;
        if !interval.contains(&result) {
            return Err(IntegerPowV2Error::DomainRefused);
        }
        commit(cursor, token)?;
    }
    Ok(result)
}

/// Left-to-right binary exponentiation of a nontrivial power through the
/// reserved multiply; `exponent` is at least 2 or the base has two bits.
fn square_and_multiply(
    base: &Integer,
    exponent: u64,
    reservation: &mut PhysicalReservation<'_, '_>,
) -> Result<Integer, IntegerReserveError> {
    let Some(top) = exponent.checked_ilog2() else {
        return Ok(Integer::one());
    };
    let mut power = base.clone();
    for bit in (0..top).rev() {
        reservation.mechanical_work(1)?;
        power = power.mul_reserved(&power, reservation)?;
        if exponent >> bit & 1 == 1 {
            power = power.mul_reserved(base, reservation)?;
        }
    }
    Ok(power)
}

/// Polls the caller's cancellation every [`POLL_INTERVAL`] announced
/// primitives and never denies storage: the logical grants already paid for it.
struct PhysicalReservation<'a, 'b> {
    cursor: &'a mut Cursor<'b>,
    since_poll: u64,
    cancelled: bool,
}

impl Reservation for PhysicalReservation<'_, '_> {
    fn reserve(&mut self, _bytes: usize) -> Result<(), ReservationDenied> {
        Ok(())
    }

    fn mechanical_work(&mut self, units: u64) -> Result<(), ReservationDenied> {
        let mut remaining = units;
        while remaining > 0 {
            let consumed = remaining.min(POLL_INTERVAL - self.since_poll);
            self.since_poll += consumed;
            remaining -= consumed;
            if self.since_poll == POLL_INTERVAL {
                self.since_poll = 0;
                if self.cursor.observe_cancellation().is_some() {
                    self.cancelled = true;
                    return Err(ReservationDenied);
                }
            }
        }
        Ok(())
    }
}
