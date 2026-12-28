// SPDX-License-Identifier: AGPL-3.0-or-later
//! The signed product and its native result range.

#[cfg(not(verus_keep_ghost))]
use ix_trace_rs::implements;
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {

proof fn lemma_wide_i64_product(left: i64, right: i64)
    ensures
        -85070591730234615865843651857942052864int
            <= (left as int) * (right as int)
            <= 85070591730234615865843651857942052864int,
{
    let x = left as int;
    let y = right as int;
    let bound = 9223372036854775808int;
    assert(-bound <= x <= bound && -bound <= y <= bound);
    assert(-bound * bound <= x * y <= bound * bound) by (nonlinear_arith)
        requires -bound <= x <= bound, -bound <= y <= bound;
}

}

#[cfg_attr(verus_keep_ghost, verus_spec(retained =>
    ensures retained == if i64::MIN as i128 <= product && product <= i64::MAX as i128 {
        Some(product)
    } else {
        None
    }
))]
pub(crate) fn retain_i64_product(product: i128) -> Option<i128> {
    if (i64::MIN as i128 <= product) && (product <= i64::MAX as i128) {
        Some(product)
    } else {
        None
    }
}

macro_rules! i128_interval_contains_body {
    ($value:expr, $lower:expr, $upper:expr) => {
        $lower <= $value && $value <= $upper
    };
}

#[cfg(not(verus_keep_ghost))]
#[implements("FR-397-AC-9")]
pub(crate) fn i128_interval_contains(value: i128, lower: i128, upper: i128) -> bool {
    i128_interval_contains_body!(value, lower, upper)
}

#[cfg(verus_keep_ghost)]
verus! {

pub(crate) fn i128_interval_contains_for_verus(
    value: i128,
    lower: i128,
    upper: i128,
) -> (inside: bool)
    ensures inside == (lower <= value && value <= upper),
{
    i128_interval_contains_body!(value, lower, upper)
}

}

#[cfg(verus_keep_ghost)]
verus! {

fn retain_i64_product_for_verus(product: i128) -> (retained: Option<i128>)
    ensures
        retained == if i64::MIN as i128 <= product && product <= i64::MAX as i128 {
            Some(product)
        } else {
            None
        },
{
    retain_i64_product(product)
}

/// Compose the production widening and retention functions for every signed
/// i64 pair. This is the mathematical capacity decision used by the native
/// evaluator, independent of its caller limits and result-domain handling.
fn retain_widened_i64_product_for_verus(left: i64, right: i64) -> (retained: Option<i128>)
    ensures
        retained == if i64::MIN as int <= (left as int) * (right as int)
            && (left as int) * (right as int) <= i64::MAX as int {
            Some(((left as int) * (right as int)) as i128)
        } else {
            None
        },
{
    let product = widened_i64_product(left, right);
    assert(product as int == (left as int) * (right as int));
    retain_i64_product_for_verus(product)
}

/// Prove the production interval decision for every signed i64 product and
/// every ordered pair of i128 result endpoints.
fn widened_i64_product_interval_for_verus(
    left: i64,
    right: i64,
    lower: i128,
    upper: i128,
) -> (inside: bool)
    requires lower <= upper,
    ensures inside == (
        i64::MIN as int <= (left as int) * (right as int)
            && (left as int) * (right as int) <= i64::MAX as int
            && lower as int <= (left as int) * (right as int)
            && (left as int) * (right as int) <= upper as int
    ),
{
    let product = widened_i64_product(left, right);
    assert(product as int == (left as int) * (right as int));
    if let Some(retained) = retain_i64_product_for_verus(product) {
        assert(retained == product);
        i128_interval_contains_for_verus(retained, lower, upper)
    } else {
        false
    }
}

}

// The emitted and executed functions share the same Rust body.
#[rustfmt::skip]
macro_rules! shared_wide_product {
    (fn $name:ident($left:ident, $right:ident) $body:block) => {
        #[cfg_attr(verus_keep_ghost, verus_spec(product =>
                    ensures
                        product as int == ($left as int) * ($right as int),
                        -85070591730234615865843651857942052864int
                            <= product as int
                            <= 85070591730234615865843651857942052864int,
                ))]
        pub(crate) fn $name($left: i64, $right: i64) -> i128 {
            #[cfg(verus_keep_ghost)]
            proof! { lemma_wide_i64_product($left, $right); }
            $body
        }

        /// The same signed product as a Rust fragment for standalone generation.
        pub const WIDENED_I64_PRODUCT_SOURCE: &str =
    stringify!(fn $name($left: i64, $right: i64) -> i128 $body);
    };
}

shared_wide_product! {
    fn widened_i64_product(left, right) {
        (left as i128) * (right as i128)
    }
}
