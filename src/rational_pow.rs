// SPDX-License-Identifier: AGPL-3.0-or-later
//! Rational integer-power on the shared accounting cursor, retaining no result.
//!
//! A quantity power composes this power with its own multiply or scale and
//! retains its final value once, so the power makes every grant of the work
//! and none for a result. The reduced fraction `n/d` has coprime parts, so
//! `(n/d)^e = n^e / d^e` is already reduced: no gcd and no normalization run,
//! and a negative exponent swaps the parts and moves the sign to the
//! numerator.
//!
//! The two parts are one aggregated schedule built from the integer power's
//! reference envelope ([`crate::evaluate_integer_pow_unretained_v2`]): one
//! size gate on the pair, the bulk blocks of the numerator's power then the
//! denominator's, one guarded kernel for both and, last, the optional domain
//! refusal. A denominator of one (an integer) or a part of magnitude one
//! contributes no multiply, so an integer-valued rational pays exactly what
//! the integer power of its numerator pays.

// The shared accounting stop types are large, as in `integer_pow.rs`.
#![allow(clippy::result_large_err)]

use alloc::vec::Vec;

use ix_trace_rs::implements;

use crate::accounting::LimitKind;
use crate::accounting_v2::{
    AdmissionResult, Cursor, EventDescriptor, EventKind, GrantRequest, PreflightOutcome,
    PreflightStop, SizeIncrement,
};
use crate::integer::{Integer, IntegerReserveError};
use crate::integer_pow::{
    event_at, exponent_magnitude, planned_result_bits, square_and_multiply, trivial_power,
    Envelope, IntegerPowV2Error, PhysicalReservation,
};
use crate::rational::{outside_domain_target, Rational, RationalDomain};
use crate::rational_unretained::FundedReservation;
use crate::reservation::Reservation;
use crate::v2_funded::V2Funded;
use crate::{Outcome, Refusal, Undefined, ValueFundingRequest};

/// Failure while evaluating a rational power through the shared cursor.
#[doc(hidden)]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RationalPowV2Error {
    /// Cancellation, a semantic-size denial or a request-shape failure (a
    /// `next_pending` whose stream ordinal is not the last grant's successor)
    /// stopped the operation before a grant committed.
    Preflight(PreflightStop),
    /// A logical grant was denied or cancelled while committing.
    Admission(AdmissionResult),
    /// Cancellation was observed between the grants and the kernel, or inside
    /// a bounded physical chunk of the kernel.
    CancellationObserved,
    /// The reserved exact kernel failed to allocate a block it was admitted,
    /// or the caller's reservation denied it.
    Kernel(IntegerReserveError),
    /// The size-derived reference envelope or a counter amount overflowed.
    SizeOverflow,
}

impl From<IntegerPowV2Error> for RationalPowV2Error {
    fn from(error: IntegerPowV2Error) -> Self {
        match error {
            IntegerPowV2Error::Preflight(stop) => Self::Preflight(stop),
            IntegerPowV2Error::Admission(stop) => Self::Admission(stop),
            IntegerPowV2Error::CancellationObserved => Self::CancellationObserved,
            IntegerPowV2Error::Kernel(error) => Self::Kernel(error),
            // The shared planning and kernel helpers never test a domain.
            IntegerPowV2Error::SizeOverflow | IntegerPowV2Error::DomainRefused => {
                Self::SizeOverflow
            }
        }
    }
}

/// One part of the fraction: its base, the power when no multiply is needed
/// and the reference envelope of the power otherwise.
struct Part<'a> {
    base: &'a Integer,
    trivial: Option<Integer>,
    envelope: Option<Envelope>,
}

impl<'a> Part<'a> {
    fn of(base: &'a Integer, exponent: &Integer, exponent_value: Option<u64>) -> Self {
        let trivial = trivial_power(base, exponent);
        let envelope = match &trivial {
            Some(_) => Some(Envelope::default()),
            None => exponent_value.and_then(|value| Envelope::of(base.magnitude_bits(), value)),
        };
        Self {
            base,
            trivial,
            envelope,
        }
    }
}

/// The size-derived schedule of one rational power.
struct Plan<'a> {
    numerator: Part<'a>,
    denominator: Part<'a>,
    exponent_value: Option<u64>,
    /// Both envelopes exist and are ordinary together.
    ordinary: bool,
    /// Either envelope overflowed its counters.
    overflowed: bool,
}

impl<'a> Plan<'a> {
    fn of(base: &'a Rational, exponent: &Integer) -> Self {
        let exponent_value = exponent_magnitude(exponent);
        let numerator = Part::of(base.numerator(), exponent, exponent_value);
        let denominator = Part::of(base.denominator(), exponent, exponent_value);
        let (ordinary, overflowed) = match (&numerator.envelope, &denominator.envelope) {
            (Some(numerator), Some(denominator)) => (!numerator.is_bulk_with(denominator), false),
            _ => (false, true),
        };
        Self {
            numerator,
            denominator,
            exponent_value,
            ordinary,
            overflowed,
        }
    }

    /// The bulk events in stream order: the numerator's power then the
    /// denominator's. None when the pair is ordinary or overflowed.
    fn bulk_events(&self) -> impl Iterator<Item = (EventKind, u64)> + '_ {
        let envelopes = match (&self.numerator.envelope, &self.denominator.envelope) {
            (Some(numerator), Some(denominator)) if !self.ordinary => {
                Some((numerator, denominator))
            }
            _ => None,
        };
        envelopes
            .into_iter()
            .flat_map(|(numerator, denominator)| numerator.events().chain(denominator.events()))
    }
}

/// A rational zero has no reciprocal.
fn is_undefined(base: &Rational, exponent: &Integer) -> bool {
    exponent.is_negative() && base.is_zero()
}

/// The grants of [`evaluate_rational_pow_unretained_v2`]: the size gate and
/// one per bulk block of the numerator's power then the denominator's. An
/// ordinary pair has the size gate alone, so there is always at least one. A
/// zero base with a negative exponent is `Undefined` before any grant and has
/// none.
///
/// The `next_pending` descriptor of that operation has the stream ordinal of
/// the cursor's pending event plus this count. An unrepresentable envelope is
/// [`RationalPowV2Error::SizeOverflow`].
#[doc(hidden)]
#[implements("FR-418-AC-2")]
pub fn rational_pow_unretained_v2_grants(
    base: &Rational,
    exponent: &Integer,
) -> Result<u64, RationalPowV2Error> {
    if is_undefined(base, exponent) {
        return Ok(0);
    }
    let plan = Plan::of(base, exponent);
    if plan.overflowed {
        return Err(RationalPowV2Error::SizeOverflow);
    }
    let blocks = match (&plan.numerator.envelope, &plan.denominator.envelope) {
        (Some(numerator), Some(denominator)) if !plan.ordinary => numerator
            .event_count()
            .zip(denominator.event_count())
            .and_then(|(numerator, denominator)| numerator.checked_add(denominator)),
        _ => Some(0),
    };
    blocks
        .and_then(|blocks| blocks.checked_add(1))
        .ok_or(RationalPowV2Error::SizeOverflow)
}

/// `base ^ exponent` through the caller's accounting cursor, without
/// retaining the result.
///
/// The fraction `n/d` is reduced, so the power is `n^|e| / d^|e|` for a
/// nonnegative exponent and `d^|e| / n^|e|`, sign moved to the numerator, for
/// a negative one. Exponent zero is `1/1`, a zero base with a positive
/// exponent is `0/1`, and a zero base with a negative exponent is
/// `Undefined::DivisionByZero` before any grant, with the cursor unmoved.
///
/// # Event stream
///
/// The cursor may be pending at any event kind; each grant is recorded at its
/// schedule's own kind and phase block, at the cursor's pending ordinal and
/// locus. The operation consumes, in order:
///
/// 1. `ScalarSize` (S): `IntegerBits` the larger of `bits(|n|^|e|)` and
///    `bits(d^|e|)` (the greater result part, as rational arithmetic gates on
///    the larger part), computed as [`Integer::power_product_bits`] does and
///    saturated at `u64::MAX`, and `ValueOccurrences` 2 (the operand and the
///    result). A denial here means no work and no allocation, so a huge
///    exponent is stopped here before any allocation.
/// 2. When the pair is bulk, the envelope grants, 1 W each: those of the
///    numerator's power (the reference envelope documented on
///    [`crate::evaluate_integer_pow_unretained_v2`], from `bits(|n|)` and
///    `|e|`) then those of the denominator's power. The pair is bulk when the
///    two envelopes' summed updates exceed 256 or their summed capacity
///    exceeds 512 bytes, as one operation; otherwise it is ordinary and has
///    no W. A part of magnitude one, a zero base and exponent zero have no
///    steps. An overflowed envelope is
///    [`RationalPowV2Error::SizeOverflow`] after the first S, the only grant,
///    which ends at `next_pending` with its stream ordinal replaced by `p + 1`
///    (the count of grants is not representable, so the caller cannot name the
///    ordinal after it).
/// 3. The kernel, which pays nothing: both powers by square-and-multiply
///    through one guarded reservation that polls cancellation at least every
///    256 primitives and that shows every request to `reservation`. A
///    cancellation seen before the kernel starts is
///    [`RationalPowV2Error::CancellationObserved`] with all grants paid.
/// 4. A result outside `domain` is `Outcome::Refused(RationalOutOfDomain)`
///    after every grant; there is no separate domain event.
///
/// No `ResultRetention` is granted: the owner retains its value once. The
/// sign fix of a negative exponent with a negative base (one absolute value
/// and one negation, each a linear copy of a part) runs in the same guarded
/// reservation and is covered by the size gate, as the clone of an integer
/// power's base is.
///
/// # Pending-event contract
///
/// Each grant is built at the cursor's pending stream ordinal and locus with
/// the kind and phase block of the schedule; the pending descriptor's own
/// kind and phase block are not compared, and only a stream ordinal that is
/// not the grant's is an error (`Preflight(Invalid)`). With `p` the pending
/// ordinal and `g` = [`rational_pow_unretained_v2_grants`], the grants are at
/// `p ..= p + g - 1` (the S then the bulk blocks), the last advances the
/// cursor to `next_pending`, whose stream ordinal must be `p + g`, and the owner
/// continues from it with its own event. After `Undefined` no grant was made
/// and the cursor is unmoved; after `Refused` every grant was made and the
/// cursor is at `next_pending`; after a failed or cancelled kernel the cursor
/// is at `next_pending`.
///
/// # Request sequence of the native channel
///
/// See [`evaluate_rational_pow_unretained_v2_with_funding`].
#[doc(hidden)]
#[implements("FR-418-AC-2")]
pub fn evaluate_rational_pow_unretained_v2(
    base: &Rational,
    exponent: &Integer,
    domain: Option<&RationalDomain>,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
    reservation: &mut dyn Reservation,
) -> Result<Outcome<Rational>, RationalPowV2Error> {
    if is_undefined(base, exponent) {
        return Ok(Outcome::Undefined(Undefined::DivisionByZero));
    }
    let numerator_bits = planned_result_bits(base.numerator(), exponent, cursor, reservation)?;
    let denominator_bits = planned_result_bits(base.denominator(), exponent, cursor, reservation)?;
    let plan = Plan::of(base, exponent);
    grant_schedule(
        &plan,
        numerator_bits.max(denominator_bits),
        cursor,
        next_pending,
    )?;
    let value = run_kernel(&plan, exponent, cursor, reservation)?;
    if let Some(domain) = domain {
        let outside =
            outside_domain_target(domain, &value, cursor, reservation).map_err(|stop| {
                stop.into_error(
                    RationalPowV2Error::CancellationObserved,
                    RationalPowV2Error::Kernel,
                )
            })?;
        if let Some(target) = outside {
            return Ok(Outcome::Refused(Refusal::RationalOutOfDomain { target }));
        }
    }
    Ok(Outcome::Completed(value))
}

/// [`evaluate_rational_pow_unretained_v2`] with the caller's native funding as
/// its only channel.
///
/// Every native request of the operation reaches `before` exactly once, in
/// execution order and before it takes effect: the size planning of the
/// numerator's power then the denominator's (their limb work, one request per
/// limb of the base and per precision step, cancellation polled at each), then
/// each `Reserve`, `Work` and `InitializeInteger` of the guarded kernel in
/// operation order (the numerator's multiplies, the denominator's, then the
/// sign fix). A refusal by `before` is [`V2Funded::Funding`] carrying the
/// caller's error unchanged; grants already made stay paid and no value is
/// returned. Every other stop is [`V2Funded::Accounting`]. The event stream,
/// the pending-event contract and the cancellation points are those of
/// [`evaluate_rational_pow_unretained_v2`].
#[doc(hidden)]
#[implements("FR-418-AC-2")]
pub fn evaluate_rational_pow_unretained_v2_with_funding<E>(
    base: &Rational,
    exponent: &Integer,
    domain: Option<&RationalDomain>,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
    before: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
) -> Result<Outcome<Rational>, V2Funded<E, RationalPowV2Error>> {
    let mut funded = FundedReservation {
        before,
        refusal: None,
    };
    let result = evaluate_rational_pow_unretained_v2(
        base,
        exponent,
        domain,
        cursor,
        next_pending,
        &mut funded,
    );
    funded.finish(result)
}

/// Make the size gate and the bulk grants. The last grant names
/// `next_pending`.
fn grant_schedule(
    plan: &Plan<'_>,
    bits: u64,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
) -> Result<(), RationalPowV2Error> {
    let successor = |cursor: &Cursor<'_>, upcoming: Option<(EventKind, u64)>| {
        let pending = cursor.pending();
        match upcoming {
            Some((kind, block)) => pending
                .stream_ordinal
                .checked_add(1)
                .map(|stream_ordinal| EventDescriptor {
                    kind,
                    stream_ordinal,
                    phase_block: Some(block),
                    locus: pending.locus.clone(),
                })
                .ok_or(RationalPowV2Error::SizeOverflow),
            None => Ok(next_pending.clone()),
        }
    };
    let mut events = plan.bulk_events().peekable();
    // An overflowed envelope has no schedule and its count of grants is not
    // representable, so the caller cannot name the ordinal after it: the S is
    // the only grant and ends at the caller's slot, with the ordinal that
    // follows the S.
    let following = if plan.overflowed {
        let ordinal = cursor
            .pending()
            .stream_ordinal
            .checked_add(1)
            .ok_or(RationalPowV2Error::SizeOverflow)?;
        EventDescriptor {
            stream_ordinal: ordinal,
            ..next_pending.clone()
        }
    } else {
        successor(cursor, events.peek().copied())?
    };
    grant(
        cursor,
        (EventKind::ScalarSize, None),
        0,
        alloc::vec![
            SizeIncrement {
                kind: LimitKind::IntegerBits,
                amount: bits,
            },
            SizeIncrement {
                kind: LimitKind::ValueOccurrences,
                amount: 2,
            },
        ],
        following,
    )?;
    if plan.overflowed {
        return Err(RationalPowV2Error::SizeOverflow);
    }
    while let Some((kind, block)) = events.next() {
        let following = successor(cursor, events.peek().copied())?;
        grant(cursor, (kind, Some(block)), 1, Vec::new(), following)?;
    }
    Ok(())
}

fn grant(
    cursor: &mut Cursor<'_>,
    (kind, phase_block): (EventKind, Option<u64>),
    work: u64,
    sizes: Vec<SizeIncrement>,
    next_pending: EventDescriptor,
) -> Result<(), RationalPowV2Error> {
    let token = match cursor.preflight(GrantRequest {
        event: event_at(cursor, (kind, phase_block)),
        next_pending,
        work,
        results: 0,
        projection: 0,
        sizes,
    }) {
        PreflightOutcome::Ready(token) => token,
        PreflightOutcome::Stopped(stop) => return Err(RationalPowV2Error::Preflight(stop)),
    };
    match cursor.commit(token) {
        AdmissionResult::Granted(_) => Ok(()),
        stopped => Err(RationalPowV2Error::Admission(stopped)),
    }
}

/// Both powers and the sign fix through one guarded reservation.
fn run_kernel(
    plan: &Plan<'_>,
    exponent: &Integer,
    cursor: &mut Cursor<'_>,
    reservation: &mut dyn Reservation,
) -> Result<Rational, RationalPowV2Error> {
    if cursor.observe_cancellation().is_some() {
        return Err(RationalPowV2Error::CancellationObserved);
    }
    let mut guarded = PhysicalReservation::new(cursor, reservation);
    let value = power_parts(plan, exponent, &mut guarded);
    value.map_err(|error| match error {
        IntegerReserveError::Denied if guarded.cancelled() => {
            RationalPowV2Error::CancellationObserved
        }
        error => RationalPowV2Error::Kernel(error),
    })
}

fn power_parts(
    plan: &Plan<'_>,
    exponent: &Integer,
    reservation: &mut PhysicalReservation<'_, '_>,
) -> Result<Rational, IntegerReserveError> {
    let power = |part: &Part<'_>, reservation: &mut PhysicalReservation<'_, '_>| match &part.trivial
    {
        Some(value) => Ok(value.clone()),
        None => match plan.exponent_value {
            Some(value) => square_and_multiply(part.base, value, reservation),
            // An unrepresentable exponent overflowed the plan, which stops
            // after the size gate, before any kernel runs.
            None => Err(IntegerReserveError::Denied),
        },
    };
    let numerator = power(&plan.numerator, reservation)?;
    let denominator = power(&plan.denominator, reservation)?;
    if !exponent.is_negative() {
        return Ok(Rational::from_copied_parts(numerator, denominator));
    }
    // The reciprocal of `p/q` is `q/p`, with the sign carried by the numerator.
    if numerator.is_negative() {
        let magnitude = numerator.abs_reserved(reservation)?;
        let negated = Integer::zero().sub_reserved(&denominator, reservation)?;
        return Ok(Rational::from_copied_parts(negated, magnitude));
    }
    Ok(Rational::from_copied_parts(denominator, numerator))
}
