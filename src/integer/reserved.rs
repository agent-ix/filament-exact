// SPDX-License-Identifier: AGPL-3.0-or-later
//! Integer parsing, addition, multiplication, exact division and greatest
//! common divisor that ask a [`Reservation`] for every limb block before
//! requesting it (FR-396).
//!
//! Every block is a `Vec<u32>` requested once with its exact capacity, and the
//! amount asked is that capacity in bytes. Operands are read as limb slices, so
//! reading, comparing and testing signs allocate nothing. The unmetered
//! `Integer` operations run these with [`Unlimited`].
//!
//! The hot loops read two 32-bit limbs at a time as one 64-bit digit and
//! accumulate in 128 bits. A block that holds 64-bit digits has an even limb
//! count, with a zero pad limb on top when the value has an odd count.

// The digit loops walk limb pairs with `chunks_exact` so the odd remainder limb
// stays reachable beside the pairs and the in-place `rev()` shifts read alike.
#![allow(clippy::chunks_exact_to_as_chunks)]

use alloc::alloc::{handle_alloc_error, Layout};
use alloc::vec::Vec;
use core::cmp::Ordering;
use ix_trace_rs::implements;

use num_bigint::Sign;

use super::{Integer, IntegerRepr, NonCanonicalInteger, NonZeroInteger};
use crate::reservation::{Reservation, ReservationDenied, Unlimited};
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_spec)]
pub(super) const LIMB_BYTES: usize = 4;
#[cfg(not(verus_keep_ghost))]
const _: () = assert!(LIMB_BYTES == core::mem::size_of::<u32>());
/// Decimal digits folded into one 64-bit multiply-add when parsing (10^19 < 2^64).
const DIGIT_CHUNK: usize = 19;
/// The shorter factor length, in limbs, from which multiplication splits
/// (Karatsuba). Below it the schoolbook rows are faster.
const KARATSUBA_LIMBS: usize = 64;
const COPY_STRIDE: usize = 256;

#[cfg(test)]
pub(crate) mod phase_probe {
    use core::cell::Cell;
    #[derive(Clone, Copy)]
    pub(crate) enum Phase {
        Copy,
        Add,
        Gcd,
    }
    std::thread_local! {static COUNTS:Cell<[usize;3]>=const{Cell::new([0;3])};}
    pub(crate) fn reset() {
        COUNTS.with(|counts| counts.set([0; 3]));
    }
    pub(crate) fn hit(phase: Phase) {
        COUNTS.with(|counts| {
            let mut value = counts.get();
            value[phase as usize] += 1;
            counts.set(value);
        });
    }
    pub(crate) fn count(phase: Phase) -> usize {
        COUNTS.with(|counts| counts.get()[phase as usize])
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires old(target)@.len() == source@.len() <= 4,
    ensures result.is_ok() ==> final(target)@ == source@
))]
fn copy_limbs(
    target: &mut [u32],
    source: &[u32],
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<(), IntegerReserveError> {
    if target.len() == source.len() && source.len() <= 4 {
        if !source.is_empty() {
            #[cfg(test)]
            phase_probe::hit(phase_probe::Phase::Copy);
            if reservation.poll().is_err() {
                return Err(IntegerReserveError::Denied);
            }
            copy_admitted_slice(target, source);
        }
        return Ok(());
    }
    #[cfg(verus_keep_ghost)]
    proof! { assert(false); }
    copy_limb_chunks(target, source, reservation)
}

// The standard slice primitive copies an already admitted, equal-sized block.
#[cfg_attr(verus_keep_ghost, verus_spec(
    requires old(target)@.len() == source@.len(),
    ensures final(target)@ == source@
))]
#[cfg_attr(verus_keep_ghost, verifier::external_body)]
fn copy_admitted_slice(target: &mut [u32], source: &[u32]) {
    target.copy_from_slice(source);
}

#[cfg_attr(verus_keep_ghost, verus_spec)]
#[cfg_attr(verus_keep_ghost, verifier::external_body)]
fn copy_limb_chunks(
    target: &mut [u32],
    source: &[u32],
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<(), IntegerReserveError> {
    for (target, source) in target
        .chunks_mut(COPY_STRIDE)
        .zip(source.chunks(COPY_STRIDE))
    {
        #[cfg(test)]
        phase_probe::hit(phase_probe::Phase::Copy);
        reservation.poll()?;
        target.copy_from_slice(source);
    }
    Ok(())
}

fn fill_limbs(
    target: &mut [u32],
    value: u32,
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<(), IntegerReserveError> {
    for target in target.chunks_mut(COPY_STRIDE) {
        reservation.poll()?;
        target.fill(value);
    }
    Ok(())
}

/// A reserved integer operation could not obtain its storage.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum IntegerReserveError {
    /// The caller's reservation refused a limb block; nothing was allocated for it.
    #[error("integer limb reservation denied")]
    Denied,
    /// The allocator refused a block the reservation had admitted.
    #[error("integer limb allocation of {requested} bytes failed")]
    Allocation {
        /// Bytes of the failed block, `usize::MAX` if the size overflows `usize`.
        requested: usize,
    },
}

impl From<ReservationDenied> for IntegerReserveError {
    fn from(_: ReservationDenied) -> Self {
        Self::Denied
    }
}

#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-7", "FR-418-AC-9")]
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires
        super::verus_comparison::canonical(magnitude@),
        super::verus_comparison::inline_from_magnitude(
            negative, super::verus_comparison::limb_sum(magnitude@),
        ).is_some(),
    ensures result matches Ok(value) ==> value.inline_view()
        == super::verus_comparison::inline_from_magnitude(
            negative, super::verus_comparison::limb_sum(magnitude@),
        )
))]
fn copy_magnitude_reserved(
    magnitude: &[u32],
    negative: bool,
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<Integer, IntegerReserveError> {
    let mut limbs = match limb_block(magnitude.len(), reservation) {
        Ok(limbs) => limbs,
        Err(error) => return Err(error),
    };
    if let Err(error) = copy_limbs(limbs.limbs.as_mut_slice(), magnitude, reservation) {
        return Err(error);
    }
    Integer::from_limbs(negative, limbs, reservation)
}

#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-7", "FR-418-AC-9")]
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires value.inline_view().is_some(),
    ensures result matches Ok(copy) ==> copy.inline_view() == value.inline_view()
))]
fn copy_reserved(
    value: &Integer,
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<Integer, IntegerReserveError> {
    let magnitude = value.magnitude();
    copy_magnitude_reserved(magnitude.as_slice(), value.is_negative(), reservation)
}

/// A reserved parse refused its text or its storage.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum IntegerParseError {
    /// The text is not the canonical spelling `^(0|-?[1-9][0-9]*)$`.
    #[error(transparent)]
    NonCanonical(#[from] NonCanonicalInteger),
    /// The text is canonical but its limb storage was refused.
    #[error(transparent)]
    Reserve(#[from] IntegerReserveError),
}

impl From<ReservationDenied> for IntegerParseError {
    #[implements("FR-418-AC-2", "FR-418-AC-4")]
    fn from(_: ReservationDenied) -> Self {
        Self::Reserve(IntegerReserveError::Denied)
    }
}

/// A limb allocation and the lease that follows it.
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct LimbBlock {
    limbs: Vec<u32>,
    lease: Option<crate::StorageLease>,
}

impl core::ops::Deref for LimbBlock {
    type Target = Vec<u32>;

    fn deref(&self) -> &Self::Target {
        &self.limbs
    }
}

impl core::ops::DerefMut for LimbBlock {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.limbs
    }
}

/// Request one zeroed block of `len` limbs, asking `reservation` first.
#[implements("FR-418-AC-2")]
#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result matches Ok(block) ==> (
        block.limbs@.len() == len
        && forall|i: int| 0 <= i < len ==> #[trigger] block.limbs@[i] == 0
    )
))]
fn limb_block(
    len: usize,
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<LimbBlock, IntegerReserveError> {
    if len == 0 {
        return Ok(LimbBlock {
            limbs: Vec::new(),
            lease: None,
        });
    }
    let Some(bytes) = len.checked_mul(LIMB_BYTES) else {
        return Err(IntegerReserveError::Allocation {
            requested: usize::MAX,
        });
    };
    if !limb_layout_admits(len) {
        return Err(IntegerReserveError::Allocation { requested: bytes });
    }
    if reservation.initialize_integer(0, len).is_err() {
        return Err(IntegerReserveError::Denied);
    }
    // On a denied initialization poll, release the lease before dropping
    // the buffer. Its allocation still happens after the reservation.
    let mut block: Vec<u32>;
    let lease = match reservation.reserve_block(bytes) {
        Ok(lease) => lease,
        Err(_) => return Err(IntegerReserveError::Denied),
    };
    block = match allocate_empty_limb_buffer(len, bytes) {
        Ok(block) => block,
        Err(error) => return Err(error),
    };
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            block@.len() <= len,
            forall|i: int| 0 <= i < block@.len() ==> #[trigger] block@[i] == 0,
        decreases len - block@.len(),
    ))]
    while block.len() < len {
        if reservation.poll().is_err() {
            return Err(IntegerReserveError::Denied);
        }
        block.push(0);
    }
    Ok(LimbBlock {
        limbs: block,
        lease,
    })
}

// Layout validation and the actual allocation are mechanical boundaries.
#[cfg_attr(verus_keep_ghost, verus_spec)]
#[cfg_attr(verus_keep_ghost, verifier::external_body)]
fn limb_layout_admits(len: usize) -> bool {
    Layout::array::<u32>(len).is_ok()
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result matches Ok(buffer) ==> buffer@.len() == 0
))]
#[cfg_attr(verus_keep_ghost, verifier::external_body)]
fn allocate_empty_limb_buffer(len: usize, bytes: usize) -> Result<Vec<u32>, IntegerReserveError> {
    let mut buffer = Vec::new();
    buffer
        .try_reserve_exact(len)
        .map_err(|_| IntegerReserveError::Allocation { requested: bytes })?;
    Ok(buffer)
}

/// `len` rounded up to a whole number of 64-bit digits, in limbs.
fn even(len: usize) -> usize {
    len.saturating_add(len & 1)
}

/// Unwrap the result of an operation run with [`Unlimited`]: it cannot be
/// denied, and an allocator failure aborts as an infallible allocation does.
fn infallible<T>(result: Result<T, IntegerReserveError>) -> T {
    match result {
        Ok(value) => value,
        Err(IntegerReserveError::Denied) => unreachable!("the unlimited reservation never denies"),
        Err(IntegerReserveError::Allocation { requested }) => handle_alloc_error(
            Layout::from_size_align(requested, LIMB_BYTES).unwrap_or(Layout::new::<u32>()),
        ),
    }
}

/// Compare magnitudes without allocating.
#[implements("FR-418-AC-2", "FR-418-AC-7", "FR-418-AC-8", "FR-418-AC-9")]
fn compare_magnitudes_reserved(
    left: &[u32],
    right: &[u32],
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<Ordering, IntegerReserveError> {
    reservation.poll()?;
    let order = left.len().cmp(&right.len());
    if order.is_ne() {
        return Ok(order);
    }
    for (a, b) in left.iter().rev().zip(right.iter().rev()) {
        reservation.poll()?;
        let order = a.cmp(b);
        if order.is_ne() {
            return Ok(order);
        }
    }
    Ok(Ordering::Equal)
}

/// Drop high zero limbs, keeping the block's capacity.
#[implements("FR-418-AC-2", "FR-418-AC-7", "FR-418-AC-8", "FR-418-AC-9")]
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires super::verus_comparison::canonical(old(limbs)@),
    ensures final(limbs)@ == old(limbs)@
))]
fn trim_reserved(
    limbs: &mut Vec<u32>,
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<(), IntegerReserveError> {
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            limbs@ == old(limbs)@,
            super::verus_comparison::canonical(limbs@),
        decreases limbs@.len(),
    ))]
    loop {
        if reservation.poll().is_err() {
            return Err(IntegerReserveError::Denied);
        }
        if limbs.is_empty() || limbs[limbs.len() - 1] != 0 {
            return Ok(());
        }
        #[cfg(verus_keep_ghost)]
        proof! {
            assert(limbs@.last() == limbs@[limbs@.len() as int - 1]);
            assert(false);
        }
        limbs.pop();
    }
}

#[implements("FR-418-AC-2", "FR-418-AC-7", "FR-418-AC-9")]
fn trimmed<'a>(
    mut limbs: &'a [u32],
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<&'a [u32], IntegerReserveError> {
    loop {
        reservation.poll()?;
        match limbs {
            [rest @ .., 0] => limbs = rest,
            _ => return Ok(limbs),
        }
    }
}

/// The 64-bit digit at digit index `at` of a limb slice.
fn digit(limbs: &[u32], at: usize) -> u64 {
    u64::from(limbs[2 * at]) | (u64::from(limbs[2 * at + 1]) << 32)
}

fn set_digit(limbs: &mut [u32], at: usize, value: u64) {
    limbs[2 * at] = value as u32;
    limbs[2 * at + 1] = (value >> 32) as u32;
}

fn pair(limbs: &[u32]) -> u64 {
    u64::from(limbs[0]) | (u64::from(limbs[1]) << 32)
}

/// Add `carry` into `limbs`, propagating; the sum must fit.
#[implements("FR-418-AC-2", "FR-418-AC-7", "FR-418-AC-8", "FR-418-AC-9")]
fn add_carry(
    limbs: &mut [u32],
    carry: u64,
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<(), IntegerReserveError> {
    let mut carry = u128::from(carry);
    for limb in limbs {
        reservation.poll()?;
        if carry == 0 {
            return Ok(());
        }
        let sum = u128::from(*limb) + carry;
        *limb = sum as u32;
        carry = sum >> 32;
    }
    Ok(())
}

/// `dst += src` where `src.len() <= dst.len()`; the sum must fit `dst`.
#[implements("FR-418-AC-2", "FR-418-AC-7", "FR-418-AC-8", "FR-418-AC-9")]
fn add_assign(
    dst: &mut [u32],
    src: &[u32],
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<(), IntegerReserveError> {
    let (head, tail) = dst.split_at_mut(src.len());
    let mut carry = 0_u64;
    for (d, s) in head.iter_mut().zip(src) {
        #[cfg(test)]
        phase_probe::hit(phase_probe::Phase::Add);
        reservation.poll()?;
        let sum = u64::from(*d) + u64::from(*s) + carry;
        *d = sum as u32;
        carry = sum >> 32;
    }
    add_carry(tail, carry, reservation)?;
    Ok(())
}

/// `dst -= src` where `src.len() <= dst.len()` and `dst >= src`.
#[implements("FR-418-AC-2", "FR-418-AC-7", "FR-418-AC-8", "FR-418-AC-9")]
fn sub_assign(
    dst: &mut [u32],
    src: &[u32],
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<(), IntegerReserveError> {
    let (head, tail) = dst.split_at_mut(src.len());
    let mut borrow = 0_u64;
    for (d, s) in head.iter_mut().zip(src) {
        reservation.poll()?;
        let (difference, first) = d.overflowing_sub(*s);
        let (difference, second) = difference.overflowing_sub(borrow as u32);
        *d = difference;
        borrow = u64::from(first | second);
    }
    for limb in tail {
        reservation.poll()?;
        if borrow == 0 {
            return Ok(());
        }
        let (difference, under) = limb.overflowing_sub(1);
        *limb = difference;
        borrow = u64::from(under);
    }
    Ok(())
}

/// `out += x * b` for a row whose limbs from `b.len()` up are still zero (the
/// schoolbook rows climb by two limbs, so the previous row stopped short of
/// them): the final carry is stored, not added. `out` holds at least
/// `b.len() + 1` limbs, and `b.len() + 2` when `x` needs 33 or more bits.
#[implements("FR-418-AC-2")]
fn add_mul_row(
    out: &mut [u32],
    x: u64,
    b: &[u32],
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<(), IntegerReserveError> {
    reservation.poll()?;
    let pairs = b.len() / 2;
    let (head, tail) = out.split_at_mut(2 * pairs);
    let mut carry = 0_u64;
    for (o, y) in head.chunks_exact_mut(2).zip(b.chunks_exact(2)) {
        reservation.poll()?;
        let t = u128::from(x) * u128::from(pair(y)) + u128::from(pair(o)) + u128::from(carry);
        o[0] = t as u32;
        o[1] = (t >> 32) as u32;
        carry = (t >> 64) as u64;
    }
    let spill = if let [last] = b.chunks_exact(2).remainder() {
        let t = u128::from(x) * u128::from(*last) + u128::from(pair(tail)) + u128::from(carry);
        tail[0] = t as u32;
        tail[1] = (t >> 32) as u32;
        (t >> 64) as u64
    } else {
        carry
    };
    let from = tail.len().min(2) * usize::from(b.len() % 2 == 1);
    if let Some(slot) = tail.get_mut(from) {
        *slot = spill as u32;
    }
    if let Some(slot) = tail.get_mut(from + 1) {
        *slot = (spill >> 32) as u32;
    }
    Ok(())
}

/// Schoolbook `out = a * b` for `out.len() == a.len() + b.len()`.
#[implements("FR-418-AC-2")]
fn mul_school(
    out: &mut [u32],
    a: &[u32],
    b: &[u32],
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<(), IntegerReserveError> {
    for limb in out.iter_mut() {
        reservation.poll()?;
        *limb = 0;
    }
    for (row, x) in a.chunks_exact(2).enumerate() {
        add_mul_row(&mut out[2 * row..], pair(x), b, reservation)?;
    }
    if let [last] = a.chunks_exact(2).remainder() {
        add_mul_row(&mut out[a.len() - 1..], u64::from(*last), b, reservation)?;
    }
    Ok(())
}

/// Limbs of scratch `mul_limbs` needs for an `na` by `nb` product, `na >= nb`.
#[implements("FR-418-AC-2")]
fn mul_scratch(
    na: usize,
    nb: usize,
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<usize, IntegerReserveError> {
    reservation.poll()?;
    if nb < KARATSUBA_LIMBS {
        return Ok(0);
    }
    let half = na.div_ceil(2);
    if nb <= half {
        let remainder = na % nb;
        let mut deepest = mul_scratch(nb, nb, reservation)?;
        if remainder != 0 {
            deepest = deepest.max(mul_scratch(nb, remainder, reservation)?);
        }
        return Ok(2 * nb + deepest);
    }
    let deepest = mul_scratch(half + 1, half + 1, reservation)?
        .max(mul_scratch(half, half, reservation)?)
        .max(mul_scratch(na - half, nb - half, reservation)?);
    Ok(2 * (half + 1) + 2 * half + 2 + deepest)
}

/// `out = a * b` for `a.len() >= b.len()` and `out.len() == a.len() + b.len()`,
/// using Karatsuba above [`KARATSUBA_LIMBS`] with `scratch` of at least
/// `mul_scratch(a.len(), b.len())` limbs.
#[implements("FR-418-AC-2", "FR-418-AC-7", "FR-418-AC-9")]
fn mul_limbs(
    out: &mut [u32],
    a: &[u32],
    b: &[u32],
    scratch: &mut [u32],
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<(), IntegerReserveError> {
    reservation.poll()?;
    let (na, nb) = (a.len(), b.len());
    if nb < KARATSUBA_LIMBS {
        return mul_school(out, a, b, reservation);
    }
    let half = na.div_ceil(2);
    if nb <= half {
        // Unbalanced: multiply chunks of `a` the size of `b` and accumulate.
        let (product, rest) = scratch.split_at_mut(2 * nb);
        for limb in out.iter_mut() {
            reservation.poll()?;
            *limb = 0;
        }
        for (at, chunk) in a.chunks(nb).enumerate() {
            let product = &mut product[..chunk.len() + nb];
            mul_limbs(product, b, chunk, rest, reservation)?;
            add_assign(&mut out[at * nb..], product, reservation)?;
        }
        return Ok(());
    }
    // Copies admit exactly their initialized slice plus the padding limb;
    // add/sub and trimming admit each actual fixed-width step themselves.
    let (a0, a1) = a.split_at(half);
    let (b0, b1) = b.split_at(half);
    let (sum_a, rest) = scratch.split_at_mut(half + 1);
    let (sum_b, rest) = rest.split_at_mut(half + 1);
    let (middle, rest) = rest.split_at_mut(2 * half + 2);
    let (low, high) = out.split_at_mut(2 * half);
    mul_limbs(low, a0, b0, rest, reservation)?;
    mul_limbs(high, a1, b1, rest, reservation)?;
    copy_limbs(&mut sum_a[..half], a0, reservation)?;
    sum_a[half] = 0;
    add_assign(sum_a, a1, reservation)?;
    copy_limbs(&mut sum_b[..half], b0, reservation)?;
    sum_b[half] = 0;
    add_assign(sum_b, b1, reservation)?;
    mul_limbs(middle, sum_a, sum_b, rest, reservation)?;
    sub_assign(middle, low, reservation)?;
    sub_assign(middle, high, reservation)?;
    add_assign(&mut out[half..], trimmed(middle, reservation)?, reservation)?;
    Ok(())
}

/// Divide the value in `quotient` (a dividend padded to whole digits) by a
/// one-digit divisor in place.
#[implements("FR-418-AC-2", "FR-418-AC-7", "FR-418-AC-8", "FR-418-AC-9")]
fn divide_short(
    quotient: &mut [u32],
    divisor: u64,
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<u64, IntegerReserveError> {
    let mut remainder = 0_u128;
    for at in (0..quotient.len() / 2).rev() {
        reservation.poll()?;
        let current = (remainder << 64) | u128::from(digit(quotient, at));
        set_digit(quotient, at, (current / u128::from(divisor)) as u64);
        remainder = current % u128::from(divisor);
    }
    Ok(remainder as u64)
}

/// Shift a block of whole digits left by `bits < 64`, in place.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn shift_left_digits(
    limbs: &mut [u32],
    bits: u32,
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<(), IntegerReserveError> {
    if bits == 0 {
        return Ok(());
    }
    for at in (1..limbs.len() / 2).rev() {
        reservation.poll()?;
        let shifted = (digit(limbs, at) << bits) | (digit(limbs, at - 1) >> (64 - bits));
        set_digit(limbs, at, shifted);
    }
    let first = digit(limbs, 0) << bits;
    set_digit(limbs, 0, first);
    Ok(())
}

/// Knuth's algorithm D in base 2^64: `quotient = u / v` for a normalized `v` of
/// at least two digits (top bit set) and a dividend work copy `u` one digit
/// longer than the dividend. The remainder is left in `u`.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn divide_normalized(
    u: &mut [u32],
    v: &[u32],
    quotient: &mut [u32],
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<(), IntegerReserveError> {
    let n = v.len() / 2;
    let top = u128::from(digit(v, n - 1));
    let next = u128::from(digit(v, n - 2));
    for j in (0..quotient.len() / 2).rev() {
        reservation.poll()?;
        let numerator = (u128::from(digit(u, j + n)) << 64) | u128::from(digit(u, j + n - 1));
        let mut estimate = numerator / top;
        let mut remainder = numerator % top;
        loop {
            reservation.poll()?;
            if !(estimate >> 64 != 0
                || estimate * next > ((remainder << 64) | u128::from(digit(u, j + n - 2))))
            {
                break;
            }
            estimate -= 1;
            remainder += top;
            if remainder >> 64 != 0 {
                break;
            }
        }
        let mut estimate = estimate as u64;
        let window = &mut u[2 * j..2 * (j + n) + 2];
        let (body, head) = window.split_at_mut(2 * n);
        let mut carry = 0_u64;
        let mut borrow = 0_u64;
        for (u_digit, v_digit) in body.chunks_exact_mut(2).zip(v.chunks_exact(2)) {
            reservation.poll()?;
            let product = u128::from(estimate) * u128::from(pair(v_digit)) + u128::from(carry);
            carry = (product >> 64) as u64;
            let (difference, first) = pair(u_digit).overflowing_sub(product as u64);
            let (difference, second) = difference.overflowing_sub(borrow);
            borrow = u64::from(first | second);
            u_digit[0] = difference as u32;
            u_digit[1] = (difference >> 32) as u32;
        }
        let (difference, first) = pair(head).overflowing_sub(carry);
        let (difference, second) = difference.overflowing_sub(borrow);
        head[0] = difference as u32;
        head[1] = (difference >> 32) as u32;
        if first | second {
            estimate -= 1;
            let mut carry = 0_u64;
            for (u_digit, v_digit) in body.chunks_exact_mut(2).zip(v.chunks_exact(2)) {
                reservation.poll()?;
                let sum = u128::from(pair(u_digit)) + u128::from(pair(v_digit)) + u128::from(carry);
                u_digit[0] = sum as u32;
                u_digit[1] = (sum >> 32) as u32;
                carry = (sum >> 64) as u64;
            }
            let top_digit = pair(head).wrapping_add(carry);
            head[0] = top_digit as u32;
            head[1] = (top_digit >> 32) as u32;
        }
        set_digit(quotient, j, estimate);
    }
    Ok(())
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn trailing_zero_bits(
    limbs: &[u32],
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<usize, IntegerReserveError> {
    for (at, limb) in limbs.iter().enumerate() {
        reservation.poll()?;
        if *limb != 0 {
            return Ok(at * 32 + limb.trailing_zeros() as usize);
        }
    }
    Ok(0)
}

/// Keep a block of whole digits no longer than its significant limbs need.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn trim_to_digits(
    limbs: &mut Vec<u32>,
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<(), IntegerReserveError> {
    let significant = trimmed(limbs, reservation)?.len();
    limbs.truncate(even(significant));
    Ok(())
}

/// `x -= y` for blocks of whole digits with `x >= y`.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn sub_digits(
    x: &mut [u32],
    y: &[u32],
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<(), IntegerReserveError> {
    let (head, tail) = x.split_at_mut(y.len());
    let mut borrow = 0_u64;
    for (xd, yd) in head.chunks_exact_mut(2).zip(y.chunks_exact(2)) {
        reservation.poll()?;
        let (d, first) = pair(xd).overflowing_sub(pair(yd));
        let (d, second) = d.overflowing_sub(borrow);
        borrow = u64::from(first | second);
        xd[0] = d as u32;
        xd[1] = (d >> 32) as u32;
    }
    for xd in tail.chunks_exact_mut(2) {
        reservation.poll()?;
        if borrow == 0 {
            return Ok(());
        }
        let (d, under) = pair(xd).overflowing_sub(borrow);
        borrow = u64::from(under);
        xd[0] = d as u32;
        xd[1] = (d >> 32) as u32;
    }
    Ok(())
}

/// `x >>= bits` for a block of whole digits, leaving a trimmed block of whole
/// digits.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn shift_right_digits(
    x: &mut Vec<u32>,
    bits: usize,
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<(), IntegerReserveError> {
    let removed = (2 * (bits / 64)).min(x.len());
    let remaining = x.len() - removed;
    for start in (0..remaining).step_by(COPY_STRIDE) {
        let end = start.saturating_add(COPY_STRIDE).min(remaining);
        reservation.poll()?;
        x.copy_within(start + removed..end + removed, start);
    }
    x.truncate(remaining);
    let bits = (bits % 64) as u32;
    if bits != 0 {
        let mut carry = 0_u64;
        for xd in x.chunks_exact_mut(2).rev() {
            reservation.poll()?;
            let cur = pair(xd);
            let next = cur << (64 - bits);
            let shifted = (cur >> bits) | carry;
            carry = next;
            xd[0] = shifted as u32;
            xd[1] = (shifted >> 32) as u32;
        }
    }
    trim_to_digits(x, reservation)?;
    Ok(())
}

/// Shift left by `bits`; the result is no larger than the block's capacity
/// because the caller shifts back a value no larger than the first operand.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn shift_left_in_capacity(
    limbs: &mut Vec<u32>,
    bits: usize,
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<(), IntegerReserveError> {
    let whole = bits / 32;
    let original = limbs.len();
    let shifted_len = original
        .checked_add(whole)
        .ok_or(IntegerReserveError::Allocation {
            requested: usize::MAX,
        })?;
    if shifted_len > limbs.capacity() {
        return Err(IntegerReserveError::Allocation {
            requested: shifted_len.saturating_mul(4),
        });
    }
    while limbs.len() < shifted_len {
        let next = limbs.len().saturating_add(COPY_STRIDE).min(shifted_len);
        reservation.poll()?;
        limbs.resize(next, 0);
    }
    let mut end = original;
    while end > 0 {
        let start = end.saturating_sub(COPY_STRIDE);
        reservation.poll()?;
        limbs.copy_within(start..end, start + whole);
        end = start;
    }
    fill_limbs(&mut limbs[..whole], 0, reservation)?;
    let bits = (bits % 32) as u32;
    if bits != 0 {
        let mut carry = 0_u32;
        for limb in limbs.iter_mut().skip(whole) {
            reservation.poll()?;
            let next = *limb >> (32 - bits);
            *limb = (*limb << bits) | carry;
            carry = next;
        }
        if carry != 0 {
            limbs.push(carry);
        }
    }
    Ok(())
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn binary_gcd_u128(
    mut left: u128,
    mut right: u128,
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<u128, IntegerReserveError> {
    reservation.poll()?;
    if left == 0 || right == 0 {
        return Ok(left | right);
    }
    let common = (left | right).trailing_zeros();
    left >>= left.trailing_zeros();
    while right != 0 {
        reservation.poll()?;
        right >>= right.trailing_zeros();
        if left > right {
            core::mem::swap(&mut left, &mut right);
        }
        right -= left;
    }
    Ok(left << common)
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires divisor != 0,
    ensures crate::native_integer::verus_proofs::div_rem_post(
        crate::DivisionProfile::Floor, dividend, divisor, result,
    )
))]
fn inline_floor_pair(dividend: i128, divisor: i128) -> (Option<i128>, i128) {
    let (quotient, mut remainder) = crate::native_integer::__fsl_truncating_pair(dividend, divisor);
    let Some(mut quotient) = quotient else {
        return (None, remainder);
    };
    #[cfg(verus_keep_ghost)]
    proof! { crate::native_integer::verus_proofs::lemma_truncating(dividend, divisor); }
    if (dividend < 0) != (divisor < 0) && remainder != 0 {
        quotient -= 1;
        remainder += divisor;
    }
    (Some(quotient), remainder)
}

#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires limbs@.len() <= 4,
    ensures result matches Ok(magnitude) ==> magnitude as int == super::verus_comparison::limb_sum(limbs@)
))]
fn fold_inline_magnitude(
    limbs: &[u32],
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<u128, IntegerReserveError> {
    let mut magnitude = 0_u128;
    let mut remaining = limbs.len();
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            remaining <= limbs@.len() <= 4,
            magnitude as int == super::verus_comparison::limb_sum(limbs@.skip(remaining as int)),
        decreases remaining,
    ))]
    while remaining != 0 {
        remaining -= 1;
        if reservation.poll().is_err() {
            return Err(IntegerReserveError::Denied);
        }
        let lower = limbs[remaining] as u128;
        #[cfg(verus_keep_ghost)]
        proof! {
            use super::verus_comparison::{magnitude_range, prepend_limb, radix_power};
            let high = limbs@.skip(remaining as int + 1);
            magnitude_range(high);
            assert(high.len() <= 3);
            assert(radix_power(high.len() as int) <= radix_power(3));
            assert(magnitude <= 0xffff_ffff_ffff_ffff_ffff_ffffu128);
            assert(lower == limbs@[remaining as int] as u128);
            assert((magnitude << 32u32) == magnitude * 0x1_0000_0000u128) by (bit_vector)
                requires magnitude <= 0xffff_ffff_ffff_ffff_ffff_ffffu128;
            assert(((magnitude << 32u32) | lower) == (magnitude << 32u32) + lower) by (bit_vector)
                requires lower <= u32::MAX as u128;
            prepend_limb(limbs@, remaining as int);
        }
        magnitude = (magnitude << 32) | lower;
    }
    #[cfg(verus_keep_ghost)]
    proof! { assert(limbs@.skip(0) =~= limbs@); }
    Ok(magnitude)
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == super::verus_comparison::inline_from_magnitude(negative, magnitude as int)
))]
fn inline_signed_magnitude(negative: bool, magnitude: u128) -> Option<i128> {
    if negative && magnitude == i128::MIN.unsigned_abs() {
        return Some(i128::MIN);
    }
    if magnitude > i128::MAX as u128 {
        return None;
    }
    let signed = magnitude as i128;
    Some(if negative { -signed } else { signed })
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Integer {
    #[cfg_attr(verus_keep_ghost, verus_spec(result =>
        requires self.inline_view().is_some(),
        ensures result matches Ok(copy) ==> copy.inline_view() == self.inline_view()
    ))]
    pub(crate) fn copy_reserved(
        &self,
        reservation: &mut (impl Reservation + ?Sized),
    ) -> Result<Self, IntegerReserveError> {
        copy_reserved(self, reservation)
    }
}

impl Integer {
    /// Copy the admitted integer, retaining the live allocation's owner.
    pub fn checked_copy(
        &self,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        bounds.poll()?;
        bounds.check(crate::LimitKind::IntegerBits, self.magnitude_bits())?;
        bounds.check(crate::LimitKind::ValueOccurrences, 1)?;
        let mut reservation = crate::reservation::BoundedReservation::new(bounds, storage);
        let result = self.try_clone_with_budget(&mut reservation);
        reservation.finish(result)
    }

    /// `self^|exponent|` after checking semantic operands and the result's
    /// bit bracket. Sizing uses outward-rounded mantissas, not a full
    /// arbitrary-precision power of an unchecked exponent.
    #[implements("FR-418-AC-18", "FR-421-AC-1")]
    pub fn pow(
        &self,
        exponent: &Self,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        use crate::{LimitKind, Needed};

        bounds.poll()?;
        bounds.check(LimitKind::IntegerBits, self.magnitude_bits())?;
        bounds.check(LimitKind::IntegerBits, exponent.magnitude_bits())?;
        bounds.check(LimitKind::ValueOccurrences, 1)?;
        let trivial = if exponent.is_zero() {
            Some(Self::one())
        } else {
            match self.native() {
                Some(0) => Some(Self::zero()),
                Some(1) => Some(Self::one()),
                Some(-1) => Some(Self::from(if exponent.is_even() { 1_i64 } else { -1 })),
                Some(_) | None => None,
            }
        };
        if let Some(result) = trivial {
            bounds.check(LimitKind::IntegerBits, result.magnitude_bits())?;
            return Ok(result);
        }

        let Some(e) = exponent
            .native()
            .and_then(|value| u64::try_from(value.unsigned_abs()).ok())
        else {
            return Err(crate::Stop::ValueLimit {
                limit: LimitKind::IntegerBits,
                bound: bounds.limits().integer_bits,
                needed: Needed::Unrepresentable,
            });
        };
        let bits = u128::from(self.magnitude_bits());
        let e = u128::from(e);
        let lower = e * (bits - 1) + 1;
        let upper = e * bits;
        let maximum = u128::from(bounds.limits().integer_bits);
        if lower > maximum {
            let needed = match u64::try_from(lower) {
                Ok(lower) if lower == upper as u64 && upper <= u128::from(u64::MAX) => {
                    Needed::Exact(lower)
                }
                Ok(lower) => Needed::AtLeast(lower),
                Err(_) => Needed::Unrepresentable,
            };
            bounds.check_needed(LimitKind::IntegerBits, needed)?;
        }

        let mut reservation = crate::reservation::BoundedReservation::new(bounds, storage);
        if upper <= maximum {
            let result = self.pow_reserved(exponent, &mut reservation);
            let result = reservation.finish(result)?;
            bounds.check(LimitKind::IntegerBits, result.magnitude_bits())?;
            return Ok(result);
        }

        // The cheap bracket straddles the semantic limit. Build only fitting
        // prefixes. A multiplication whose bit bracket straddles the limit is
        // sized by comparison with the largest fitting magnitude divided by
        // the other factor, so an over-bound product is never constructed.
        let base = self.abs_reserved(&mut reservation);
        let base = reservation.finish(base)?;
        let mut result = Self::one();
        let exponent_limbs = exponent.magnitude();
        for bit in (0..exponent.magnitude_bits()).rev() {
            bounds.poll()?;
            result = capped_positive_product(&result, &result, bounds, &mut reservation)?;
            let at = usize::try_from(bit / 32).map_err(|_| {
                crate::Stop::Physical(crate::PhysicalStop::Capacity {
                    requested: Needed::Unrepresentable,
                })
            })?;
            if exponent_limbs.as_slice()[at] & (1_u32 << (bit % 32)) != 0 {
                result = capped_positive_product(&result, &base, bounds, &mut reservation)?;
            }
        }
        if self.is_negative() && !exponent.is_even() {
            let negative = Self::zero().sub_reserved(&result, &mut reservation);
            result = reservation.finish(negative)?;
        }
        bounds.check(LimitKind::IntegerBits, result.magnitude_bits())?;
        Ok(result)
    }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Integer {
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        result matches Ok(retained) ==> retained.inline_view() == Some(value)
    ))]
    fn inline_reserved(
        value: i128,
        reservation: &mut (impl Reservation + ?Sized),
    ) -> Result<Self, IntegerReserveError> {
        let magnitude = value.unsigned_abs();
        #[cfg(verus_keep_ghost)]
        proof! { crate::native_rational::verus_proofs::lemma_leading_zeros(magnitude); }
        let bits = (128 - magnitude.leading_zeros()).max(1);
        let limbs = ((bits + 31) / 32) as usize;
        if reservation.initialize_integer(0, limbs).is_err() {
            return Err(IntegerReserveError::Denied);
        }
        Ok(Self::small128(value))
    }
}

/// Multiply positive, admitted factors only after proving the product fits.
fn capped_positive_product(
    left: &Integer,
    right: &Integer,
    bounds: &crate::Bounds,
    reservation: &mut crate::reservation::BoundedReservation<'_>,
) -> Result<Integer, crate::Stop> {
    use crate::{LimitKind, Needed, Stop};
    bounds.poll()?;
    let upper = u128::from(left.magnitude_bits()) + u128::from(right.magnitude_bits());
    let maximum = bounds.limits().integer_bits;
    let lower = upper - 1;
    bounds.check_needed(
        LimitKind::IntegerBits,
        u64::try_from(lower).map_or(Needed::Unrepresentable, Needed::AtLeast),
    )?;
    if upper > u128::from(maximum) {
        // At most a one-bit ambiguity remains. For inline operands avoid
        // allocating a threshold or forming a product even in this case.
        let fits = if maximum <= 128 {
            if let (Some(left), Some(right)) = (left.native(), right.native()) {
                let mask = u128::MAX >> (128 - maximum);
                left.unsigned_abs() <= mask / right.unsigned_abs()
            } else {
                fits_large_product(left, right, maximum, reservation)?
            }
        } else {
            fits_large_product(left, right, maximum, reservation)?
        };
        if !fits {
            return Err(Stop::ValueLimit {
                limit: LimitKind::IntegerBits,
                bound: maximum,
                needed: maximum
                    .checked_add(1)
                    .map_or(Needed::Unrepresentable, Needed::AtLeast),
            });
        }
    }
    let product = left.mul_reserved(right, reservation);
    reservation.finish(product)
}

fn fits_large_product(
    left: &Integer,
    right: &Integer,
    maximum: u64,
    reservation: &mut crate::reservation::BoundedReservation<'_>,
) -> Result<bool, crate::Stop> {
    let count = usize::try_from(maximum.div_ceil(32)).map_err(|_| {
        crate::Stop::Physical(crate::PhysicalStop::Capacity {
            requested: crate::Needed::Unrepresentable,
        })
    })?;
    let block = limb_block(count, reservation);
    let mut block = reservation.finish(block)?;
    for limb in block.iter_mut() {
        let poll = reservation.poll().map_err(|_| IntegerReserveError::Denied);
        reservation.finish(poll)?;
        *limb = u32::MAX;
    }
    let remainder = maximum % 32;
    if remainder != 0 {
        *block.last_mut().expect("positive bit bound") = u32::MAX >> (32 - remainder);
    }
    let mask = Integer::from_limbs(false, block, reservation);
    let mask = reservation.finish(mask)?;
    let divided =
        mask.div_mod_floor_reserved(NonZeroInteger::from_proven_nonzero(right), reservation);
    let (quotient, _) = reservation.finish(divided)?;
    let left = left.magnitude();
    let quotient = quotient.magnitude();
    let order = compare_magnitudes_reserved(left.as_slice(), quotient.as_slice(), reservation);
    Ok(!reservation.finish(order)?.is_gt())
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Integer {
    /// A value from a sign and a limb block, inline when it fits `i128`.
    #[implements("FR-418-AC-2", "FR-418-AC-7", "FR-418-AC-8", "FR-418-AC-9")]
    #[cfg_attr(verus_keep_ghost, verus_spec(result =>
        requires
            super::verus_comparison::canonical(limbs.limbs@),
            super::verus_comparison::inline_from_magnitude(
                negative, super::verus_comparison::limb_sum(limbs.limbs@),
            ).is_some(),
        ensures
            result matches Ok(value) ==> value.inline_view()
                == super::verus_comparison::inline_from_magnitude(
                    negative, super::verus_comparison::limb_sum(limbs.limbs@),
                )
    ))]
    fn from_limbs(
        negative: bool,
        limbs: LimbBlock,
        reservation: &mut (impl Reservation + ?Sized),
    ) -> Result<Self, IntegerReserveError> {
        let mut limbs = limbs;
        if let Err(error) = trim_reserved(&mut limbs.limbs, reservation) {
            return Err(error);
        }
        if limbs.limbs.len() <= 4 {
            let magnitude = match fold_inline_magnitude(&limbs.limbs, reservation) {
                Ok(magnitude) => magnitude,
                Err(error) => return Err(error),
            };
            if let Some(value) = inline_signed_magnitude(negative, magnitude) {
                return Self::inline_reserved(value, reservation);
            }
        }
        Ok(Self(IntegerRepr::LargeDigits {
            sign: if negative { Sign::Minus } else { Sign::Plus },
            limbs: limbs.limbs,
            _storage: limbs.lease,
            cache: once_cell::race::OnceBox::new(),
        }))
    }
}

impl Integer {
    /// `self + other`, asking `reservation` for the full size of the one limb
    /// block the sum needs before requesting it.
    ///
    /// Operands that both fit `i128` and a sum that fits request nothing.
    ///
    /// # Errors
    ///
    /// [`IntegerReserveError`] if the reservation denies the block (no value is
    /// returned) or the allocator refuses it.
    #[implements("FR-396-AC-2")]
    pub(crate) fn add_reserved(
        &self,
        other: &Self,
        reservation: &mut (impl Reservation + ?Sized),
    ) -> Result<Self, IntegerReserveError> {
        self.add_or_sub_reserved(other, false, reservation)
    }

    /// `self - other`, asking the same exact result-block reservation as
    /// [`add_reserved`](Self::add_reserved) before requesting storage.
    #[implements("FR-396-AC-9")]
    pub(crate) fn sub_reserved(
        &self,
        other: &Self,
        reservation: &mut (impl Reservation + ?Sized),
    ) -> Result<Self, IntegerReserveError> {
        self.add_or_sub_reserved(other, true, reservation)
    }

    #[implements(
        "FR-396-AC-2",
        "FR-396-AC-9",
        "FR-418-AC-2",
        "FR-418-AC-4",
        "FR-418-AC-9"
    )]
    fn add_or_sub_reserved(
        &self,
        other: &Self,
        subtract: bool,
        reservation: &mut (impl Reservation + ?Sized),
    ) -> Result<Self, IntegerReserveError> {
        reservation.poll()?;
        if let (Some(left), Some(right)) = (self.native(), other.native()) {
            let value = if subtract {
                left.checked_sub(right)
            } else {
                left.checked_add(right)
            };
            if let Some(value) = value {
                return Self::inline_reserved(value, reservation);
            }
        }
        let left_negative = self.is_negative();
        let right_negative = other.is_negative() ^ subtract;
        let (left, right) = (self.magnitude(), other.magnitude());
        let (left, right) = (left.as_slice(), right.as_slice());
        if left_negative == right_negative {
            let (longer, shorter, negative) = if left.len() >= right.len() {
                (left, right, left_negative)
            } else {
                (right, left, right_negative)
            };
            let mut out = limb_block(longer.len().saturating_add(1), reservation)?;
            copy_limbs(&mut out[..longer.len()], longer, reservation)?;
            add_assign(&mut out, shorter, reservation)?;
            return Self::from_limbs(negative, out, reservation);
        }
        match compare_magnitudes_reserved(left, right, reservation)? {
            Ordering::Equal => Self::inline_reserved(0, reservation),
            Ordering::Greater => {
                let mut out = limb_block(left.len(), reservation)?;
                copy_limbs(&mut out, left, reservation)?;
                sub_assign(&mut out, right, reservation)?;
                Self::from_limbs(left_negative, out, reservation)
            }
            Ordering::Less => {
                let mut out = limb_block(right.len(), reservation)?;
                copy_limbs(&mut out, right, reservation)?;
                sub_assign(&mut out, left, reservation)?;
                Self::from_limbs(right_negative, out, reservation)
            }
        }
    }

    /// `|self|`, reserving the copied magnitude when it cannot be represented
    /// inline. Native values other than `i128::MIN` require no storage.
    #[implements("FR-396-AC-9", "FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn abs_reserved(
        &self,
        reservation: &mut (impl Reservation + ?Sized),
    ) -> Result<Self, IntegerReserveError> {
        if let Some(value) = self.native() {
            if let Some(value) = value.checked_abs() {
                return Self::inline_reserved(value, reservation);
            }
        }
        let limbs = self.magnitude();
        let mut out = limb_block(limbs.as_slice().len(), reservation)?;
        copy_limbs(&mut out, limbs.as_slice(), reservation)?;
        Self::from_limbs(false, out, reservation)
    }

    /// `self^|exponent|` by square-and-multiply. The base copy and every
    /// product/scratch block are admitted in operation order.
    #[implements(
        "FR-396-AC-10",
        "FR-418-AC-2",
        "FR-418-AC-4",
        "FR-418-AC-7",
        "FR-418-AC-9"
    )]
    pub(crate) fn pow_reserved(
        &self,
        exponent: &Self,
        reservation: &mut (impl Reservation + ?Sized),
    ) -> Result<Self, IntegerReserveError> {
        let exponent_limbs = exponent.magnitude();
        let limbs = exponent_limbs.as_slice();
        reservation.poll()?;
        let mut nonzero = false;
        for limb in limbs {
            reservation.poll()?;
            if *limb != 0 {
                nonzero = true;
                break;
            }
        }
        if !nonzero {
            return Self::inline_reserved(1, reservation);
        }
        if self.is_zero() {
            return Self::inline_reserved(0, reservation);
        }
        let bits = limbs.len() * 32 - limbs.last().map_or(0, |limb| limb.leading_zeros() as usize);
        let mut base = copy_reserved(self, reservation)?;
        let mut result = Self::inline_reserved(1, reservation)?;
        for bit in 0..bits {
            reservation.poll()?;
            if limbs[bit / 32] & (1_u32 << (bit % 32)) != 0 {
                result = result.mul_reserved(&base, reservation)?;
            }
            if bit + 1 < bits {
                base = base.mul_reserved(&base, reservation)?;
            }
        }
        Ok(result)
    }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Integer {
    /// Floor quotient and divisor-signed remainder, reserving the exact work
    /// blocks before requesting them.
    #[implements(
        "FR-396-AC-11",
        "FR-418-AC-2",
        "FR-418-AC-7",
        "FR-418-AC-8",
        "FR-418-AC-9"
    )]
    #[cfg_attr(verus_keep_ghost, verus_spec(result =>
        requires self.inline_view().is_some(), divisor.inline_view() == Some(10),
        ensures
            result matches Ok((quotient, remainder)) ==> (
                quotient.inline_view().is_some() && remainder.inline_view().is_some()
                && self.inline_view().unwrap() as int
                    == quotient.inline_view().unwrap() as int * 10 + remainder.inline_view().unwrap() as int
                && 0 <= remainder.inline_view().unwrap() < 10
            )
    ))]
    pub(crate) fn div_mod_floor_reserved(
        &self,
        divisor: NonZeroInteger<'_>,
        reservation: &mut (impl Reservation + ?Sized),
    ) -> Result<(Self, Self), IntegerReserveError> {
        if reservation.poll().is_err() {
            return Err(IntegerReserveError::Denied);
        }
        let divisor = divisor.get();
        if let (Some(dividend), Some(by)) = (self.native(), divisor.native()) {
            if let (Some(quotient), remainder) = inline_floor_pair(dividend, by) {
                match Self::inline_reserved(quotient, reservation) {
                    Ok(quotient) => {
                        return match Self::inline_reserved(remainder, reservation) {
                            Ok(remainder) => Ok((quotient, remainder)),
                            Err(error) => Err(error),
                        };
                    }
                    Err(error) => return Err(error),
                }
            }
        }
        #[cfg(verus_keep_ghost)]
        proof! { assert(false); }
        self.div_mod_floor_wide_reserved(divisor, reservation)
    }
}

impl Integer {
    // This path is reached only if the inline quotient was unavailable.
    #[cfg_attr(verus_keep_ghost, verus_spec)]
    #[cfg_attr(verus_keep_ghost, verifier::external_body)]
    fn div_mod_floor_wide_reserved(
        &self,
        divisor: &Integer,
        reservation: &mut (impl Reservation + ?Sized),
    ) -> Result<(Self, Self), IntegerReserveError> {
        if self.is_zero() {
            return Ok((
                Self::inline_reserved(0, reservation)?,
                Self::inline_reserved(0, reservation)?,
            ));
        }
        let (dividend, by) = (self.magnitude(), divisor.magnitude());
        let (dividend, by) = (dividend.as_slice(), by.as_slice());
        let signs_differ = self.is_negative() != divisor.is_negative();
        match compare_magnitudes_reserved(dividend, by, reservation)? {
            Ordering::Equal => {
                let quotient = if signs_differ { -1 } else { 1 };
                return Ok((
                    Self::inline_reserved(quotient, reservation)?,
                    Self::inline_reserved(0, reservation)?,
                ));
            }
            Ordering::Less => {
                if !signs_differ {
                    return Ok((
                        Self::inline_reserved(0, reservation)?,
                        copy_magnitude_reserved(dividend, self.is_negative(), reservation)?,
                    ));
                }
                let mut remainder = limb_block(by.len(), reservation)?;
                copy_limbs(&mut remainder, by, reservation)?;
                sub_assign(&mut remainder, dividend, reservation)?;
                return Ok((
                    Self::inline_reserved(-1, reservation)?,
                    Self::from_limbs(divisor.is_negative(), remainder, reservation)?,
                ));
            }
            Ordering::Greater => {}
        }
        let (dividend_digits, divisor_digits) = (dividend.len().div_ceil(2), by.len().div_ceil(2));
        let quotient_negative = signs_differ;
        if divisor_digits == 1 {
            let mut quotient = limb_block(2 * dividend_digits, reservation)?;
            copy_limbs(&mut quotient[..dividend.len()], dividend, reservation)?;
            let mut padded = [0_u32; 2];
            copy_limbs(&mut padded[..by.len()], by, reservation)?;
            let remainder = divide_short(&mut quotient, pair(&padded), reservation)?;
            if signs_differ && remainder != 0 {
                add_carry(&mut quotient, 1, reservation)?;
            }
            let quotient = Self::from_limbs(quotient_negative, quotient, reservation)?;
            let remainder = if signs_differ && remainder != 0 {
                let magnitude = i128::from(pair(&padded) - remainder);
                Self::inline_reserved(
                    if divisor.is_negative() {
                        -magnitude
                    } else {
                        magnitude
                    },
                    reservation,
                )?
            } else {
                let magnitude = i128::from(remainder);
                Self::inline_reserved(
                    if self.is_negative() {
                        -magnitude
                    } else {
                        magnitude
                    },
                    reservation,
                )?
            };
            return Ok((quotient, remainder));
        }
        let mut v = limb_block(2 * divisor_digits, reservation)?;
        let mut u = limb_block(2 * dividend_digits + 2, reservation)?;
        let mut quotient = limb_block(2 * (dividend_digits - divisor_digits + 1), reservation)?;
        copy_limbs(&mut v[..by.len()], by, reservation)?;
        copy_limbs(&mut u[..dividend.len()], dividend, reservation)?;
        let shift = digit(&v, divisor_digits - 1).leading_zeros();
        shift_left_digits(&mut v, shift, reservation)?;
        shift_left_digits(&mut u, shift, reservation)?;
        divide_normalized(&mut u, &v, &mut quotient, reservation)?;
        shift_right_digits(&mut u, shift as usize, reservation)?;
        trim_to_digits(&mut u, reservation)?;
        let has_remainder = !trimmed(&u, reservation)?.is_empty();
        let remainder = if signs_differ && has_remainder {
            add_carry(&mut quotient, 1, reservation)?;
            fill_limbs(&mut v, 0, reservation)?;
            copy_limbs(&mut v[..by.len()], by, reservation)?;
            sub_assign(&mut v, trimmed(&u, reservation)?, reservation)?;
            trim_reserved(&mut v, reservation)?;
            Self::from_limbs(divisor.is_negative(), v, reservation)?
        } else {
            Self::from_limbs(self.is_negative(), u, reservation)?
        };
        let quotient = Self::from_limbs(quotient_negative, quotient, reservation)?;
        Ok((quotient, remainder))
    }

    /// `self × other`, asking `reservation` for the full size of the product
    /// block and then of the scratch block large products need, before
    /// requesting each.
    ///
    /// # Errors
    ///
    /// [`IntegerReserveError`] if the reservation denies a block (no value is
    /// returned) or the allocator refuses it.
    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-7", "FR-418-AC-9")]
    pub(crate) fn mul_reserved(
        &self,
        other: &Self,
        reservation: &mut (impl Reservation + ?Sized),
    ) -> Result<Self, IntegerReserveError> {
        self.mul_reserved_with(
            other,
            reservation,
            crate::native_integer::widened_i64_product,
        )
    }

    pub(crate) fn mul_reserved_with(
        &self,
        other: &Self,
        reservation: &mut (impl Reservation + ?Sized),
        multiply: impl FnOnce(i64, i64) -> i128,
    ) -> Result<Self, IntegerReserveError> {
        reservation.poll()?;
        if let (Some(left), Some(right)) = (self.native(), other.native()) {
            let product = match (i64::try_from(left), i64::try_from(right)) {
                (Ok(a), Ok(b)) => Some(multiply(a, b)),
                _ => left.checked_mul(right),
            };
            if let Some(product) = product {
                return Self::inline_reserved(product, reservation);
            }
        }
        if self.is_zero() || other.is_zero() {
            return Self::inline_reserved(0, reservation);
        }
        let negative = self.is_negative() != other.is_negative();
        let (left, right) = (self.magnitude(), other.magnitude());
        let (left, right) = (left.as_slice(), right.as_slice());
        let (longer, shorter) = if left.len() >= right.len() {
            (left, right)
        } else {
            (right, left)
        };
        let mut out = limb_block(longer.len().saturating_add(shorter.len()), reservation)?;
        let scratch_len = mul_scratch(longer.len(), shorter.len(), reservation)?;
        let mut scratch = limb_block(scratch_len, reservation)?;
        mul_limbs(&mut out, longer, shorter, &mut scratch, reservation)?;
        // from_limbs trims at most out.len() limbs and checks at most four
        // inline limbs. This is a linear bound, independent of their values.
        Self::from_limbs(negative, out, reservation)
    }

    /// The quotient rounded toward zero, asking `reservation` for the full size
    /// of each limb block (divisor work copy, dividend work copy and quotient,
    /// each a whole number of 64-bit digits) before requesting it. Divisibility
    /// is not checked.
    ///
    /// # Errors
    ///
    /// [`IntegerReserveError`] if the reservation denies a block (no value is
    /// returned) or the allocator refuses it.
    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn exact_div_reserved(
        &self,
        divisor: NonZeroInteger<'_>,
        reservation: &mut (impl Reservation + ?Sized),
    ) -> Result<Self, IntegerReserveError> {
        reservation.poll()?;
        let divisor = divisor.get();
        if let (Some(dividend), Some(by)) = (self.native(), divisor.native()) {
            if let Some(quotient) = dividend.checked_div(by) {
                return Self::inline_reserved(quotient, reservation);
            }
        }
        let (dividend, by) = (self.magnitude(), divisor.magnitude());
        let (dividend, by) = (dividend.as_slice(), by.as_slice());
        if compare_magnitudes_reserved(dividend, by, reservation)? == Ordering::Less {
            return Self::inline_reserved(0, reservation);
        }
        let negative = self.is_negative() != divisor.is_negative();
        let (dividend_digits, divisor_digits) = (dividend.len().div_ceil(2), by.len().div_ceil(2));
        if divisor_digits == 1 {
            let mut quotient = limb_block(2 * dividend_digits, reservation)?;
            copy_limbs(&mut quotient[..dividend.len()], dividend, reservation)?;
            let mut padded = [0_u32; 2];
            copy_limbs(&mut padded[..by.len()], by, reservation)?;
            divide_short(&mut quotient, pair(&padded), reservation)?;
            return Self::from_limbs(negative, quotient, reservation);
        }
        let mut v = limb_block(2 * divisor_digits, reservation)?;
        let mut u = limb_block(2 * dividend_digits + 2, reservation)?;
        let mut quotient = limb_block(2 * (dividend_digits - divisor_digits + 1), reservation)?;
        copy_limbs(&mut v[..by.len()], by, reservation)?;
        copy_limbs(&mut u[..dividend.len()], dividend, reservation)?;
        let shift = digit(&v, divisor_digits - 1).leading_zeros();
        shift_left_digits(&mut v, shift, reservation)?;
        shift_left_digits(&mut u, shift, reservation)?;
        divide_normalized(&mut u, &v, &mut quotient, reservation)?;
        Self::from_limbs(negative, quotient, reservation)
    }

    /// Compute a GCD against a nonzero machine digit without copying the
    /// magnitude into workspace. The divisor fits in the short divide width.
    pub(crate) fn gcd_short_reserved(
        &self,
        divisor: core::num::NonZeroU64,
        reservation: &mut (impl Reservation + ?Sized),
    ) -> Result<Self, IntegerReserveError> {
        let divisor = u128::from(divisor.get());
        let mut remainder = 0_u128;
        let magnitude = self.magnitude();
        for limb in magnitude.as_slice().iter().rev() {
            reservation.poll()?;
            remainder = ((remainder << 32) | u128::from(*limb)) % divisor;
        }
        let divisor = binary_gcd_u128(remainder, divisor, reservation)?;
        Self::inline_reserved(divisor as i128, reservation)
    }

    /// The non-negative greatest common divisor, asking `reservation` for the
    /// full size of each work block (one copy of each operand) before
    /// requesting it. The result keeps the first operand's block.
    ///
    /// # Errors
    ///
    /// [`IntegerReserveError`] if the reservation denies a block (no value is
    /// returned) or the allocator refuses it.
    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn gcd_reserved(
        &self,
        other: &Self,
        reservation: &mut (impl Reservation + ?Sized),
    ) -> Result<Self, IntegerReserveError> {
        if let (Some(left), Some(right)) = (self.native(), other.native()) {
            let divisor = binary_gcd_u128(left.unsigned_abs(), right.unsigned_abs(), reservation)?;
            if let Ok(divisor) = i128::try_from(divisor) {
                return Self::inline_reserved(divisor, reservation);
            }
        }
        let (left, right) = (self.magnitude(), other.magnitude());
        let (left, right) = (left.as_slice(), right.as_slice());
        if left.is_empty() || right.is_empty() {
            let kept = if left.is_empty() { right } else { left };
            let mut out = limb_block(kept.len(), reservation)?;
            copy_limbs(&mut out, kept, reservation)?;
            return Self::from_limbs(false, out, reservation);
        }
        let mut x = limb_block(even(left.len()), reservation)?;
        let mut y = limb_block(even(right.len()), reservation)?;
        copy_limbs(&mut x[..left.len()], left, reservation)?;
        copy_limbs(&mut y[..right.len()], right, reservation)?;
        let (x_twos, y_twos) = (
            trailing_zero_bits(&x, reservation)?,
            trailing_zero_bits(&y, reservation)?,
        );
        let common = x_twos.min(y_twos);
        shift_right_digits(&mut x, x_twos, reservation)?;
        shift_right_digits(&mut y, y_twos, reservation)?;
        loop {
            #[cfg(test)]
            phase_probe::hit(phase_probe::Phase::Gcd);
            match compare_magnitudes_reserved(
                trimmed(&x, reservation)?,
                trimmed(&y, reservation)?,
                reservation,
            )? {
                Ordering::Equal => break,
                Ordering::Greater => {
                    sub_digits(&mut x, &y, reservation)?;
                    let twos = trailing_zero_bits(&x, reservation)?;
                    shift_right_digits(&mut x, twos, reservation)?;
                }
                Ordering::Less => {
                    sub_digits(&mut y, &x, reservation)?;
                    let twos = trailing_zero_bits(&y, reservation)?;
                    shift_right_digits(&mut y, twos, reservation)?;
                }
            }
        }
        drop(y);
        trim_reserved(&mut x, reservation)?;
        shift_left_in_capacity(&mut x, common, reservation)?;
        Self::from_limbs(false, x, reservation)
    }

    /// Parse the canonical spelling `^(0|-?[1-9][0-9]*)$`, asking `reservation`
    /// for the full size of the one limb block (a whole number of 64-bit
    /// digits) a value outside `i128` needs before requesting it. A spelling
    /// that fits `i128` requests nothing.
    ///
    /// # Errors
    ///
    /// [`IntegerParseError::NonCanonical`] for any other spelling, before any
    /// storage request (mechanical scanning may stop earlier); [`IntegerParseError::Reserve`] if the block is denied (no value
    /// Parse canonical integer text with checked input and magnitude bounds.
    pub fn parse_canonical(
        spelling: &str,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        bounds.poll()?;
        bounds.check(
            crate::LimitKind::TextInputBytes,
            crate::length_amount(spelling.len()),
        )?;
        bounds.check(crate::LimitKind::ValueOccurrences, 1)?;
        let digits = spelling.strip_prefix('-').unwrap_or(spelling);
        bounds.check(
            crate::LimitKind::DecimalDigits,
            crate::length_amount(digits.len()),
        )?;
        let lower_bits = u128::from(crate::length_amount(digits.len()).saturating_sub(1)) * 3;
        bounds.check_needed(
            crate::LimitKind::IntegerBits,
            u64::try_from(lower_bits)
                .map_or(crate::Needed::Unrepresentable, crate::Needed::AtLeast),
        )?;
        let mut reservation = crate::reservation::BoundedReservation::new(bounds, storage);
        let result = Self::parse_reserved(spelling, &mut reservation);
        let value = match result {
            Ok(value) => value,
            Err(IntegerParseError::NonCanonical(_)) => {
                return Err(crate::Stop::Semantic(crate::SemanticStop::IntegerSpelling))
            }
            Err(IntegerParseError::Reserve(error)) => return reservation.finish(Err(error)),
        };
        bounds.check(crate::LimitKind::IntegerBits, value.magnitude_bits())?;
        Ok(value)
    }

    /// is returned) or refused by the allocator.
    #[implements("FR-418-AC-2", "FR-418-AC-4")]
    pub(crate) fn parse_reserved(
        spelling: &str,
        reservation: &mut (impl Reservation + ?Sized),
    ) -> Result<Self, IntegerParseError> {
        let digits = spelling.strip_prefix('-').unwrap_or(spelling);
        reservation.poll()?;
        let canonical = match digits.as_bytes() {
            [] => false,
            [b'0'] => digits.len() == spelling.len(),
            [first, rest @ ..] => {
                if !(b'1'..=b'9').contains(first) {
                    false
                } else {
                    let mut valid = true;
                    for byte in rest {
                        reservation.poll()?;
                        if !byte.is_ascii_digit() {
                            valid = false;
                            break;
                        }
                    }
                    valid
                }
            }
        };
        if !canonical {
            return Err(NonCanonicalInteger.into());
        }
        // The native parser is bounded to the i128 decimal width; larger
        // canonical input proceeds directly to the chunk engine below.
        if spelling.len() <= 40 {
            reservation.poll()?;
            if let Ok(value) = spelling.parse::<i128>() {
                return Ok(Self::inline_reserved(value, reservation)?);
            }
        }
        // 10^n < 2^(10n/3), so ceil(10n/3) bits hold n digits.
        let Some(bits) = digits
            .len()
            .checked_mul(10)
            .map(|scaled| scaled.div_ceil(3))
        else {
            return Err(IntegerReserveError::Allocation {
                requested: usize::MAX,
            }
            .into());
        };
        let mut limbs = limb_block(even(bits.div_ceil(32)), reservation)?;
        let mut used = 0_usize;
        for chunk in digits.as_bytes().chunks(DIGIT_CHUNK) {
            let (mut carry, mut scale) = (0_u64, 1_u64);
            for digit in chunk {
                reservation.poll()?;
                carry = carry * 10 + u64::from(digit - b'0');
                scale *= 10;
            }
            let span = even(used);
            for limb in limbs[..span].chunks_exact_mut(2) {
                reservation.poll()?;
                let cell = u128::from(pair(limb)) * u128::from(scale) + u128::from(carry);
                limb[0] = cell as u32;
                limb[1] = (cell >> 32) as u32;
                carry = (cell >> 64) as u64;
            }
            used = span;
            if carry != 0 {
                reservation.poll()?;
                limbs[used] = carry as u32;
                limbs[used + 1] = (carry >> 32) as u32;
                used += 2;
            }
            while used > 0 {
                reservation.poll()?;
                if limbs[used - 1] != 0 {
                    break;
                }
                used -= 1;
            }
        }
        Ok(Self::from_limbs(
            digits.len() != spelling.len(),
            limbs,
            reservation,
        )?)
    }
}

impl Integer {
    pub(super) fn add_unlimited(&self, other: &Self) -> Self {
        infallible(self.add_reserved(other, &mut Unlimited))
    }

    pub(super) fn sub_unlimited(&self, other: &Self) -> Self {
        infallible(self.sub_reserved(other, &mut Unlimited))
    }

    pub(super) fn abs_unlimited(&self) -> Self {
        infallible(self.abs_reserved(&mut Unlimited))
    }

    pub(super) fn div_mod_floor_unlimited(&self, divisor: NonZeroInteger<'_>) -> (Self, Self) {
        infallible(self.div_mod_floor_reserved(divisor, &mut Unlimited))
    }

    pub(super) fn mul_unlimited(&self, other: &Self) -> Self {
        infallible(self.mul_reserved(other, &mut Unlimited))
    }

    pub(super) fn exact_div_unlimited(&self, divisor: NonZeroInteger<'_>) -> Self {
        infallible(self.exact_div_reserved(divisor, &mut Unlimited))
    }

    pub(super) fn gcd_unlimited(&self, other: &Self) -> Self {
        infallible(self.gcd_reserved(other, &mut Unlimited))
    }

    pub(super) fn parse_unlimited(spelling: &str) -> Result<Self, NonCanonicalInteger> {
        match Self::parse_reserved(spelling, &mut Unlimited) {
            Ok(value) => Ok(value),
            Err(IntegerParseError::NonCanonical(error)) => Err(error),
            Err(IntegerParseError::Reserve(error)) => infallible(Err(error)),
        }
    }
}
