// SPDX-License-Identifier: AGPL-3.0-or-later
//! The exact rational of a finite IEEE value on the shared accounting cursor.
//!
//! A finite value is `(-1)^s * m * 2^e`. With the significand's trailing zero
//! bits moved into the exponent, `m` is odd, so `m * 2^e` is already in lowest
//! terms: for `e >= 0` the fraction is `(m << e) / 1` and for `e < 0` it is
//! `m / (1 << -e)`, and an odd numerator shares no factor with a power of two.
//! No greatest common divisor runs and nothing is normalized; the parts are
//! written once, limb by limb, into storage requested at its exact size.
//!
//! The conversion makes the grants of the Meter route's `ieee_to_exact` (the
//! `IeeeOperands` and `IeeeExactIntermediate` size gates, merged into one
//! `IntegerBits` request because both are checked against the same limit),
//! with the work as coarse bulk blocks by the size of the parts written. The
//! unretained form ends at the owner's next event and grants no result: a
//! caller that compares or computes with the value retains its own result
//! once. The retaining form adds the result retention the Meter route charged
//! on success.
//!
//! The supported widths are `binary32` and `binary64`, whose parts never
//! exceed 1075 bits (34 limbs, 136 bytes), so a conversion of either is
//! ordinary. The schedule and the kernel are sized from the parts alone and
//! take the bulk path as soon as a part is larger (a wider format), which the
//! module's unit tests exercise with a wide exponent.

// The shared accounting stop types are large, as in `rational_unretained.rs`.
#![allow(clippy::result_large_err)]

use alloc::vec::Vec;
use ix_trace_rs::implements;

use crate::accounting::LimitKind;
use crate::accounting_v2::{
    AdmissionResult, BulkPhase, CancellationStatus, Cursor, EventDescriptor, EventKind,
    GrantRequest, PreflightOutcome, PreflightStop, PreflightToken, SizeIncrement,
};
use crate::comparison::IllTyped;
use crate::ieee::{decode, ieee_operand, width_bits, Class, IeeeOperand, IeeeValue};
use crate::integer::{Integer, IntegerReserveError};
use crate::rational::{event_at_pending, outside_domain_target, Rational, RationalDomain};
use crate::rational_unretained::FundedReservation;
use crate::reservation::{Reservation, ReservationDenied};
use crate::v2_funded::V2Funded;
use crate::{Outcome, Refusal, Undefined, ValueFundingRequest};

/// Updates one compute block grants, the most native updates between two
/// cancellation polls, and the limbs one write step covers.
const COMPUTE_BLOCK_UPDATES: u64 = 256;
/// Bytes one capacity block grants.
const CAPACITY_BLOCK_BYTES: u64 = 512;
/// Bits of a magnitude that the inline `i128` representation holds.
const INLINE_BITS: u64 = 127;
/// Bits of one limb.
const LIMB_BITS: u64 = 32;
/// Bytes of one limb.
const LIMB_BYTES: u64 = 4;

/// An IEEE-to-rational conversion on the cursor stopped before its value.
#[doc(hidden)]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum IeeeRationalV2Error {
    /// Cancellation before planning, a semantic-size denial or a request-shape
    /// failure (a `next_pending` whose ordinal is not the last grant's
    /// successor) stopped the operation before its grant committed.
    Preflight(PreflightStop),
    /// A logical grant was denied or cancelled while committing.
    Admission(AdmissionResult),
    /// Cancellation was observed between the grants and the kernel, at a
    /// native request, or after the last one.
    CancellationObserved,
    /// The reservation denied a physical request, or the allocator refused a
    /// block it had admitted.
    Kernel(IntegerReserveError),
    /// A size, block count or stream ordinal does not fit its counter.
    SizeOverflow,
}

/// One part of the fraction, `(-1)^negative * odd * 2^shift`; `odd == 0` is
/// zero.
#[derive(Clone, Copy, Debug)]
struct Part {
    negative: bool,
    odd: u64,
    shift: u64,
}

impl Part {
    const ONE: Self = Self {
        negative: false,
        odd: 1,
        shift: 0,
    };

    /// Bits of the magnitude; zero has none.
    fn bits(self) -> u64 {
        if self.odd == 0 {
            0
        } else {
            u64::from(u64::BITS - self.odd.leading_zeros()).saturating_add(self.shift)
        }
    }

    /// Limbs written, at least one.
    fn limbs(self) -> u64 {
        self.bits().div_ceil(LIMB_BITS).max(1)
    }

    /// Whether the value is held on the heap rather than inline.
    fn is_heap(self) -> bool {
        self.bits() > INLINE_BITS
    }

    /// The value as an inline `i128` when it fits.
    fn inline(self) -> Option<i128> {
        if self.is_heap() {
            return None;
        }
        let magnitude = i128::try_from(u128::from(self.odd) << self.shift).ok()?;
        Some(if self.negative { -magnitude } else { magnitude })
    }
}

/// The numerator and denominator of the exact value.
#[derive(Clone, Copy, Debug)]
struct Parts {
    numerator: Part,
    denominator: Part,
}

impl Parts {
    /// The parts of `(-1)^negative * significand * 2^exponent`.
    fn of_dyadic(
        negative: bool,
        significand: u64,
        exponent: i64,
    ) -> Result<Self, IeeeRationalV2Error> {
        if significand == 0 {
            return Ok(Self {
                numerator: Part {
                    negative: false,
                    odd: 0,
                    shift: 0,
                },
                denominator: Part::ONE,
            });
        }
        let zeros = significand.trailing_zeros();
        let odd = significand >> zeros;
        let exponent = exponent
            .checked_add(i64::from(zeros))
            .ok_or(IeeeRationalV2Error::SizeOverflow)?;
        let shift = exponent.unsigned_abs();
        Ok(if exponent >= 0 {
            Self {
                numerator: Part {
                    negative,
                    odd,
                    shift,
                },
                denominator: Part::ONE,
            }
        } else {
            Self {
                numerator: Part {
                    negative,
                    odd,
                    shift: 0,
                },
                denominator: Part {
                    negative: false,
                    odd: 1,
                    shift,
                },
            }
        })
    }

    /// The larger part's bit length, as the Meter route's exact-intermediate
    /// size.
    fn max_bits(self) -> u64 {
        self.numerator.bits().max(self.denominator.bits())
    }
}

/// What the operand converts to: the parts of a finite value (zero included),
/// or nothing for a NaN or infinity.
#[derive(Clone, Copy, Debug)]
struct Plan {
    width_bits: u64,
    parts: Option<Parts>,
}

impl Plan {
    fn of_value(value: IeeeValue) -> Result<Self, IeeeRationalV2Error> {
        let width_bits = width_bits(value.width());
        let parts = match decode(value) {
            Class::Nan { .. } | Class::Infinite { .. } => None,
            Class::Zero { .. } => Some(Parts::of_dyadic(false, 0, 0)?),
            Class::Finite(finite) => Some(Parts::of_dyadic(
                finite.negative,
                finite.significand,
                finite.exponent,
            )?),
        };
        Ok(Self { width_bits, parts })
    }

    fn schedule(self) -> Result<IeeeRationalV2Schedule, IeeeRationalV2Error> {
        let overflow = || IeeeRationalV2Error::SizeOverflow;
        let Some(parts) = self.parts else {
            return Ok(IeeeRationalV2Schedule {
                integer_bits: self.width_bits,
                heap_bytes: 0,
                updates: 0,
                capacity_blocks: 0,
                compute_blocks: 0,
            });
        };
        let mut heap_bytes = 0_u64;
        let mut updates = 0_u64;
        for part in [parts.numerator, parts.denominator] {
            updates = updates.checked_add(part.limbs()).ok_or_else(overflow)?;
            if part.is_heap() {
                let bytes = part.limbs().checked_mul(LIMB_BYTES).ok_or_else(overflow)?;
                heap_bytes = heap_bytes.checked_add(bytes).ok_or_else(overflow)?;
            }
        }
        let bulk = updates > COMPUTE_BLOCK_UPDATES || heap_bytes > CAPACITY_BLOCK_BYTES;
        Ok(IeeeRationalV2Schedule {
            integer_bits: self.width_bits.max(parts.max_bits()),
            heap_bytes,
            updates,
            capacity_blocks: if bulk {
                heap_bytes.div_ceil(CAPACITY_BLOCK_BYTES)
            } else {
                0
            },
            compute_blocks: if bulk {
                updates.div_ceil(COMPUTE_BLOCK_UPDATES)
            } else {
                0
            },
        })
    }
}

/// The size-derived grants of one IEEE-to-rational conversion, from the
/// decoded fields alone.
///
/// The conversion writes the numerator and the denominator, one native update
/// per limb written (at least one per part), and requests heap only for a
/// part larger than 127 bits, at `4 * limbs` bytes. It is ordinary when it
/// writes at most 256 updates and at most 512 bytes, bounds inclusive, and is
/// then one `ScalarSize` grant carrying the sizes with no work. Otherwise it
/// grants one W per started 512 bytes (`BulkCapacity(RationalCapacity)`) and
/// then one W per started 256 updates (`BulkCompute(RationalCopy)`), the
/// sizes on the first.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IeeeRationalV2Schedule {
    /// `IntegerBits` of the size gate: the larger of the operand width and the
    /// larger part's bit length. `ValueOccurrences` is 1.
    pub integer_bits: u64,
    /// Heap bytes the conversion requests: `4 * limbs` of each part above 127
    /// bits.
    pub heap_bytes: u64,
    /// Limbs written, the units of the native `Work` requests.
    pub updates: u64,
    /// `BulkCapacity(RationalCapacity)` blocks: `ceil(heap_bytes / 512)` when
    /// bulk, else zero.
    pub capacity_blocks: u64,
    /// `BulkCompute(RationalCopy)` blocks: `ceil(updates / 256)` when bulk,
    /// else zero.
    pub compute_blocks: u64,
}

impl IeeeRationalV2Schedule {
    /// The schedule of converting `value`; a NaN or infinity is one
    /// size-only grant of the operand width.
    ///
    /// # Errors
    ///
    /// [`IeeeRationalV2Error::SizeOverflow`] if a counter overflows.
    pub fn of_value(value: IeeeValue) -> Result<Self, IeeeRationalV2Error> {
        Plan::of_value(value)?.schedule()
    }

    /// The schedule of converting a finite value of the given operand width
    /// `(-1)^s * significand * 2^exponent`; a zero significand is zero.
    ///
    /// # Errors
    ///
    /// [`IeeeRationalV2Error::SizeOverflow`] if a counter overflows.
    pub fn of_dyadic(
        width_bits: u64,
        significand: u64,
        exponent: i64,
    ) -> Result<Self, IeeeRationalV2Error> {
        Plan {
            width_bits,
            parts: Some(Parts::of_dyadic(false, significand, exponent)?),
        }
        .schedule()
    }

    /// Whether the conversion is bulk: more than 256 updates or more than 512
    /// bytes.
    #[must_use]
    pub const fn is_bulk(self) -> bool {
        self.updates > COMPUTE_BLOCK_UPDATES || self.heap_bytes > CAPACITY_BLOCK_BYTES
    }

    /// One W per capacity and compute block; zero when ordinary.
    #[must_use]
    pub const fn work_grants(self) -> u64 {
        self.capacity_blocks + self.compute_blocks
    }

    /// All grants before any result: the work blocks of a bulk conversion or
    /// the one `ScalarSize` grant of an ordinary one. The owner's next event is
    /// at the pending ordinal plus this count.
    #[must_use]
    pub const fn grants(self) -> u64 {
        if self.is_bulk() {
            self.work_grants()
        } else {
            1
        }
    }

    /// The kind and phase block of grant `index`.
    fn block(self, index: u64) -> (EventKind, Option<u64>) {
        if !self.is_bulk() {
            (EventKind::ScalarSize, None)
        } else if index < self.capacity_blocks {
            (
                EventKind::BulkCapacity(BulkPhase::RationalCapacity),
                Some(index),
            )
        } else {
            (
                EventKind::BulkCompute(BulkPhase::RationalCopy),
                Some(index - self.capacity_blocks),
            )
        }
    }

    fn sizes(self) -> Vec<SizeIncrement> {
        alloc::vec![
            SizeIncrement {
                kind: LimitKind::IntegerBits,
                amount: self.integer_bits,
            },
            SizeIncrement {
                kind: LimitKind::ValueOccurrences,
                amount: 1,
            },
        ]
    }
}

/// The work grants of [`ieee_to_rational_unretained_v2`]: one `ScalarSize`
/// grant when ordinary, otherwise one per capacity block then one per compute
/// block. A NaN or infinity has the size grant alone; an exact operand is
/// `ill_typed` before any grant and has none.
///
/// The `next_pending` descriptor of that operation has the stream ordinal of
/// the cursor's pending event plus this count.
#[doc(hidden)]
#[implements("FR-418-AC-2")]
pub fn ieee_to_rational_unretained_v2_grants<'a>(
    operand: impl Into<IeeeOperand<'a>>,
) -> Result<u64, IeeeRationalV2Error> {
    let Ok(value) = ieee_operand(operand) else {
        return Ok(0);
    };
    Ok(IeeeRationalV2Schedule::of_value(value)?.grants())
}

/// The grants of [`ieee_to_rational_v2`] when it completes: those of
/// [`ieee_to_rational_unretained_v2_grants`] and the result retention. A NaN,
/// an infinity and a domain refusal make no retention, and an exact operand
/// has no grant.
#[doc(hidden)]
#[implements("FR-418-AC-2")]
pub fn ieee_to_rational_v2_grants<'a>(
    operand: impl Into<IeeeOperand<'a>>,
) -> Result<u64, IeeeRationalV2Error> {
    let Ok(value) = ieee_operand(operand) else {
        return Ok(0);
    };
    IeeeRationalV2Schedule::of_value(value)?
        .grants()
        .checked_add(1)
        .ok_or(IeeeRationalV2Error::SizeOverflow)
}

/// The exact rational of an IEEE operand through the caller's cursor, without
/// retaining the result.
///
/// The value is `m * 2^e` with `m` odd, so its parts are `(+/-m << e, 1)` or
/// `(+/-m, 1 << -e)`, in lowest terms with no gcd. Classes, as the Meter route
/// has them: a zero of either sign is `0/1`; a NaN or infinity is
/// `Outcome::Undefined(Undefined::IeeeNotFinite)` after the size grant; a
/// result outside `domain` is `Outcome::Refused(IeeeRationalOutOfDomain)`
/// (code `ieee_rational_out_of_domain`) carrying a copy of the domain, after
/// every grant; an exact operand is `ill_typed` (`IeeeWithExactOperand`)
/// before anything is requested, polled or granted. The Meter route's
/// `NegativeZeroSign` loss is the owner's to read from the operand (negative
/// zero is the bit pattern of the sign bit alone); no grant depends on it.
///
/// # Event stream
///
/// The cursor may be pending at any event kind. Cancellation is observed
/// before planning; a cancelled cursor returns `Preflight(Cancelled)` with
/// nothing consumed. Planning is constant time: the sizes come from the
/// decoded fields. With `p` the pending ordinal and `g` =
/// [`ieee_to_rational_unretained_v2_grants`]:
///
/// 1. Ordinary ([`IeeeRationalV2Schedule`]): one `ScalarSize` grant at `p`
///    with `IntegerBits` the larger of the width and the larger part's bits,
///    `ValueOccurrences` 1, W 0 and R 0. It is preflighted before the kernel
///    (so a size denial writes nothing) and committed after it.
/// 2. Bulk: `BulkCapacity(RationalCapacity)` blocks then
///    `BulkCompute(RationalCopy)` blocks, one W each at `p ..= p + g - 1`, the
///    sizes on the first, all granted before the kernel.
/// 3. The kernel, which pays nothing; see
///    [`ieee_to_rational_unretained_v2_with_funding`] for its requests.
///
/// The last grant advances the cursor to `next_pending`, whose stream ordinal
/// must be `p + g` (the owner's next event; any other ordinal stops the last
/// grant as `Preflight(Invalid)`). After a NaN, an infinity or a domain
/// refusal every grant was made and the cursor is at `next_pending`; after
/// `ill_typed` nothing was made. Only the ordinal of the pending event is
/// read, never its kind or phase block.
///
/// `reservation` is shown every native request, once, in execution order and
/// before it takes effect; a denial is `Kernel(Denied)` and a request it
/// denies writes nothing. A stop in the kernel returns no value: the bulk
/// blocks already granted stay paid, and an ordinary conversion's one grant,
/// committed only after the kernel, is not paid.
#[doc(hidden)]
#[implements("FR-416-AC-2", "FR-418-AC-2", "FR-418-AC-4")]
pub fn ieee_to_rational_unretained_v2<'a>(
    operand: impl Into<IeeeOperand<'a>>,
    domain: Option<&RationalDomain>,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<Result<Outcome<Rational>, IllTyped>, IeeeRationalV2Error> {
    let value = match ieee_operand(operand) {
        Ok(value) => value,
        Err(ill_typed) => return Ok(Err(ill_typed)),
    };
    observe_before_plan(cursor)?;
    let plan = Plan::of_value(value)?;
    convert(plan, domain, cursor, next_pending, reservation).map(Ok)
}

/// [`ieee_to_rational_unretained_v2`] with the caller's native funding as its
/// only channel.
///
/// Each request reaches `before` once, in execution order and before it takes
/// effect, with cancellation polled before each: a `Work { 1 }` for the
/// operand (the Meter route's first request, also for a NaN or infinity);
/// then for the numerator and the denominator in that order, a `Reserve` of
/// `4 * limbs` bytes when the part exceeds 127 bits (the exact size of the one
/// block the part writes into), followed by one `Work { n }` and
/// `InitializeInteger { previous, n }` pair per write step of at most 256
/// limbs, `previous` the limbs already written. A part of at most 127 bits is
/// one such pair and no `Reserve`. No request writes more than 256 units, so
/// cancellation is observed at least every 256 primitives.
///
/// With a `domain`, after the grants are committed the membership test and,
/// for a value outside it, the copy of the domain into the refusal target are
/// shown the same way, each after a cancellation poll: the bound comparisons'
/// `Work` requests, then the copy's `Work`, the limb `Work` and
/// `InitializeInteger` and `Reserve` requests of each bound, and the box's
/// `Work` and `Reserve`. A member shows only the membership requests.
///
/// A refusal by `before` is [`V2Funded::Funding`] carrying the caller's error
/// unchanged and no value is returned (bulk blocks already granted stay paid;
/// the one grant of an ordinary conversion is committed after the kernel). A
/// cursor stop that occurs first wins as [`V2Funded::Accounting`]. The event
/// stream is that of [`ieee_to_rational_unretained_v2`].
#[doc(hidden)]
#[implements("FR-416-AC-2", "FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-11")]
pub fn ieee_to_rational_unretained_v2_with_funding<'a, E>(
    operand: impl Into<IeeeOperand<'a>>,
    domain: Option<&RationalDomain>,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
    before: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
) -> Result<Result<Outcome<Rational>, IllTyped>, V2Funded<E, IeeeRationalV2Error>> {
    let mut funded = FundedReservation {
        before,
        refusal: None,
    };
    let result = ieee_to_rational_unretained_v2(operand, domain, cursor, next_pending, &mut funded);
    funded.finish(result)
}

/// The exact rational of an IEEE operand through the caller's cursor,
/// retaining the result.
///
/// The grants are those of [`ieee_to_rational_unretained_v2`] followed, once
/// the value is complete and inside `domain`, by one `ResultRetention` grant
/// (R 1) at the pending ordinal `p + g` with `g` =
/// [`ieee_to_rational_unretained_v2_grants`]. `next_pending` is the owner's
/// event after the retention, at ordinal `p + g + 1` (see
/// [`ieee_to_rational_v2_grants`]). A NaN, an infinity or a domain refusal
/// retains nothing: the cursor stays at the retention event, `ill_typed`
/// consumes nothing, and the owner continues from the pending ordinal.
#[doc(hidden)]
#[implements("FR-416-AC-2", "FR-418-AC-2", "FR-418-AC-4")]
pub fn ieee_to_rational_v2<'a>(
    operand: impl Into<IeeeOperand<'a>>,
    domain: Option<&RationalDomain>,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<Result<Outcome<Rational>, IllTyped>, IeeeRationalV2Error> {
    let value = match ieee_operand(operand) {
        Ok(value) => value,
        Err(ill_typed) => return Ok(Err(ill_typed)),
    };
    observe_before_plan(cursor)?;
    let plan = Plan::of_value(value)?;
    let retention = cursor
        .pending()
        .stream_ordinal
        .checked_add(plan.schedule()?.grants())
        .map(|stream_ordinal| EventDescriptor {
            kind: EventKind::ResultRetention,
            stream_ordinal,
            phase_block: None,
            locus: cursor.pending().locus.clone(),
        })
        .ok_or(IeeeRationalV2Error::SizeOverflow)?;
    let outcome = convert(plan, domain, cursor, retention, reservation)?;
    if matches!(outcome, Outcome::Completed(_)) {
        grant_retention(cursor, next_pending)?;
    }
    Ok(Ok(outcome))
}

/// [`ieee_to_rational_v2`] with the caller's native funding, with the request
/// sequence and error shape of [`ieee_to_rational_unretained_v2_with_funding`].
#[doc(hidden)]
#[implements("FR-416-AC-2", "FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-11")]
pub fn ieee_to_rational_v2_with_funding<'a, E>(
    operand: impl Into<IeeeOperand<'a>>,
    domain: Option<&RationalDomain>,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
    before: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
) -> Result<Result<Outcome<Rational>, IllTyped>, V2Funded<E, IeeeRationalV2Error>> {
    let mut funded = FundedReservation {
        before,
        refusal: None,
    };
    let result = ieee_to_rational_v2(operand, domain, cursor, next_pending, &mut funded);
    funded.finish(result)
}

/// The one core: grants, kernel, commit and domain refusal.
fn convert(
    plan: Plan,
    domain: Option<&RationalDomain>,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<Outcome<Rational>, IeeeRationalV2Error> {
    let schedule = plan.schedule()?;
    let token = grant_schedule(cursor, schedule, next_pending)?;
    let value = run_kernel(plan.parts, cursor, reservation)?;
    if cursor.observe_cancellation().is_some() {
        return Err(IeeeRationalV2Error::CancellationObserved);
    }
    if let Some(token) = token {
        match cursor.commit(token) {
            AdmissionResult::Granted(_) => {}
            stopped => return Err(IeeeRationalV2Error::Admission(stopped)),
        }
    }
    let Some(value) = value else {
        return Ok(Outcome::Undefined(Undefined::IeeeNotFinite));
    };
    if let Some(domain) = domain {
        let outside =
            outside_domain_target(domain, &value, cursor, reservation).map_err(|stop| {
                stop.into_error(
                    IeeeRationalV2Error::CancellationObserved,
                    IeeeRationalV2Error::Kernel,
                )
            })?;
        if let Some(target) = outside {
            return Ok(Outcome::Refused(Refusal::IeeeRationalOutOfDomain {
                target,
            }));
        }
    }
    Ok(Outcome::Completed(value))
}

fn observe_before_plan(cursor: &mut Cursor<'_>) -> Result<(), IeeeRationalV2Error> {
    match cursor.observe_cancellation() {
        Some(record) => Err(IeeeRationalV2Error::Preflight(PreflightStop::Cancelled(
            CancellationStatus {
                policy: record.policy,
                cause: record.cause,
                paid: record.paid,
            },
        ))),
        None => Ok(()),
    }
}

/// Make the schedule's grants. A bulk conversion commits every block; an
/// ordinary one returns its preflighted token, committed after the kernel.
fn grant_schedule(
    cursor: &mut Cursor<'_>,
    schedule: IeeeRationalV2Schedule,
    next_pending: EventDescriptor,
) -> Result<Option<PreflightToken>, IeeeRationalV2Error> {
    let total = schedule.grants();
    let mut sizes = Some(schedule.sizes());
    let mut last = Some(next_pending);
    for index in 0..total {
        let (kind, phase_block) = schedule.block(index);
        let next = if index + 1 < total {
            let (kind, phase_block) = schedule.block(index + 1);
            let pending = cursor.pending();
            EventDescriptor {
                kind,
                stream_ordinal: pending
                    .stream_ordinal
                    .checked_add(1)
                    .ok_or(IeeeRationalV2Error::SizeOverflow)?,
                phase_block,
                locus: pending.locus.clone(),
            }
        } else {
            last.take().ok_or(IeeeRationalV2Error::SizeOverflow)?
        };
        let token = match cursor.preflight(GrantRequest {
            event: event_at_pending(cursor, kind, phase_block),
            next_pending: next,
            work: u64::from(schedule.is_bulk()),
            results: 0,
            projection: 0,
            sizes: sizes.take().unwrap_or_default(),
        }) {
            PreflightOutcome::Ready(token) => token,
            PreflightOutcome::Stopped(stop) => return Err(IeeeRationalV2Error::Preflight(stop)),
        };
        if !schedule.is_bulk() {
            return Ok(Some(token));
        }
        match cursor.commit(token) {
            AdmissionResult::Granted(_) => {}
            stopped => return Err(IeeeRationalV2Error::Admission(stopped)),
        }
    }
    Ok(None)
}

fn grant_retention(
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
) -> Result<(), IeeeRationalV2Error> {
    let token = match cursor.preflight(GrantRequest {
        event: event_at_pending(cursor, EventKind::ResultRetention, None),
        next_pending,
        work: 0,
        results: 1,
        projection: 0,
        sizes: Vec::new(),
    }) {
        PreflightOutcome::Ready(token) => token,
        PreflightOutcome::Stopped(stop) => return Err(IeeeRationalV2Error::Preflight(stop)),
    };
    match cursor.commit(token) {
        AdmissionResult::Granted(_) => Ok(()),
        stopped => Err(IeeeRationalV2Error::Admission(stopped)),
    }
}

/// Shows each request to the caller's reservation after polling the cursor's
/// cancellation, so no write step runs past a cancellation request.
struct Gate<'a, 'b, R: ?Sized> {
    cursor: &'a mut Cursor<'b>,
    inner: &'a mut R,
    cancelled: bool,
}

impl<R: Reservation + ?Sized> Gate<'_, '_, R> {
    fn admit(
        &mut self,
        request: impl FnOnce(&mut R) -> Result<(), ReservationDenied>,
    ) -> Result<(), ReservationDenied> {
        if self.cursor.observe_cancellation().is_some() {
            self.cancelled = true;
            return Err(ReservationDenied);
        }
        request(self.inner)
    }
}

impl<R: Reservation + ?Sized> Reservation for Gate<'_, '_, R> {
    fn reserve(&mut self, bytes: usize) -> Result<(), ReservationDenied> {
        self.admit(|inner| inner.reserve(bytes))
    }

    fn mechanical_work(&mut self, units: u64) -> Result<(), ReservationDenied> {
        self.admit(|inner| inner.mechanical_work(units))
    }

    fn initialize_integer(
        &mut self,
        previous_limbs32: usize,
        initialized_limbs32: usize,
    ) -> Result<(), ReservationDenied> {
        self.admit(|inner| inner.initialize_integer(previous_limbs32, initialized_limbs32))
    }

    fn initialize_payload(
        &mut self,
        retention: crate::ValueRetention,
        initialized_bytes: usize,
    ) -> Result<(), ReservationDenied> {
        self.admit(|inner| inner.initialize_payload(retention, initialized_bytes))
    }
}

/// Write the parts under the gate; `None` is a NaN or infinity.
fn run_kernel<R: Reservation + ?Sized>(
    parts: Option<Parts>,
    cursor: &mut Cursor<'_>,
    reservation: &mut R,
) -> Result<Option<Rational>, IeeeRationalV2Error> {
    if cursor.observe_cancellation().is_some() {
        return Err(IeeeRationalV2Error::CancellationObserved);
    }
    let mut gate = Gate {
        cursor,
        inner: reservation,
        cancelled: false,
    };
    let built = write_parts(parts, &mut gate);
    match built {
        Ok(value) => Ok(value),
        Err(IntegerReserveError::Denied) if gate.cancelled => {
            Err(IeeeRationalV2Error::CancellationObserved)
        }
        Err(error) => Err(IeeeRationalV2Error::Kernel(error)),
    }
}

fn write_parts(
    parts: Option<Parts>,
    gate: &mut impl Reservation,
) -> Result<Option<Rational>, IntegerReserveError> {
    gate.mechanical_work(1)?;
    let Some(parts) = parts else {
        return Ok(None);
    };
    let numerator = write_part(parts.numerator, gate)?;
    let denominator = write_part(parts.denominator, gate)?;
    Ok(Some(Rational::from_copied_parts(numerator, denominator)))
}

/// Write one part: inline in one step, or into one exact-capacity block
/// requested once and filled in steps of at most 256 limbs.
fn write_part(part: Part, gate: &mut impl Reservation) -> Result<Integer, IntegerReserveError> {
    let overflow = IntegerReserveError::Allocation {
        requested: usize::MAX,
    };
    let limbs = usize::try_from(part.limbs()).map_err(|_| overflow)?;
    if let Some(value) = part.inline() {
        gate.mechanical_work(part.limbs())?;
        gate.initialize_integer(0, limbs)?;
        return Ok(Integer::from(value));
    }
    let requested = limbs
        .checked_mul(core::mem::size_of::<u32>())
        .ok_or(overflow)?;
    gate.reserve(requested)?;
    let mut block: Vec<u32> = Vec::new();
    block
        .try_reserve_exact(limbs)
        .map_err(|_| IntegerReserveError::Allocation { requested })?;
    let zero_limbs = usize::try_from(part.shift / LIMB_BITS).map_err(|_| overflow)?;
    let mantissa = (u128::from(part.odd) << (part.shift % LIMB_BITS)).to_le_bytes();
    let mantissa_limb = |at: usize| {
        let base = 4 * at;
        mantissa
            .get(base..base + 4)
            .and_then(|bytes| <[u8; 4]>::try_from(bytes).ok())
            .map_or(0, u32::from_le_bytes)
    };
    let step = COMPUTE_BLOCK_UPDATES as usize;
    for start in (0..limbs).step_by(step) {
        let count = step.min(limbs - start);
        gate.mechanical_work(count as u64)?;
        gate.initialize_integer(start, count)?;
        block.extend(
            (start..start + count).map(|at| match at.checked_sub(zero_limbs) {
                Some(offset) => mantissa_limb(offset),
                None => 0,
            }),
        );
    }
    Integer::from_scheduled_multiply(part.negative, block)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounting_v2::{EventLocus, SelectedAccount};
    use crate::reservation::Unlimited;
    use crate::ScalarLimits;

    fn event(kind: EventKind, ordinal: u64) -> EventDescriptor {
        EventDescriptor {
            kind,
            stream_ordinal: ordinal,
            phase_block: None,
            locus: EventLocus::RoutePosition {
                route: 9,
                ordinal: 0,
            },
        }
    }

    fn limits() -> ScalarLimits {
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

    /// A value `2^16383` of a hypothetical binary128 (width 128): the numerator
    /// is 16384 bits, 512 limbs and 2048 bytes. The denominator is one limb, so
    /// there are 513 updates: `ceil(2048 / 512) = 4` capacity blocks and
    /// `ceil(513 / 256) = 3` compute blocks.
    #[test]
    #[ix_trace_rs::trace("FR-418-AC-2")]
    fn a_wide_exponent_is_bulk_and_writes_the_exact_power() {
        let schedule = IeeeRationalV2Schedule::of_dyadic(128, 1, 16383).expect("schedule");
        assert_eq!(schedule.integer_bits, 16384);
        assert_eq!(schedule.heap_bytes, 2048);
        assert_eq!(schedule.updates, 513);
        assert_eq!((schedule.capacity_blocks, schedule.compute_blocks), (4, 3));
        assert_eq!(schedule.grants(), 7);

        let plan = Plan {
            width_bits: 128,
            parts: Some(Parts::of_dyadic(true, 3, 16382).expect("parts")),
        };
        let mut account =
            SelectedAccount::new(limits(), event(EventKind::ScalarSize, 0)).expect("account");
        let mut cursor = account.cursor();
        let value = convert(
            plan,
            None,
            &mut cursor,
            event(EventKind::ResultRetention, 7),
            &mut Unlimited,
        )
        .expect("converted")
        .completed()
        .expect("completed");
        let expected = -(num_bigint::BigInt::from(3) << 16382_u32);
        assert_eq!(value.numerator(), &Integer::from_big(expected));
        assert_eq!(value.denominator(), &Integer::one());
        let consumed = |kind| cursor.snapshot().consumed(kind).expect("counter");
        assert_eq!(consumed(LimitKind::WorkUnits), 7);
        assert_eq!(consumed(LimitKind::IntegerBits), 16384);
        assert_eq!(cursor.pending().stream_ordinal, 7);
    }

    /// `5 * 2^-16383` has a 16384-bit denominator (512 limbs) and a one-limb numerator.
    #[test]
    #[ix_trace_rs::trace("FR-418-AC-2")]
    fn a_wide_negative_exponent_writes_the_exact_denominator() {
        let plan = Plan {
            width_bits: 128,
            parts: Some(Parts::of_dyadic(false, 5, -16383).expect("parts")),
        };
        let mut account =
            SelectedAccount::new(limits(), event(EventKind::ScalarSize, 0)).expect("account");
        let mut cursor = account.cursor();
        let value = convert(
            plan,
            None,
            &mut cursor,
            event(EventKind::ResultRetention, 7),
            &mut Unlimited,
        )
        .expect("converted")
        .completed()
        .expect("completed");
        assert_eq!(value.numerator(), &Integer::from(5_i64));
        assert_eq!(
            value.denominator(),
            &Integer::from_big(num_bigint::BigInt::from(1) << 16383_u32)
        );
    }

    /// Records every request and admits it.
    #[derive(Default)]
    struct Recorder(Vec<ValueFundingRequest>);

    impl Reservation for Recorder {
        fn reserve(&mut self, bytes: usize) -> Result<(), ReservationDenied> {
            self.0.push(ValueFundingRequest::Reserve { bytes });
            Ok(())
        }

        fn mechanical_work(&mut self, units: u64) -> Result<(), ReservationDenied> {
            self.0.push(ValueFundingRequest::Work { units });
            Ok(())
        }

        fn initialize_integer(
            &mut self,
            previous_limbs32: usize,
            initialized_limbs32: usize,
        ) -> Result<(), ReservationDenied> {
            self.0.push(ValueFundingRequest::InitializeInteger {
                previous_limbs32,
                initialized_limbs32,
            });
            Ok(())
        }
    }

    fn wide_plan() -> Plan {
        Plan {
            width_bits: 128,
            parts: Some(Parts::of_dyadic(false, 1, 16383).expect("parts")),
        }
    }

    /// The 512-limb numerator is written in two steps of 256 limbs after one
    /// exact 2048-byte reservation; the denominator one is inline.
    #[test]
    #[ix_trace_rs::trace("FR-418-AC-2", "FR-418-AC-4")]
    fn a_wide_part_is_one_exact_block_written_in_steps_of_256_limbs() {
        let mut account =
            SelectedAccount::new(limits(), event(EventKind::ScalarSize, 0)).expect("account");
        let mut cursor = account.cursor();
        let mut recorder = Recorder::default();
        convert(
            wide_plan(),
            None,
            &mut cursor,
            event(EventKind::ResultRetention, 7),
            &mut recorder,
        )
        .expect("converted")
        .completed();
        let initialized =
            |previous_limbs32, initialized_limbs32| ValueFundingRequest::InitializeInteger {
                previous_limbs32,
                initialized_limbs32,
            };
        assert_eq!(
            recorder.0,
            [
                ValueFundingRequest::Work { units: 1 },
                ValueFundingRequest::Reserve { bytes: 2048 },
                ValueFundingRequest::Work { units: 256 },
                initialized(0, 256),
                ValueFundingRequest::Work { units: 256 },
                initialized(256, 256),
                ValueFundingRequest::Work { units: 1 },
                initialized(0, 1),
            ]
        );
    }

    /// W is exactly 7 (4 capacity and 3 compute blocks): a limit of 7 passes
    /// and a limit of 6 denies the seventh block, the third compute block,
    /// before any request is shown.
    #[test]
    #[ix_trace_rs::trace("FR-418-AC-2")]
    fn bulk_work_is_exact_and_one_short_denies_the_last_block_before_any_write() {
        for (limit, passes) in [(7_u64, true), (6, false)] {
            let mut account = SelectedAccount::new(
                ScalarLimits {
                    work_units: limit,
                    ..limits()
                },
                event(EventKind::ScalarSize, 0),
            )
            .expect("account");
            let mut cursor = account.cursor();
            let mut recorder = Recorder::default();
            let result = convert(
                wide_plan(),
                None,
                &mut cursor,
                event(EventKind::ResultRetention, 7),
                &mut recorder,
            );
            let consumed = |cursor: &Cursor<'_>| {
                cursor
                    .snapshot()
                    .consumed(LimitKind::WorkUnits)
                    .expect("counter")
            };
            if passes {
                assert!(result.is_ok());
                assert_eq!(consumed(&cursor), 7);
            } else {
                let Err(IeeeRationalV2Error::Admission(AdmissionResult::Denied(denial))) = result
                else {
                    panic!("a work denial, got {result:?}");
                };
                assert_eq!(
                    denial.event.kind,
                    EventKind::BulkCompute(BulkPhase::RationalCopy)
                );
                assert_eq!(denial.event.phase_block, Some(2));
                assert_eq!(denial.event.stream_ordinal, 6);
                assert_eq!(consumed(&cursor), 6);
                assert!(recorder.0.is_empty());
            }
        }
    }

    /// Cancellation after the first 256-limb step is seen before the second.
    #[test]
    #[ix_trace_rs::trace("FR-418-AC-2", "FR-418-AC-4")]
    fn cancellation_between_two_write_steps_stops_the_kernel() {
        struct CancelAfterSecondWork {
            cancel: crate::Cancel,
            works: u32,
        }
        impl Reservation for CancelAfterSecondWork {
            fn reserve(&mut self, _bytes: usize) -> Result<(), ReservationDenied> {
                Ok(())
            }

            fn mechanical_work(&mut self, _units: u64) -> Result<(), ReservationDenied> {
                self.works += 1;
                if self.works == 2 {
                    self.cancel.cancel(crate::CancelCause::Deadline);
                }
                Ok(())
            }
        }
        let cancel = crate::Cancel::new();
        let mut account = SelectedAccount::new(limits(), event(EventKind::ScalarSize, 0))
            .expect("account")
            .with_cancel(cancel.clone());
        let mut cursor = account.cursor();
        let mut reservation = CancelAfterSecondWork { cancel, works: 0 };
        let result = convert(
            wide_plan(),
            None,
            &mut cursor,
            event(EventKind::ResultRetention, 7),
            &mut reservation,
        );
        assert_eq!(result, Err(IeeeRationalV2Error::CancellationObserved));
        // Work requests: the operand and the first step; the second step is
        // never shown.
        assert_eq!(reservation.works, 2);
    }
}
