// SPDX-License-Identifier: AGPL-3.0-or-later
//! Exact integer arithmetic with fallible allocation and coarse cancellation.

// The digit loops walk limb pairs with `chunks_exact` so the odd remainder limb
// stays reachable beside the pairs and the in-place `rev()` shifts read alike.
#![allow(clippy::chunks_exact_to_as_chunks)]

use alloc::alloc::{handle_alloc_error, Layout};
use alloc::vec::Vec;
use core::cmp::Ordering;
use ix_trace_rs::implements;

use num_bigint::Sign;

use super::{Integer, IntegerRepr, NonCanonicalInteger, NonZeroInteger};
use crate::{Cancel, CancelCause};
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

// Poll after each complete stride. Inline and short arithmetic never poll.
#[cfg_attr(verus_keep_ghost, verus_spec)]
#[cfg_attr(verus_keep_ghost, verifier::external_body)]
fn checkpoint(cancel: Option<&Cancel>, at: usize) -> Result<(), IntegerReserveError> {
    if at != 0 && at % COPY_STRIDE == 0 {
        if let Some(cancel) = cancel {
            if cancel.poll() {
                if let Some(cause) = cancel.tripped() {
                    return Err(IntegerReserveError::Cancelled(cause));
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn finish_arithmetic<T>(
    result: Result<T, IntegerReserveError>,
) -> Result<T, crate::Stop> {
    result.map_err(|error| match error {
        IntegerReserveError::Cancelled(cause) => crate::Stop::Cancelled { cause },
        IntegerReserveError::Allocation { requested } => {
            crate::Stop::Physical(if Layout::array::<u8>(requested).is_err() {
                crate::PhysicalStop::Capacity {
                    requested: crate::Needed::from_size(requested as u128),
                }
            } else {
                crate::PhysicalStop::Allocation {
                    requested_bytes: requested,
                }
            })
        }
        IntegerReserveError::Denied => unreachable!("arithmetic has no storage owner"),
    })
}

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
    cancel: Option<&Cancel>,
) -> Result<(), IntegerReserveError> {
    if target.len() == source.len() && source.len() <= 4 {
        if !source.is_empty() {
            #[cfg(test)]
            phase_probe::hit(phase_probe::Phase::Copy);
            copy_admitted_slice(target, source);
        }
        return Ok(());
    }
    #[cfg(verus_keep_ghost)]
    proof! { assert(false); }
    copy_limb_chunks(target, source, cancel)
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
    cancel: Option<&Cancel>,
) -> Result<(), IntegerReserveError> {
    for (chunk, (target, source)) in target
        .chunks_mut(COPY_STRIDE)
        .zip(source.chunks(COPY_STRIDE))
        .enumerate()
    {
        #[cfg(test)]
        phase_probe::hit(phase_probe::Phase::Copy);
        checkpoint(cancel, chunk.saturating_mul(COPY_STRIDE))?;
        target.copy_from_slice(source);
    }
    Ok(())
}

fn fill_limbs(
    target: &mut [u32],
    value: u32,
    cancel: Option<&Cancel>,
) -> Result<(), IntegerReserveError> {
    for (chunk, target) in target.chunks_mut(COPY_STRIDE).enumerate() {
        checkpoint(cancel, chunk.saturating_mul(COPY_STRIDE))?;
        target.fill(value);
    }
    Ok(())
}

/// A reserved integer operation could not obtain its storage.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum IntegerReserveError {
    /// The caller's reservation refused a limb block; nothing was allocated for it.
    #[error("integer copy storage denied")]
    Denied,
    /// Cancellation observed while traversing a large value.
    #[error("integer traversal cancelled")]
    Cancelled(CancelCause),
    /// The allocator refused a block the reservation had admitted.
    #[error("integer limb allocation of {requested} bytes failed")]
    Allocation {
        /// Bytes of the failed block, `usize::MAX` if the size overflows `usize`.
        requested: usize,
    },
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
fn copy_magnitude_limbs(
    magnitude: &[u32],
    negative: bool,
    cancel: Option<&Cancel>,
) -> Result<Integer, IntegerReserveError> {
    let mut limbs = match limb_block(magnitude.len(), cancel) {
        Ok(limbs) => limbs,
        Err(error) => return Err(error),
    };
    if let Err(error) = copy_limbs(limbs.limbs.as_mut_slice(), magnitude, cancel) {
        return Err(error);
    }
    Integer::from_limbs(negative, limbs, cancel)
}

#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-7", "FR-418-AC-9")]
#[cfg_attr(verus_keep_ghost, verus_spec(result =>
    requires value.inline_view().is_some(),
    ensures result matches Ok(copy) ==> copy.inline_view() == value.inline_view()
))]
fn copy_value_limbs(
    value: &Integer,
    cancel: Option<&Cancel>,
) -> Result<Integer, IntegerReserveError> {
    let magnitude = value.magnitude();
    copy_magnitude_limbs(magnitude.as_slice(), value.is_negative(), cancel)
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

/// A limb allocation and the lease that follows it.
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct LimbBlock {
    limbs: Vec<u32>,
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
fn limb_block(len: usize, cancel: Option<&Cancel>) -> Result<LimbBlock, IntegerReserveError> {
    if len == 0 {
        return Ok(LimbBlock { limbs: Vec::new() });
    }
    let Some(bytes) = len.checked_mul(LIMB_BYTES) else {
        return Err(IntegerReserveError::Allocation {
            requested: usize::MAX,
        });
    };
    if !limb_layout_admits(len) {
        return Err(IntegerReserveError::Allocation { requested: bytes });
    }
    let mut block = match allocate_empty_limb_buffer(len, bytes) {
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
        checkpoint(cancel, block.len())?;
        let end = block.len().saturating_add(COPY_STRIDE).min(len);
        block.resize(end, 0);
    }
    Ok(LimbBlock { limbs: block })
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

/// Unwrap an internal arithmetic result without cancellation.
fn infallible<T>(result: Result<T, IntegerReserveError>) -> T {
    match result {
        Ok(value) => value,
        Err(IntegerReserveError::Denied | IntegerReserveError::Cancelled(_)) => {
            unreachable!("internal arithmetic has no owner or cancellation handle")
        }
        Err(IntegerReserveError::Allocation { requested }) => handle_alloc_error(
            Layout::from_size_align(requested, LIMB_BYTES).unwrap_or(Layout::new::<u32>()),
        ),
    }
}

/// Compare magnitudes without allocating.
#[implements("FR-418-AC-2", "FR-418-AC-7", "FR-418-AC-8", "FR-418-AC-9")]
fn compare_magnitudes_limbs(
    left: &[u32],
    right: &[u32],
    cancel: Option<&Cancel>,
) -> Result<Ordering, IntegerReserveError> {
    let order = left.len().cmp(&right.len());
    if order.is_ne() {
        return Ok(order);
    }
    for (at, (a, b)) in left.iter().rev().zip(right.iter().rev()).enumerate() {
        checkpoint(cancel, at)?;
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
fn trim_limbs(limbs: &mut Vec<u32>, cancel: Option<&Cancel>) -> Result<(), IntegerReserveError> {
    let initial = limbs.len();
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            limbs@ == old(limbs)@,
            super::verus_comparison::canonical(limbs@),
        decreases limbs@.len(),
    ))]
    loop {
        checkpoint(cancel, initial - limbs.len())?;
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
    cancel: Option<&Cancel>,
) -> Result<&'a [u32], IntegerReserveError> {
    let initial = limbs.len();
    loop {
        checkpoint(cancel, initial - limbs.len())?;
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
    cancel: Option<&Cancel>,
) -> Result<(), IntegerReserveError> {
    let mut carry = u128::from(carry);
    for (at, limb) in limbs.into_iter().enumerate() {
        checkpoint(cancel, at)?;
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
    cancel: Option<&Cancel>,
) -> Result<(), IntegerReserveError> {
    let (head, tail) = dst.split_at_mut(src.len());
    let mut carry = 0_u64;
    for (at, (d, s)) in head.iter_mut().zip(src).enumerate() {
        #[cfg(test)]
        phase_probe::hit(phase_probe::Phase::Add);
        checkpoint(cancel, at)?;
        let sum = u64::from(*d) + u64::from(*s) + carry;
        *d = sum as u32;
        carry = sum >> 32;
    }
    add_carry(tail, carry, cancel)?;
    Ok(())
}

/// `dst -= src` where `src.len() <= dst.len()` and `dst >= src`.
#[implements("FR-418-AC-2", "FR-418-AC-7", "FR-418-AC-8", "FR-418-AC-9")]
fn sub_assign(
    dst: &mut [u32],
    src: &[u32],
    cancel: Option<&Cancel>,
) -> Result<(), IntegerReserveError> {
    let (head, tail) = dst.split_at_mut(src.len());
    let mut borrow = 0_u64;
    for (at, (d, s)) in head.iter_mut().zip(src).enumerate() {
        checkpoint(cancel, at)?;
        let (difference, first) = d.overflowing_sub(*s);
        let (difference, second) = difference.overflowing_sub(borrow as u32);
        *d = difference;
        borrow = u64::from(first | second);
    }
    for (at, limb) in tail.iter_mut().enumerate() {
        checkpoint(cancel, at)?;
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
    cancel: Option<&Cancel>,
) -> Result<(), IntegerReserveError> {
    let pairs = b.len() / 2;
    let (head, tail) = out.split_at_mut(2 * pairs);
    let mut carry = 0_u64;
    for (at, (o, y)) in head.chunks_exact_mut(2).zip(b.chunks_exact(2)).enumerate() {
        checkpoint(cancel, at)?;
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
    cancel: Option<&Cancel>,
) -> Result<(), IntegerReserveError> {
    fill_limbs(out, 0, cancel)?;
    for (row, x) in a.chunks_exact(2).enumerate() {
        checkpoint(cancel, row)?;
        add_mul_row(&mut out[2 * row..], pair(x), b, cancel)?;
    }
    if let [last] = a.chunks_exact(2).remainder() {
        add_mul_row(&mut out[a.len() - 1..], u64::from(*last), b, cancel)?;
    }
    Ok(())
}

/// Limbs of scratch `mul_limbs` needs for an `na` by `nb` product, `na >= nb`.
#[implements("FR-418-AC-2")]
fn mul_scratch(
    na: usize,
    nb: usize,
    cancel: Option<&Cancel>,
) -> Result<usize, IntegerReserveError> {
    if nb < KARATSUBA_LIMBS {
        return Ok(0);
    }
    let half = na.div_ceil(2);
    if nb <= half {
        let remainder = na % nb;
        let mut deepest = mul_scratch(nb, nb, cancel)?;
        if remainder != 0 {
            deepest = deepest.max(mul_scratch(nb, remainder, cancel)?);
        }
        return Ok(2 * nb + deepest);
    }
    let deepest = mul_scratch(half + 1, half + 1, cancel)?
        .max(mul_scratch(half, half, cancel)?)
        .max(mul_scratch(na - half, nb - half, cancel)?);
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
    cancel: Option<&Cancel>,
) -> Result<(), IntegerReserveError> {
    let (na, nb) = (a.len(), b.len());
    if nb < KARATSUBA_LIMBS {
        return mul_school(out, a, b, cancel);
    }
    let half = na.div_ceil(2);
    if nb <= half {
        // Unbalanced: multiply chunks of `a` the size of `b` and accumulate.
        let (product, rest) = scratch.split_at_mut(2 * nb);
        fill_limbs(out, 0, cancel)?;
        for (at, chunk) in a.chunks(nb).enumerate() {
            checkpoint(cancel, at)?;
            let product = &mut product[..chunk.len() + nb];
            mul_limbs(product, b, chunk, rest, cancel)?;
            add_assign(&mut out[at * nb..], product, cancel)?;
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
    mul_limbs(low, a0, b0, rest, cancel)?;
    mul_limbs(high, a1, b1, rest, cancel)?;
    copy_limbs(&mut sum_a[..half], a0, cancel)?;
    sum_a[half] = 0;
    add_assign(sum_a, a1, cancel)?;
    copy_limbs(&mut sum_b[..half], b0, cancel)?;
    sum_b[half] = 0;
    add_assign(sum_b, b1, cancel)?;
    mul_limbs(middle, sum_a, sum_b, rest, cancel)?;
    sub_assign(middle, low, cancel)?;
    sub_assign(middle, high, cancel)?;
    add_assign(&mut out[half..], trimmed(middle, cancel)?, cancel)?;
    Ok(())
}

/// Divide the value in `quotient` (a dividend padded to whole digits) by a
/// one-digit divisor in place.
#[implements("FR-418-AC-2", "FR-418-AC-7", "FR-418-AC-8", "FR-418-AC-9")]
fn divide_short(
    quotient: &mut [u32],
    divisor: u64,
    cancel: Option<&Cancel>,
) -> Result<u64, IntegerReserveError> {
    let mut remainder = 0_u128;
    for at in (0..quotient.len() / 2).rev() {
        checkpoint(cancel, quotient.len() / 2 - at - 1)?;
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
    cancel: Option<&Cancel>,
) -> Result<(), IntegerReserveError> {
    if bits == 0 {
        return Ok(());
    }
    for at in (1..limbs.len() / 2).rev() {
        checkpoint(cancel, limbs.len() / 2 - at - 1)?;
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
    cancel: Option<&Cancel>,
) -> Result<(), IntegerReserveError> {
    let n = v.len() / 2;
    let top = u128::from(digit(v, n - 1));
    let next = u128::from(digit(v, n - 2));
    for j in (0..quotient.len() / 2).rev() {
        checkpoint(cancel, quotient.len() / 2 - j - 1)?;
        let numerator = (u128::from(digit(u, j + n)) << 64) | u128::from(digit(u, j + n - 1));
        let mut estimate = numerator / top;
        let mut remainder = numerator % top;
        loop {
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
        for (at, (u_digit, v_digit)) in body.chunks_exact_mut(2).zip(v.chunks_exact(2)).enumerate()
        {
            checkpoint(cancel, at)?;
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
            for (at, (u_digit, v_digit)) in
                body.chunks_exact_mut(2).zip(v.chunks_exact(2)).enumerate()
            {
                checkpoint(cancel, at)?;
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
    cancel: Option<&Cancel>,
) -> Result<usize, IntegerReserveError> {
    for (at, limb) in limbs.iter().enumerate() {
        checkpoint(cancel, at)?;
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
    cancel: Option<&Cancel>,
) -> Result<(), IntegerReserveError> {
    let significant = trimmed(limbs, cancel)?.len();
    limbs.truncate(even(significant));
    Ok(())
}

/// `x -= y` for blocks of whole digits with `x >= y`.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn sub_digits(
    x: &mut [u32],
    y: &[u32],
    cancel: Option<&Cancel>,
) -> Result<(), IntegerReserveError> {
    let (head, tail) = x.split_at_mut(y.len());
    let mut borrow = 0_u64;
    for (at, (xd, yd)) in head.chunks_exact_mut(2).zip(y.chunks_exact(2)).enumerate() {
        checkpoint(cancel, at)?;
        let (d, first) = pair(xd).overflowing_sub(pair(yd));
        let (d, second) = d.overflowing_sub(borrow);
        borrow = u64::from(first | second);
        xd[0] = d as u32;
        xd[1] = (d >> 32) as u32;
    }
    for (at, xd) in tail.chunks_exact_mut(2).enumerate() {
        checkpoint(cancel, at)?;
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
    cancel: Option<&Cancel>,
) -> Result<(), IntegerReserveError> {
    let removed = (2 * (bits / 64)).min(x.len());
    let remaining = x.len() - removed;
    for start in (0..remaining).step_by(COPY_STRIDE) {
        let end = start.saturating_add(COPY_STRIDE).min(remaining);
        checkpoint(cancel, start)?;
        x.copy_within(start + removed..end + removed, start);
    }
    x.truncate(remaining);
    let bits = (bits % 64) as u32;
    if bits != 0 {
        let mut carry = 0_u64;
        for (at, xd) in x.chunks_exact_mut(2).rev().enumerate() {
            checkpoint(cancel, at)?;
            let cur = pair(xd);
            let next = cur << (64 - bits);
            let shifted = (cur >> bits) | carry;
            carry = next;
            xd[0] = shifted as u32;
            xd[1] = (shifted >> 32) as u32;
        }
    }
    trim_to_digits(x, cancel)?;
    Ok(())
}

/// Shift left by `bits`; the result is no larger than the block's capacity
/// because the caller shifts back a value no larger than the first operand.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn shift_left_in_capacity(
    limbs: &mut Vec<u32>,
    bits: usize,
    cancel: Option<&Cancel>,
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
        checkpoint(cancel, limbs.len() - original)?;
        limbs.resize(next, 0);
    }
    let mut end = original;
    while end > 0 {
        let start = end.saturating_sub(COPY_STRIDE);
        checkpoint(cancel, original - end)?;
        limbs.copy_within(start..end, start + whole);
        end = start;
    }
    fill_limbs(&mut limbs[..whole], 0, cancel)?;
    let bits = (bits % 32) as u32;
    if bits != 0 {
        let mut carry = 0_u32;
        for (at, limb) in limbs.iter_mut().skip(whole).enumerate() {
            checkpoint(cancel, at)?;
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
    _cancel: Option<&Cancel>,
) -> Result<u128, IntegerReserveError> {
    if left == 0 || right == 0 {
        return Ok(left | right);
    }
    let common = (left | right).trailing_zeros();
    left >>= left.trailing_zeros();
    while right != 0 {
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
    _cancel: Option<&Cancel>,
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
    pub(crate) fn copy_value_limbs(
        &self,
        cancel: Option<&Cancel>,
    ) -> Result<Self, IntegerReserveError> {
        copy_value_limbs(self, cancel)
    }
}

impl Integer {
    /// Copy the admitted integer, retaining the live allocation's owner.
    pub fn checked_copy(&self, bounds: &crate::Bounds) -> Result<Self, crate::Stop> {
        bounds.check(crate::LimitKind::IntegerBits, self.magnitude_bits())?;
        bounds.check(crate::LimitKind::ValueOccurrences, 1)?;
        let cancel = Some(bounds.cancel());
        let result = self.copy_value_limbs(cancel);
        finish_arithmetic(result)
    }

    /// `self^|exponent|` after checking semantic operands and the result's
    /// bit bracket. Sizing uses outward-rounded mantissas, not a full
    /// arbitrary-precision power of an unchecked exponent.
    #[implements("FR-418-AC-18", "FR-421-AC-1")]
    pub fn pow(&self, exponent: &Self, bounds: &crate::Bounds) -> Result<Self, crate::Stop> {
        use crate::{LimitKind, Needed};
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

        let cancel = Some(bounds.cancel());
        if upper <= maximum {
            let result = self.pow_limbs(exponent, cancel);
            let result = finish_arithmetic(result)?;
            bounds.check(LimitKind::IntegerBits, result.magnitude_bits())?;
            return Ok(result);
        }

        // The cheap bracket straddles the semantic limit. Build only fitting
        // prefixes. A multiplication whose bit bracket straddles the limit is
        // sized by comparison with the largest fitting magnitude divided by
        // the other factor, so an over-bound product is never constructed.
        let base = self.abs_limbs(cancel);
        let base = finish_arithmetic(base)?;
        let mut result = Self::one();
        let exponent_limbs = exponent.magnitude();
        for bit in (0..exponent.magnitude_bits()).rev() {
            finish_arithmetic(checkpoint(
                cancel,
                (exponent.magnitude_bits() - bit - 1) as usize,
            ))?;
            result = capped_positive_product(&result, &result, bounds, cancel)?;
            let at = usize::try_from(bit / 32).map_err(|_| {
                crate::Stop::Physical(crate::PhysicalStop::Capacity {
                    requested: Needed::Unrepresentable,
                })
            })?;
            if exponent_limbs.as_slice()[at] & (1_u32 << (bit % 32)) != 0 {
                result = capped_positive_product(&result, &base, bounds, cancel)?;
            }
        }
        if self.is_negative() && !exponent.is_even() {
            let negative = Self::zero().sub_limbs(&result, cancel);
            result = finish_arithmetic(negative)?;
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
    fn try_inline(value: i128) -> Result<Self, IntegerReserveError> {
        Ok(Self::small128(value))
    }
}

/// Multiply positive, admitted factors only after proving the product fits.
fn capped_positive_product(
    left: &Integer,
    right: &Integer,
    bounds: &crate::Bounds,
    cancel: Option<&Cancel>,
) -> Result<Integer, crate::Stop> {
    use crate::{LimitKind, Needed, Stop};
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
                fits_large_product(left, right, maximum, cancel)?
            }
        } else {
            fits_large_product(left, right, maximum, cancel)?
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
    let product = left.mul_limbs(right, cancel);
    finish_arithmetic(product)
}

fn fits_large_product(
    left: &Integer,
    right: &Integer,
    maximum: u64,
    cancel: Option<&Cancel>,
) -> Result<bool, crate::Stop> {
    let count = usize::try_from(maximum.div_ceil(32)).map_err(|_| {
        crate::Stop::Physical(crate::PhysicalStop::Capacity {
            requested: crate::Needed::Unrepresentable,
        })
    })?;
    let block = limb_block(count, cancel);
    let mut block = finish_arithmetic(block)?;
    finish_arithmetic(fill_limbs(&mut block, u32::MAX, cancel))?;
    let remainder = maximum % 32;
    if remainder != 0 {
        *block.last_mut().expect("positive bit bound") = u32::MAX >> (32 - remainder);
    }
    let mask = Integer::from_limbs(false, block, cancel);
    let mask = finish_arithmetic(mask)?;
    let divided = mask.div_mod_floor_limbs(NonZeroInteger::from_proven_nonzero(right), cancel);
    let (quotient, _) = finish_arithmetic(divided)?;
    let left = left.magnitude();
    let quotient = quotient.magnitude();
    let order = compare_magnitudes_limbs(left.as_slice(), quotient.as_slice(), cancel);
    Ok(!finish_arithmetic(order)?.is_gt())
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
        cancel: Option<&Cancel>,
    ) -> Result<Self, IntegerReserveError> {
        let mut limbs = limbs;
        if let Err(error) = trim_limbs(&mut limbs.limbs, cancel) {
            return Err(error);
        }
        if limbs.limbs.len() <= 4 {
            let magnitude = match fold_inline_magnitude(&limbs.limbs, cancel) {
                Ok(magnitude) => magnitude,
                Err(error) => return Err(error),
            };
            if let Some(value) = inline_signed_magnitude(negative, magnitude) {
                return Self::try_inline(value);
            }
        }
        Ok(Self(IntegerRepr::LargeDigits {
            sign: if negative { Sign::Minus } else { Sign::Plus },
            limbs: limbs.limbs,
            _storage: None,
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
    pub(crate) fn add_limbs(
        &self,
        other: &Self,
        cancel: Option<&Cancel>,
    ) -> Result<Self, IntegerReserveError> {
        self.add_or_sub_limbs(other, false, cancel)
    }

    /// `self - other`, asking the same exact result-block reservation as
    /// [`add_limbs`](Self::add_limbs) before requesting storage.
    #[implements("FR-396-AC-9")]
    pub(crate) fn sub_limbs(
        &self,
        other: &Self,
        cancel: Option<&Cancel>,
    ) -> Result<Self, IntegerReserveError> {
        self.add_or_sub_limbs(other, true, cancel)
    }

    #[implements(
        "FR-396-AC-2",
        "FR-396-AC-9",
        "FR-418-AC-2",
        "FR-418-AC-4",
        "FR-418-AC-9"
    )]
    fn add_or_sub_limbs(
        &self,
        other: &Self,
        subtract: bool,
        cancel: Option<&Cancel>,
    ) -> Result<Self, IntegerReserveError> {
        if let (Some(left), Some(right)) = (self.native(), other.native()) {
            let value = if subtract {
                left.checked_sub(right)
            } else {
                left.checked_add(right)
            };
            if let Some(value) = value {
                return Self::try_inline(value);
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
            let mut out = limb_block(longer.len().saturating_add(1), cancel)?;
            copy_limbs(&mut out[..longer.len()], longer, cancel)?;
            add_assign(&mut out, shorter, cancel)?;
            return Self::from_limbs(negative, out, cancel);
        }
        match compare_magnitudes_limbs(left, right, cancel)? {
            Ordering::Equal => Self::try_inline(0),
            Ordering::Greater => {
                let mut out = limb_block(left.len(), cancel)?;
                copy_limbs(&mut out, left, cancel)?;
                sub_assign(&mut out, right, cancel)?;
                Self::from_limbs(left_negative, out, cancel)
            }
            Ordering::Less => {
                let mut out = limb_block(right.len(), cancel)?;
                copy_limbs(&mut out, right, cancel)?;
                sub_assign(&mut out, left, cancel)?;
                Self::from_limbs(right_negative, out, cancel)
            }
        }
    }

    /// `|self|`, reserving the copied magnitude when it cannot be represented
    /// inline. Native values other than `i128::MIN` require no storage.
    #[implements("FR-396-AC-9", "FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn abs_limbs(&self, cancel: Option<&Cancel>) -> Result<Self, IntegerReserveError> {
        if let Some(value) = self.native() {
            if let Some(value) = value.checked_abs() {
                return Self::try_inline(value);
            }
        }
        let limbs = self.magnitude();
        let mut out = limb_block(limbs.as_slice().len(), cancel)?;
        copy_limbs(&mut out, limbs.as_slice(), cancel)?;
        Self::from_limbs(false, out, cancel)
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
    pub(crate) fn pow_limbs(
        &self,
        exponent: &Self,
        cancel: Option<&Cancel>,
    ) -> Result<Self, IntegerReserveError> {
        let exponent_limbs = exponent.magnitude();
        let limbs = exponent_limbs.as_slice();
        let mut nonzero = false;
        for (at, limb) in limbs.into_iter().enumerate() {
            checkpoint(cancel, at)?;
            if *limb != 0 {
                nonzero = true;
                break;
            }
        }
        if !nonzero {
            return Self::try_inline(1);
        }
        if self.is_zero() {
            return Self::try_inline(0);
        }
        let bits = limbs.len() * 32 - limbs.last().map_or(0, |limb| limb.leading_zeros() as usize);
        let mut base = copy_value_limbs(self, cancel)?;
        let mut result = Self::try_inline(1)?;
        for bit in 0..bits {
            checkpoint(cancel, bit)?;
            if limbs[bit / 32] & (1_u32 << (bit % 32)) != 0 {
                result = result.mul_limbs(&base, cancel)?;
            }
            if bit + 1 < bits {
                base = base.mul_limbs(&base, cancel)?;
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
    pub(crate) fn div_mod_floor_limbs(
        &self,
        divisor: NonZeroInteger<'_>,
        cancel: Option<&Cancel>,
    ) -> Result<(Self, Self), IntegerReserveError> {
        let divisor = divisor.get();
        if let (Some(dividend), Some(by)) = (self.native(), divisor.native()) {
            if let (Some(quotient), remainder) = inline_floor_pair(dividend, by) {
                match Self::try_inline(quotient) {
                    Ok(quotient) => {
                        return match Self::try_inline(remainder) {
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
        self.div_mod_floor_wide_limbs(divisor, cancel)
    }
}

impl Integer {
    // This path is reached only if the inline quotient was unavailable.
    #[cfg_attr(verus_keep_ghost, verus_spec)]
    #[cfg_attr(verus_keep_ghost, verifier::external_body)]
    fn div_mod_floor_wide_limbs(
        &self,
        divisor: &Integer,
        cancel: Option<&Cancel>,
    ) -> Result<(Self, Self), IntegerReserveError> {
        if self.is_zero() {
            return Ok((Self::try_inline(0)?, Self::try_inline(0)?));
        }
        let (dividend, by) = (self.magnitude(), divisor.magnitude());
        let (dividend, by) = (dividend.as_slice(), by.as_slice());
        let signs_differ = self.is_negative() != divisor.is_negative();
        match compare_magnitudes_limbs(dividend, by, cancel)? {
            Ordering::Equal => {
                let quotient = if signs_differ { -1 } else { 1 };
                return Ok((Self::try_inline(quotient)?, Self::try_inline(0)?));
            }
            Ordering::Less => {
                if !signs_differ {
                    return Ok((
                        Self::try_inline(0)?,
                        copy_magnitude_limbs(dividend, self.is_negative(), cancel)?,
                    ));
                }
                let mut remainder = limb_block(by.len(), cancel)?;
                copy_limbs(&mut remainder, by, cancel)?;
                sub_assign(&mut remainder, dividend, cancel)?;
                return Ok((
                    Self::try_inline(-1)?,
                    Self::from_limbs(divisor.is_negative(), remainder, cancel)?,
                ));
            }
            Ordering::Greater => {}
        }
        let (dividend_digits, divisor_digits) = (dividend.len().div_ceil(2), by.len().div_ceil(2));
        let quotient_negative = signs_differ;
        if divisor_digits == 1 {
            let mut quotient = limb_block(2 * dividend_digits, cancel)?;
            copy_limbs(&mut quotient[..dividend.len()], dividend, cancel)?;
            let mut padded = [0_u32; 2];
            copy_limbs(&mut padded[..by.len()], by, cancel)?;
            let remainder = divide_short(&mut quotient, pair(&padded), cancel)?;
            if signs_differ && remainder != 0 {
                add_carry(&mut quotient, 1, cancel)?;
            }
            let quotient = Self::from_limbs(quotient_negative, quotient, cancel)?;
            let remainder = if signs_differ && remainder != 0 {
                let magnitude = i128::from(pair(&padded) - remainder);
                Self::try_inline(
                    if divisor.is_negative() {
                        -magnitude
                    } else {
                        magnitude
                    },
                    cancel,
                )?
            } else {
                let magnitude = i128::from(remainder);
                Self::try_inline(
                    if self.is_negative() {
                        -magnitude
                    } else {
                        magnitude
                    },
                    cancel,
                )?
            };
            return Ok((quotient, remainder));
        }
        let mut v = limb_block(2 * divisor_digits, cancel)?;
        let mut u = limb_block(2 * dividend_digits + 2, cancel)?;
        let mut quotient = limb_block(2 * (dividend_digits - divisor_digits + 1), cancel)?;
        copy_limbs(&mut v[..by.len()], by, cancel)?;
        copy_limbs(&mut u[..dividend.len()], dividend, cancel)?;
        let shift = digit(&v, divisor_digits - 1).leading_zeros();
        shift_left_digits(&mut v, shift, cancel)?;
        shift_left_digits(&mut u, shift, cancel)?;
        divide_normalized(&mut u, &v, &mut quotient, cancel)?;
        shift_right_digits(&mut u, shift as usize, cancel)?;
        trim_to_digits(&mut u, cancel)?;
        let has_remainder = !trimmed(&u, cancel)?.is_empty();
        let remainder = if signs_differ && has_remainder {
            add_carry(&mut quotient, 1, cancel)?;
            fill_limbs(&mut v, 0, cancel)?;
            copy_limbs(&mut v[..by.len()], by, cancel)?;
            sub_assign(&mut v, trimmed(&u, cancel)?, cancel)?;
            trim_limbs(&mut v, cancel)?;
            Self::from_limbs(divisor.is_negative(), v, cancel)?
        } else {
            Self::from_limbs(self.is_negative(), u, cancel)?
        };
        let quotient = Self::from_limbs(quotient_negative, quotient, cancel)?;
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
    pub(crate) fn mul_limbs(
        &self,
        other: &Self,
        cancel: Option<&Cancel>,
    ) -> Result<Self, IntegerReserveError> {
        self.mul_limbs_with(other, cancel, crate::native_integer::widened_i64_product)
    }

    pub(crate) fn mul_limbs_with(
        &self,
        other: &Self,
        cancel: Option<&Cancel>,
        multiply: impl FnOnce(i64, i64) -> i128,
    ) -> Result<Self, IntegerReserveError> {
        if let (Some(left), Some(right)) = (self.native(), other.native()) {
            let product = match (i64::try_from(left), i64::try_from(right)) {
                (Ok(a), Ok(b)) => Some(multiply(a, b)),
                _ => left.checked_mul(right),
            };
            if let Some(product) = product {
                return Self::try_inline(product);
            }
        }
        if self.is_zero() || other.is_zero() {
            return Self::try_inline(0);
        }
        let negative = self.is_negative() != other.is_negative();
        let (left, right) = (self.magnitude(), other.magnitude());
        let (left, right) = (left.as_slice(), right.as_slice());
        let (longer, shorter) = if left.len() >= right.len() {
            (left, right)
        } else {
            (right, left)
        };
        let mut out = limb_block(longer.len().saturating_add(shorter.len()), cancel)?;
        let scratch_len = mul_scratch(longer.len(), shorter.len(), cancel)?;
        let mut scratch = limb_block(scratch_len, cancel)?;
        mul_limbs(&mut out, longer, shorter, &mut scratch, cancel)?;
        // from_limbs trims at most out.len() limbs and checks at most four
        // inline limbs. This is a linear bound, independent of their values.
        Self::from_limbs(negative, out, cancel)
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
    pub(crate) fn exact_div_limbs(
        &self,
        divisor: NonZeroInteger<'_>,
        cancel: Option<&Cancel>,
    ) -> Result<Self, IntegerReserveError> {
        let divisor = divisor.get();
        if let (Some(dividend), Some(by)) = (self.native(), divisor.native()) {
            if let Some(quotient) = dividend.checked_div(by) {
                return Self::try_inline(quotient);
            }
        }
        let (dividend, by) = (self.magnitude(), divisor.magnitude());
        let (dividend, by) = (dividend.as_slice(), by.as_slice());
        if compare_magnitudes_limbs(dividend, by, cancel)? == Ordering::Less {
            return Self::try_inline(0);
        }
        let negative = self.is_negative() != divisor.is_negative();
        let (dividend_digits, divisor_digits) = (dividend.len().div_ceil(2), by.len().div_ceil(2));
        if divisor_digits == 1 {
            let mut quotient = limb_block(2 * dividend_digits, cancel)?;
            copy_limbs(&mut quotient[..dividend.len()], dividend, cancel)?;
            let mut padded = [0_u32; 2];
            copy_limbs(&mut padded[..by.len()], by, cancel)?;
            divide_short(&mut quotient, pair(&padded), cancel)?;
            return Self::from_limbs(negative, quotient, cancel);
        }
        let mut v = limb_block(2 * divisor_digits, cancel)?;
        let mut u = limb_block(2 * dividend_digits + 2, cancel)?;
        let mut quotient = limb_block(2 * (dividend_digits - divisor_digits + 1), cancel)?;
        copy_limbs(&mut v[..by.len()], by, cancel)?;
        copy_limbs(&mut u[..dividend.len()], dividend, cancel)?;
        let shift = digit(&v, divisor_digits - 1).leading_zeros();
        shift_left_digits(&mut v, shift, cancel)?;
        shift_left_digits(&mut u, shift, cancel)?;
        divide_normalized(&mut u, &v, &mut quotient, cancel)?;
        Self::from_limbs(negative, quotient, cancel)
    }

    /// Compute a GCD against a nonzero machine digit without copying the
    /// magnitude into workspace. The divisor fits in the short divide width.
    pub(crate) fn gcd_short_limbs(
        &self,
        divisor: core::num::NonZeroU64,
        cancel: Option<&Cancel>,
    ) -> Result<Self, IntegerReserveError> {
        let divisor = u128::from(divisor.get());
        let mut remainder = 0_u128;
        let magnitude = self.magnitude();
        for (at, limb) in magnitude.as_slice().iter().rev().enumerate() {
            checkpoint(cancel, at)?;
            remainder = ((remainder << 32) | u128::from(*limb)) % divisor;
        }
        let divisor = binary_gcd_u128(remainder, divisor, cancel)?;
        Self::try_inline(divisor as i128)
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
    pub(crate) fn gcd_limbs(
        &self,
        other: &Self,
        cancel: Option<&Cancel>,
    ) -> Result<Self, IntegerReserveError> {
        if let (Some(left), Some(right)) = (self.native(), other.native()) {
            let divisor = binary_gcd_u128(left.unsigned_abs(), right.unsigned_abs(), cancel)?;
            if let Ok(divisor) = i128::try_from(divisor) {
                return Self::try_inline(divisor);
            }
        }
        let (left, right) = (self.magnitude(), other.magnitude());
        let (left, right) = (left.as_slice(), right.as_slice());
        if left.is_empty() || right.is_empty() {
            let kept = if left.is_empty() { right } else { left };
            let mut out = limb_block(kept.len(), cancel)?;
            copy_limbs(&mut out, kept, cancel)?;
            return Self::from_limbs(false, out, cancel);
        }
        let mut x = limb_block(even(left.len()), cancel)?;
        let mut y = limb_block(even(right.len()), cancel)?;
        copy_limbs(&mut x[..left.len()], left, cancel)?;
        copy_limbs(&mut y[..right.len()], right, cancel)?;
        let (x_twos, y_twos) = (
            trailing_zero_bits(&x, cancel)?,
            trailing_zero_bits(&y, cancel)?,
        );
        let common = x_twos.min(y_twos);
        shift_right_digits(&mut x, x_twos, cancel)?;
        shift_right_digits(&mut y, y_twos, cancel)?;
        let mut iteration = 0_usize;
        loop {
            checkpoint(cancel, iteration)?;
            iteration = iteration.wrapping_add(1);
            #[cfg(test)]
            phase_probe::hit(phase_probe::Phase::Gcd);
            match compare_magnitudes_limbs(trimmed(&x, cancel)?, trimmed(&y, cancel)?, cancel)? {
                Ordering::Equal => break,
                Ordering::Greater => {
                    sub_digits(&mut x, &y, cancel)?;
                    let twos = trailing_zero_bits(&x, cancel)?;
                    shift_right_digits(&mut x, twos, cancel)?;
                }
                Ordering::Less => {
                    sub_digits(&mut y, &x, cancel)?;
                    let twos = trailing_zero_bits(&y, cancel)?;
                    shift_right_digits(&mut y, twos, cancel)?;
                }
            }
        }
        drop(y);
        trim_limbs(&mut x, cancel)?;
        shift_left_in_capacity(&mut x, common, cancel)?;
        Self::from_limbs(false, x, cancel)
    }

    /// Parse canonical integer text with checked input and magnitude bounds.
    pub fn parse_canonical(spelling: &str, bounds: &crate::Bounds) -> Result<Self, crate::Stop> {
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
        let cancel = Some(bounds.cancel());
        let result = Self::parse_limbs(spelling, cancel);
        let value = match result {
            Ok(value) => value,
            Err(IntegerParseError::NonCanonical(_)) => {
                return Err(crate::Stop::Semantic(crate::SemanticStop::IntegerSpelling))
            }
            Err(IntegerParseError::Reserve(error)) => return finish_arithmetic(Err(error)),
        };
        bounds.check(crate::LimitKind::IntegerBits, value.magnitude_bits())?;
        Ok(value)
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4")]
    pub(crate) fn parse_limbs(
        spelling: &str,
        cancel: Option<&Cancel>,
    ) -> Result<Self, IntegerParseError> {
        let digits = spelling.strip_prefix('-').unwrap_or(spelling);
        let canonical = match digits.as_bytes() {
            [] => false,
            [b'0'] => digits.len() == spelling.len(),
            [first, rest @ ..] => {
                if !(b'1'..=b'9').contains(first) {
                    false
                } else {
                    let mut valid = true;
                    for (at, byte) in rest.iter().enumerate() {
                        checkpoint(cancel, at)?;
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
            if let Ok(value) = spelling.parse::<i128>() {
                return Ok(Self::try_inline(value)?);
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
        let mut limbs = limb_block(even(bits.div_ceil(32)), cancel)?;
        let mut used = 0_usize;
        for (at, chunk) in digits.as_bytes().chunks(DIGIT_CHUNK).enumerate() {
            checkpoint(cancel, at)?;
            let (mut carry, mut scale) = (0_u64, 1_u64);
            for digit in chunk {
                carry = carry * 10 + u64::from(digit - b'0');
                scale *= 10;
            }
            let span = even(used);
            for (at, limb) in limbs[..span].chunks_exact_mut(2).enumerate() {
                checkpoint(cancel, at)?;
                let cell = u128::from(pair(limb)) * u128::from(scale) + u128::from(carry);
                limb[0] = cell as u32;
                limb[1] = (cell >> 32) as u32;
                carry = (cell >> 64) as u64;
            }
            used = span;
            if carry != 0 {
                limbs[used] = carry as u32;
                limbs[used + 1] = (carry >> 32) as u32;
                used += 2;
            }
            let initial = used;
            while used > 0 {
                checkpoint(cancel, initial - used)?;
                if limbs[used - 1] != 0 {
                    break;
                }
                used -= 1;
            }
        }
        Ok(Self::from_limbs(
            digits.len() != spelling.len(),
            limbs,
            cancel,
        )?)
    }
}

impl Integer {
    pub(super) fn add_unlimited(&self, other: &Self) -> Self {
        infallible(self.add_limbs(other, None))
    }

    pub(super) fn sub_unlimited(&self, other: &Self) -> Self {
        infallible(self.sub_limbs(other, None))
    }

    pub(super) fn abs_unlimited(&self) -> Self {
        infallible(self.abs_limbs(None))
    }

    pub(super) fn div_mod_floor_unlimited(&self, divisor: NonZeroInteger<'_>) -> (Self, Self) {
        infallible(self.div_mod_floor_limbs(divisor, None))
    }

    pub(super) fn mul_unlimited(&self, other: &Self) -> Self {
        infallible(self.mul_limbs(other, None))
    }

    pub(super) fn exact_div_unlimited(&self, divisor: NonZeroInteger<'_>) -> Self {
        infallible(self.exact_div_limbs(divisor, None))
    }

    pub(super) fn gcd_unlimited(&self, other: &Self) -> Self {
        infallible(self.gcd_limbs(other, None))
    }

    pub(super) fn parse_unlimited(spelling: &str) -> Result<Self, NonCanonicalInteger> {
        match Self::parse_limbs(spelling, None) {
            Ok(value) => Ok(value),
            Err(IntegerParseError::NonCanonical(error)) => Err(error),
            Err(IntegerParseError::Reserve(error)) => infallible(Err(error)),
        }
    }
}
