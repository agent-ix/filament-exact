// SPDX-License-Identifier: AGPL-3.0-or-later
//! The signed product and its native result range.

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

#[cfg(verus_keep_ghost)]
verus! {

proof fn lemma_retain_i64_product_exact_capacity(product: i128)
    ensures
        retain_i64_product(product)
            == if i64::MIN as i128 <= product && product <= i64::MAX as i128 {
                Some(product)
            } else {
                None
            },
{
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
