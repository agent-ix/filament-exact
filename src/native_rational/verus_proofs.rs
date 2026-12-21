// SPDX-License-Identifier: AGPL-3.0-or-later
//! Verus proofs for the native Rational carrier over the full `i64` domain
//! (FR-408 Behavior 18 row a, IR-1544). Compiled only by a Verus run
//! (`cfg(verus_keep_ghost)`).

use vstd::arithmetic::power2::*;
use vstd::prelude::*;

use super::{NativeRational, NativeRationalCapacity, NativeRationalRefusal, Operation};
use crate::native_fraction::verus_proofs as fraction;
use crate::numeric::OrderingOperator;

verus! {

#[verifier::external_type_specification]
pub struct ExNativeRationalCapacity(NativeRationalCapacity);

#[verifier::external_type_specification]
pub struct ExNativeRationalRefusal(NativeRationalRefusal);

/// Specification of the production `NativeRational::from_i64_parts`.
pub open spec fn from_i64_parts(
    numerator: i64,
    denominator: i64,
    r: Result<NativeRational, NativeRationalRefusal>,
) -> bool {
    if denominator == 0 {
        r == Err::<NativeRational, _>(NativeRationalRefusal::ZeroDenominator)
    } else if !fraction::is_canonical_pair(numerator, denominator) {
        r == Err::<NativeRational, _>(NativeRationalRefusal::NonCanonical)
    } else {
        r is Ok && r->Ok_0.parts() == (numerator as i128, denominator as i128)
    }
}

/// Row (a): for every `i64` pair, `from_i64_parts` refuses a zero denominator
/// first, then a pair that is not canonical, and otherwise builds the carrier
/// of exactly that pair.
pub fn row_from_i64_parts(numerator: i64, denominator: i64) -> (r: Result<
    NativeRational,
    NativeRationalRefusal,
>)
    ensures
        denominator == 0 ==> r == Err::<NativeRational, _>(NativeRationalRefusal::ZeroDenominator),
        denominator != 0 && !fraction::canonical(numerator as int, denominator as int) ==> r == Err::<
            NativeRational,
            _,
        >(NativeRationalRefusal::NonCanonical),
        fraction::canonical(numerator as int, denominator as int) ==> r is Ok && r->Ok_0.parts() == (
            numerator as i128,
            denominator as i128,
        ),
{
    proof {
        fraction::lemma_is_canonical_pair(numerator, denominator);
    }
    NativeRational::from_i64_parts(numerator, denominator)
}

// ---- bit lengths --------------------------------------------------------------

#[verifier::external_type_specification]
pub(super) struct ExOperation(Operation);

/// `B(m)`: the bit length of a magnitude, with `B(0) = 1` (FR-408 Behavior 11).
pub open spec fn bit_len(m: nat) -> nat
    decreases m,
{
    if m <= 1 {
        1
    } else {
        1 + bit_len(m / 2)
    }
}

/// Specification of the production `bits`: `B(|value|)`.
pub open spec fn bits(value: i128) -> u64 {
    bit_len(value.unsigned_abs() as nat) as u64
}

pub proof fn lemma_bit_len_bound(m: nat, j: nat)
    requires
        m < pow2(j),
        j >= 1,
    ensures
        1 <= bit_len(m) <= j,
    decreases m,
{
    if m >= 2 {
        lemma2_to64();
        lemma_pow2_unfold(j);
        if j == 1 {
            assert(false);
        }
        lemma_bit_len_bound(m / 2, (j - 1) as nat);
    }
}

pub proof fn lemma_leading_zeros(m: u128)
    ensures
        m != 0 ==> 128 - m.leading_zeros() == bit_len(m as nat),
        m == 0 ==> m.leading_zeros() == 128,
        1 <= bit_len(m as nat) <= 128,
        m.leading_zeros() <= 128,
    decreases m,
{
    reveal_with_fuel(crate::verus_std_specs::u128_leading_zeros, 3);
    lemma2_to64();
    lemma2_to64_rest();
    lemma_pow2_adds(64, 63);
    lemma_pow2_adds(64, 64);
    lemma_bit_len_bound(m as nat, 128);
    if m >= 2 {
        lemma_bit_len_bound((m / 2) as nat, 127);
        lemma_leading_zeros(m / 2);
    }
}

/// The capacity checks of an add or subtract in order, then the exact
/// integers (FR-408 Behavior 9). `combined` is `a q + c p` or `a q - c p`.
pub open spec fn form_sum(a: i128, p: i128, c: i128, q: i128, combined: int) -> Result<
    (i128, i128),
    NativeRationalRefusal,
> {
    if !in_i128(a * q) {
        Err(NativeRationalRefusal::Capacity(NativeRationalCapacity::LeftProduct))
    } else if !in_i128(c * p) {
        Err(NativeRationalRefusal::Capacity(NativeRationalCapacity::RightProduct))
    } else if !in_i128(combined) {
        Err(NativeRationalRefusal::Capacity(NativeRationalCapacity::Combination))
    } else if !in_i128(p * q) {
        Err(NativeRationalRefusal::Capacity(NativeRationalCapacity::Denominator))
    } else {
        Ok((combined as i128, (p * q) as i128))
    }
}

/// `a/p + c/q` before reduction.
pub open spec fn form_add(a: i128, p: i128, c: i128, q: i128) -> Result<
    (i128, i128),
    NativeRationalRefusal,
> {
    form_sum(a, p, c, q, a * q + c * p)
}

/// `a/p - c/q` before reduction.
pub open spec fn form_subtract(a: i128, p: i128, c: i128, q: i128) -> Result<
    (i128, i128),
    NativeRationalRefusal,
> {
    form_sum(a, p, c, q, a * q - c * p)
}

/// `a/p * c/q` before reduction.
pub open spec fn form_multiply(a: i128, p: i128, c: i128, q: i128) -> Result<
    (i128, i128),
    NativeRationalRefusal,
> {
    if !in_i128(a * c) {
        Err(NativeRationalRefusal::Capacity(NativeRationalCapacity::LeftProduct))
    } else if !in_i128(p * q) {
        Err(NativeRationalRefusal::Capacity(NativeRationalCapacity::Denominator))
    } else {
        Ok(((a * c) as i128, (p * q) as i128))
    }
}

/// Specification of the production `form`.
pub(super) open spec fn form(operation: Operation, a: i128, p: i128, c: i128, q: i128) -> Result<
    (i128, i128),
    NativeRationalRefusal,
> {
    match operation {
        Operation::Add => form_add(a, p, c, q),
        Operation::Subtract => form_subtract(a, p, c, q),
        Operation::Multiply => form_multiply(a, p, c, q),
    }
}

/// `x` fits signed 128 bits.
pub open spec fn in_i128(x: int) -> bool {
    i128::MIN <= x <= i128::MAX
}

/// `x` fits signed 64 bits.
pub open spec fn in_i64(x: int) -> bool {
    i64::MIN <= x <= i64::MAX
}

/// Inside signed 64 bits, with positive denominators, no operation is a
/// capacity refusal and the formed integers are the exact ones.
pub(super) proof fn lemma_form_i64(operation: Operation, a: i128, p: i128, c: i128, q: i128)
    requires
        in_i64(a as int),
        in_i64(p as int),
        in_i64(c as int),
        in_i64(q as int),
        p > 0,
        q > 0,
    ensures
        in_i128(unreduced(operation, a as int, p as int, c as int, q as int).0),
        in_i128(unreduced(operation, a as int, p as int, c as int, q as int).1),
        unreduced(operation, a as int, p as int, c as int, q as int).1 > 0,
        form(operation, a, p, c, q) == Ok::<(i128, i128), NativeRationalRefusal>(
            (
                unreduced(operation, a as int, p as int, c as int, q as int).0 as i128,
                unreduced(operation, a as int, p as int, c as int, q as int).1 as i128,
            ),
        ),
{
    lemma_product_i64(a as int, c as int);
    lemma_product_i64(a as int, q as int);
    lemma_product_i64(c as int, p as int);
    lemma_product_i64(p as int, q as int);
    assert(p * q > 0) by (nonlinear_arith)
        requires
            p > 0,
            q > 0,
    ;
}

/// The exact unreduced numerator and denominator of `a/p (op) c/q`.
pub(super) open spec fn unreduced(operation: Operation, a: int, p: int, c: int, q: int) -> (int, int) {
    (
        match operation {
            Operation::Multiply => a * c,
            Operation::Add => a * q + c * p,
            Operation::Subtract => a * q - c * p,
        },
        p * q,
    )
}

/// A product of two signed 64-bit values is at most `2^126` in magnitude, and
/// at most `2^126 - 2^63` when one factor is positive.
pub proof fn lemma_product_i64(x: int, y: int)
    requires
        in_i64(x),
        in_i64(y),
    ensures
        -0x4000_0000_0000_0000_0000_0000_0000_0000 <= x * y <= 0x4000_0000_0000_0000_0000_0000_0000_0000,
        y > 0 ==> -0x3fff_ffff_ffff_ffff_8000_0000_0000_0000 <= x * y
            <= 0x3fff_ffff_ffff_ffff_8000_0000_0000_0000,
{
    assert(-0x4000_0000_0000_0000_0000_0000_0000_0000 <= x * y
        <= 0x4000_0000_0000_0000_0000_0000_0000_0000) by (nonlinear_arith)
        requires
            -0x8000_0000_0000_0000 <= x <= 0x7fff_ffff_ffff_ffff,
            -0x8000_0000_0000_0000 <= y <= 0x7fff_ffff_ffff_ffff,
    ;
    if y > 0 {
        assert(-0x3fff_ffff_ffff_ffff_8000_0000_0000_0000 <= x * y
            <= 0x3fff_ffff_ffff_ffff_8000_0000_0000_0000) by (nonlinear_arith)
            requires
                -0x8000_0000_0000_0000 <= x <= 0x7fff_ffff_ffff_ffff,
                0 < y <= 0x7fff_ffff_ffff_ffff,
        ;
    }
}

// ---- charges ------------------------------------------------------------------

/// The larger of two amounts.
pub open spec fn max_u64(a: u64, b: u64) -> u64 {
    if a >= b {
        a
    } else {
        b
    }
}

/// `max(B(a), B(p), B(c), B(q))` (Behavior 11 and 12, the operands amount).
pub open spec fn operand_bits(a: i128, p: i128, c: i128, q: i128) -> u64 {
    max_u64(max_u64(max_u64(bits(a), bits(p)), bits(c)), bits(q))
}

/// `max(max(B(a) + B(q), B(c) + B(p)) + 1, B(p) + B(q))` (Behavior 11, add
/// and subtract).
pub open spec fn sum_bits(a: i128, p: i128, c: i128, q: i128) -> u64 {
    max_u64(
        (max_u64((bits(a) + bits(q)) as u64, (bits(c) + bits(p)) as u64) + 1) as u64,
        (bits(p) + bits(q)) as u64,
    )
}

/// `max(B(a) + B(c), B(p) + B(q))` (Behavior 11, multiply).
pub open spec fn product_bits(a: i128, p: i128, c: i128, q: i128) -> u64 {
    max_u64((bits(a) + bits(c)) as u64, (bits(p) + bits(q)) as u64)
}

/// Specification of the production `arithmetic_bits`.
pub(super) open spec fn arithmetic_bits(operation: Operation, a: i128, p: i128, c: i128, q: i128) -> u64 {
    match operation {
        Operation::Multiply => product_bits(a, p, c, q),
        _ => sum_bits(a, p, c, q),
    }
}

pub proof fn lemma_negative_product(p: i128, c: i128)
    requires
        p > 0,
        c < 0,
    ensures
        p * c < 0,
{
    assert(p * c < 0) by (nonlinear_arith)
        requires
            p > 0,
            c < 0,
    ;
}

/// A product of two positive values is positive.
pub proof fn lemma_positive_product(p: i128, q: i128)
    requires
        p > 0,
        q > 0,
    ensures
        p * q > 0,
{
    assert(p * q > 0) by (nonlinear_arith)
        requires
            p > 0,
            q > 0,
    ;
}

// ---- ordering -----------------------------------------------------------------

/// `max(B(a) + B(q), B(c) + B(p))` (Behavior 12, the arithmetic amount).
pub open spec fn cross_bits(a: i128, p: i128, c: i128, q: i128) -> u64 {
    max_u64((bits(a) + bits(q)) as u64, (bits(c) + bits(p)) as u64)
}

/// Mathematical comparison of the exact cross products.
pub open spec fn order_holds(operator: OrderingOperator, first: int, second: int) -> bool {
    match operator {
        OrderingOperator::Less => first < second,
        OrderingOperator::LessOrEqual => first <= second,
        OrderingOperator::Greater => first > second,
        OrderingOperator::GreaterOrEqual => first >= second,
    }
}

/// A canonical native fraction with signed 64-bit parts.
pub open spec fn i64_carrier(value: NativeRational) -> bool {
    in_i64(value.parts().0 as int) && in_i64(value.parts().1 as int) && fraction::canonical(
        value.parts().0 as int,
        value.parts().1 as int,
    )
}

/// Canonical rational representations are unique.
pub proof fn row_equal_structural_is_cross_product(left: NativeRational, right: NativeRational)
    requires
        i64_carrier(left),
        i64_carrier(right),
    ensures
        left.parts() == right.parts() <==> left.parts().0 * right.parts().1 == right.parts().0
            * left.parts().1,
{
    fraction::lemma_canonical_unique(
        left.parts().0 as int,
        left.parts().1 as int,
        right.parts().0 as int,
        right.parts().1 as int,
    );
}

} // verus!
