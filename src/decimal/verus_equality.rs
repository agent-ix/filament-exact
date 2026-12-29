// SPDX-License-Identifier: AGPL-3.0-or-later
//! Exact Decimal normalization and equality of retained coefficients.

use vstd::arithmetic::div_mod::{lemma_fundamental_div_mod_converse, lemma_mod_multiples_basic};
use vstd::prelude::*;

use crate::native_decimal::verus_proofs::{lemma_pow10_adds, lemma_pow10_pos, pow10};

verus! {

/// A pair reached by stripping decimal zeros while preserving the value.
pub(super) open spec fn stripped_from(original: (i128, u32), value: (i128, u32)) -> bool {
    &&& value.1 <= original.1
    &&& original.0 as int == (value.0 as int) * (pow10((original.1 - value.1) as nat) as int)
}

/// The least-scale pair equivalent to the original pair.
pub(super) open spec fn canonical(original: (i128, u32), value: (i128, u32)) -> bool {
    &&& stripped_from(original, value)
    &&& (value.1 == 0 || (value.0 as int) % 10 != 0)
}

pub(super) proof fn start_stripping(value: (i128, u32))
    ensures stripped_from(value, value),
{
    let exponent = (value.1 - value.1) as nat;
    assert(exponent == 0);
    assert(pow10(0) == 1) by (compute_only);
    assert(value.0 as int == (value.0 as int) * (pow10(exponent) as int)) by (nonlinear_arith)
        requires pow10(exponent) as int == 1,
    ;
}

pub(super) proof fn normalize_zero(scale: u32)
    ensures canonical((0i128, scale), (0i128, 0u32)),
{
}

pub(super) proof fn floor_remainder(value: i128, quotient: i128, remainder: i128)
    requires
        value as int == 10 * (quotient as int) + remainder as int,
        0 <= remainder < 10,
    ensures
        (value as int) % 10 == remainder as int,
{
    lemma_fundamental_div_mod_converse(value as int, 10, quotient as int, remainder as int);
}

/// One exact division by ten leaves the represented value unchanged.
pub(super) proof fn strip_one_zero(original: (i128, u32), value: (i128, u32), quotient: i128)
    requires
        stripped_from(original, value),
        value.1 > 0,
        value.0 as int == 10 * (quotient as int),
    ensures
        stripped_from(original, (quotient, (value.1 - 1) as u32)),
{
    let exponent = (original.1 - value.1) as nat;
    lemma_pow10_adds(1, exponent);
    assert(pow10(1) == 10) by (compute_only);
    assert(
        original.0 as int == (quotient as int) * (pow10((original.1 - value.1 + 1) as nat) as int)
    ) by (nonlinear_arith)
        requires
            original.0 as int == (value.0 as int) * (pow10(exponent) as int),
            value.0 as int == 10 * (quotient as int),
            pow10((original.1 - value.1 + 1) as nat) as int == 10 * (pow10(exponent) as int),
    ;
}

/// If two canonical pairs represent one retained pair, neither's scale can be smaller.
proof fn canonical_scale_cannot_differ(
    original: (i128, u32),
    smaller: (i128, u32),
    larger: (i128, u32),
)
    requires
        canonical(original, smaller),
        canonical(original, larger),
        smaller.1 < larger.1,
    ensures false,
{
    let gap = (larger.1 - smaller.1) as nat;
    let base = (original.1 - larger.1) as nat;
    let factor = pow10(base) as int;
    let multiplier = pow10(gap) as int;
    lemma_pow10_pos(base);
    lemma_pow10_adds(gap, base);
    assert((original.1 - smaller.1) as nat == gap + base);
    assert(larger.0 as int == (smaller.0 as int) * multiplier) by (nonlinear_arith)
        requires
            factor > 0,
            original.0 as int == (larger.0 as int) * factor,
            original.0 as int == (smaller.0 as int) * (pow10((original.1 - smaller.1) as nat) as int),
            (pow10((original.1 - smaller.1) as nat) as int) == multiplier * factor,
    ;
    let shifted = (smaller.0 as int) * (pow10((gap - 1) as nat) as int);
    assert(pow10(gap) == 10 * pow10((gap - 1) as nat));
    assert(larger.0 as int == shifted * 10) by (nonlinear_arith)
        requires
            larger.0 as int == (smaller.0 as int) * multiplier,
            multiplier == 10 * (pow10((gap - 1) as nat) as int),
            shifted == (smaller.0 as int) * (pow10((gap - 1) as nat) as int),
    ;
    lemma_mod_multiples_basic(shifted, 10);
    assert((larger.0 as int) % 10 == 0);
}

/// Canonical normalization is unique for each retained pair.
pub(super) proof fn canonical_is_unique(original: (i128, u32), left: (i128, u32), right: (i128, u32))
    requires
        canonical(original, left),
        canonical(original, right),
    ensures left == right,
{
    if left.1 < right.1 {
        canonical_scale_cannot_differ(original, left, right);
    } else if right.1 < left.1 {
        canonical_scale_cannot_differ(original, right, left);
    } else {
        let expansion = (original.1 - left.1) as nat;
        let factor = pow10(expansion) as int;
        lemma_pow10_pos(expansion);
        assert(left.0 == right.0) by (nonlinear_arith)
            requires
                factor > 0,
                (left.0 as int) * factor == original.0 as int,
                (right.0 as int) * factor == original.0 as int,
        ;
    }
}

/// At a shared retained scale, normalized equality is coefficient equality.
pub(super) proof fn shared_scale_equality(
    left: (i128, u32),
    right: (i128, u32),
    lhs: (i128, u32),
    rhs: (i128, u32),
)
    requires
        left.1 == right.1,
        canonical(left, lhs),
        canonical(right, rhs),
    ensures (lhs == rhs) == (left.0 == right.0),
{
    if left.0 == right.0 {
        assert(left == right);
        canonical_is_unique(left, lhs, rhs);
    }
    if lhs == rhs {
        assert(left.0 == right.0);
    }
}

/// A scale-zero draw may compare with the literal's borrowed canonical pair.
pub(super) proof fn scale_zero_literal_equality(
    draw: (i128, u32),
    draw_normalized: (i128, u32),
    literal: (i128, u32),
)
    requires
        draw.1 == 0,
        canonical(draw, draw_normalized),
        literal.1 == 0,
    ensures (draw_normalized == literal) == (draw.0 == literal.0),
{
    start_stripping(draw);
    assert(canonical(draw, draw));
    canonical_is_unique(draw, draw, draw_normalized);
}

} // verus!
