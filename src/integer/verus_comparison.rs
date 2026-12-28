// SPDX-License-Identifier: AGPL-3.0-or-later
//! Signed values and magnitude order for inline Exact integers.

use core::cmp::Ordering;
use vstd::prelude::*;

use super::{Integer, IntegerRepr, Magnitude, NonZeroInteger};

verus! {

impl Integer {
    /// The mathematical coefficient carried by the two inline representations.
    pub closed spec fn inline_view(&self) -> Option<i128> {
        match &self.0 {
            IntegerRepr::Small64 { value, .. } => Some(*value as i128),
            IntegerRepr::Small128 { value, .. } => Some(*value),
            IntegerRepr::LargeDigits { .. } => None,
        }
    }

    /// Exact size of the inline magnitude, including one bit for zero.
    pub closed spec fn inline_bits(&self) -> Option<u64> {
        match self.inline_view() {
            Some(value) => Some(crate::native_decimal::verus_proofs::bits_of(value.unsigned_abs())),
            None => None,
        }
    }

    /// The exact bounded unsigned projection of an original inline value.
    pub closed spec fn inline_u64(&self) -> Option<u64> {
        match self.inline_view() {
            Some(value) if 0 <= value <= u64::MAX as i128 => Some(value as u64),
            _ => None,
        }
    }

    /// Decimal digits of the inline magnitude, including one digit for zero.
    pub(crate) closed spec fn inline_decimal_digits(&self) -> Option<u64> {
        match self.inline_view() {
            Some(value) => Some(crate::native_decimal::verus_proofs::digits_of(value.unsigned_abs())),
            None => None,
        }
    }

    /// Relate the sealed magnitude views to one known inline coefficient.
    pub(crate) proof fn inline_metadata(&self, coefficient: i128)
        requires self.inline_view() == Some(coefficient),
        ensures
            self.inline_bits() == Some(crate::native_decimal::verus_proofs::bits_of(coefficient.unsigned_abs())),
            self.inline_decimal_digits()
                == Some(crate::native_decimal::verus_proofs::digits_of(coefficient.unsigned_abs())),
    {
    }
}

impl NonZeroInteger<'_> {
    /// The numeric view of the original borrowed divisor.
    pub closed spec fn inline_view(self) -> Option<i128> {
        self.0.inline_view()
    }
}

impl Magnitude<'_> {
    pub(crate) closed spec fn has_valid_limb_length(&self) -> bool {
        match self {
            Magnitude::Inline { len, .. } => *len <= 4,
            Magnitude::Slice(_) => true,
        }
    }

    pub(crate) closed spec fn limb_view(&self) -> Seq<u32> {
        match self {
            Magnitude::Inline { limbs, len } => limbs@.take(*len as int),
            Magnitude::Slice(limbs) => limbs@,
        }
    }
}

/// Signed order of the two coefficients, including i128::MIN.
pub(crate) open spec fn signed_order(left: int, right: int) -> Ordering {
    if left < right {
        Ordering::Less
    } else if left > right {
        Ordering::Greater
    } else {
        Ordering::Equal
    }
}

/// Magnitude in mathematical integers, where negating i128::MIN is exact.
pub(crate) open spec fn unsigned_value(value: int) -> int {
    if value < 0 { -value } else { value }
}

pub(crate) open spec fn inline_from_magnitude(negative: bool, magnitude: int) -> Option<i128> {
    let signed = if negative { -magnitude } else { magnitude };
    if i128::MIN <= signed <= i128::MAX { Some(signed as i128) } else { None }
}

pub(crate) open spec fn radix_power(n: int) -> int {
    if n == 0 { 1 }
    else if n == 1 { 0x1_0000_0000 }
    else if n == 2 { 0x1_0000_0000_0000_0000 }
    else if n == 3 { 0x1_0000_0000_0000_0000_0000_0000 }
    else { 0x1_0000_0000_0000_0000int * 0x1_0000_0000_0000_0000int }
}

pub(crate) open spec fn limb_sum(limbs: Seq<u32>) -> int {
    (if limbs.len() > 0 { limbs[0] as int } else { 0 })
        + (if limbs.len() > 1 { limbs[1] as int * radix_power(1) } else { 0 })
        + (if limbs.len() > 2 { limbs[2] as int * radix_power(2) } else { 0 })
        + (if limbs.len() > 3 { limbs[3] as int * radix_power(3) } else { 0 })
}

pub(crate) open spec fn canonical(limbs: Seq<u32>) -> bool {
    limbs.len() <= 4 && (limbs.len() == 0 || limbs.last() != 0)
}

pub(crate) proof fn radix_step(index: int)
    requires 0 <= index < 4,
    ensures radix_power(index + 1) == radix_power(index) * radix_power(1),
{
    assert(index == 0 || index == 1 || index == 2 || index == 3);
}

pub(crate) proof fn radix_monotone(left: int, right: int)
    requires 0 <= left <= right <= 4,
    ensures radix_power(left) <= radix_power(right),
{
}

pub(crate) proof fn split_low_limb(value: u128)
    ensures value as int == (value >> 32) as int * radix_power(1) + (value as u32) as int,
{
    let upper = value >> 32u32;
    assert(upper <= 0xffff_ffff_ffff_ffff_ffff_ffffu128) by (bit_vector);
    assert((upper << 32u32) == upper * 0x1_0000_0000u128) by (bit_vector);
    assert(value == (upper << 32u32) + (value as u32) as u128) by (bit_vector);
}

pub(crate) proof fn extend_limb_sum(before: Seq<u32>, after: Seq<u32>, index: int)
    requires
        0 <= index < 4,
        before.len() == 4,
        after.len() == 4,
        forall|i: int| 0 <= i < index ==> #[trigger] before[i] == after[i],
    ensures
        limb_sum(after.take(index + 1))
            == limb_sum(before.take(index)) + after[index] as int * radix_power(index),
{
    assert(index > 0 ==> before.take(index)[0] == after.take(index + 1)[0]);
    assert(index > 1 ==> before.take(index)[1] == after.take(index + 1)[1]);
    assert(index > 2 ==> before.take(index)[2] == after.take(index + 1)[2]);
    assert(after.take(index + 1)[index] == after[index]);
}

pub(crate) proof fn magnitude_range(limbs: Seq<u32>)
    requires limbs.len() <= 4,
    ensures
        0 <= limb_sum(limbs) < radix_power(limbs.len() as int),
{
}

pub(crate) proof fn canonical_magnitude_range(limbs: Seq<u32>)
    requires canonical(limbs),
    ensures
        0 <= limb_sum(limbs) < radix_power(limbs.len() as int),
        limbs.len() > 0 ==> radix_power(limbs.len() as int - 1) <= limb_sum(limbs),
{
    magnitude_range(limbs);
    if limbs.len() > 0 {
        assert(limbs[limbs.len() as int - 1] > 0);
    }
}

pub(crate) proof fn prepend_limb(limbs: Seq<u32>, index: int)
    requires limbs.len() <= 4, 0 <= index < limbs.len(),
    ensures
        limb_sum(limbs.skip(index)) == limbs[index] as int
            + limb_sum(limbs.skip(index + 1)) * radix_power(1),
{
    let suffix = limbs.skip(index);
    let high = limbs.skip(index + 1);
    assert(suffix.len() == high.len() + 1);
    assert(suffix[0] == limbs[index]);
    assert(high.len() > 0 ==> suffix[1] == high[0]);
    assert(high.len() > 1 ==> suffix[2] == high[1]);
    assert(high.len() > 2 ==> suffix[3] == high[2]);
}

pub(crate) proof fn differing_high_limb(left: Seq<u32>, right: Seq<u32>, index: int)
    requires
        left.len() == right.len() <= 4,
        0 <= index < left.len(),
        left[index] != right[index],
        forall|i: int| index < i < left.len() ==> #[trigger] left[i] == right[i],
    ensures
        signed_order(limb_sum(left), limb_sum(right))
            == signed_order(left[index] as int, right[index] as int),
{
    assert(left.take(index).len() == index && right.take(index).len() == index);
    magnitude_range(left.take(index));
    magnitude_range(right.take(index));
    assert(index < 1 < left.len() ==> left[1] == right[1]);
    assert(index < 2 < left.len() ==> left[2] == right[2]);
    assert(index < 3 < left.len() ==> left[3] == right[3]);
    let prefix_left = limb_sum(left.take(index));
    let prefix_right = limb_sum(right.take(index));
    let base = radix_power(index);
    let diff = (left[index] as int) - (right[index] as int);
    assert(limb_sum(left) - limb_sum(right) == diff * base + prefix_left - prefix_right);
    if diff < 0 {
        assert(diff * base <= -base) by (nonlinear_arith) requires diff <= -1, base > 0;
    } else {
        assert(diff * base >= base) by (nonlinear_arith) requires diff >= 1, base > 0;
    }
}

}
