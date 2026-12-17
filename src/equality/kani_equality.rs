// SPDX-License-Identifier: AGPL-3.0-or-later
//! Only for agreement proofs on already admitted operands of a fixed type.
//! The general evaluator computes equality while planning. These entries
//! select its leaf and fold decisions, without claiming resource admission,
//! declaration identity, normalization or structural traversal.
use super::*;

/// Ordinary and membership equality use this same integer leaf.
pub fn integer(left: &Integer, right: &Integer) -> bool {
    permitting(|funding| integer_equal(left, right, funding))
}

/// UUIDs have exactly 16 network-order octets.
pub fn uuid(left: [u8; 16], right: [u8; 16]) -> bool {
    uuid_equal(
        &crate::Uuid::from_proof_octets(left),
        &crate::Uuid::from_proof_octets(right),
    )
}

/// Both operands must already be retained text of the same profile.
pub fn text(left: &str, right: &str) -> bool {
    permitting(|funding| retained_text_equal(left, right, funding))
}

/// Same declaration and slot shape. Supply the already proved equality
/// result for the next field. Every field must still be visited.
pub fn record_step(equal_so_far: bool, next_equal: bool) -> bool {
    fold_equal(equal_so_far, next_equal)
}

#[kani::proof]
fn integer_leaf() {
    let a: i64 = kani::any();
    let b: i64 = kani::any();
    let result = integer(&Integer::from(a), &Integer::from(b));
    assert!(result == (a == b));
    kani::cover!(result);
    kani::cover!(!result);
}

#[kani::proof]
fn uuid_leaf() {
    let a: [u8; 16] = kani::any();
    let b: [u8; 16] = kani::any();
    let result = uuid(a, b);
    assert!(result == (u128::from_be_bytes(a) == u128::from_be_bytes(b)));
    kani::cover!(result);
    kani::cover!(!result);
}

#[kani::proof]
fn text_scalar() {
    let a: char = kani::any();
    let b: char = kani::any();
    let result = text(a.encode_utf8(&mut [0; 4]), b.encode_utf8(&mut [0; 4]));
    assert!(result == (a == b));
    kani::cover!(result);
    kani::cover!(!result);
}

#[kani::proof]
fn field_step() {
    let prefix: bool = kani::any();
    let field: bool = kani::any();
    let result = record_step(prefix, field);
    assert!(result == (prefix && field));
    kani::cover!(result);
    kani::cover!(!prefix && field);
    kani::cover!(prefix && !field);
}
