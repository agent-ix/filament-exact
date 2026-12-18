// SPDX-License-Identifier: AGPL-3.0-or-later
//! The one bulk rule of the cursor-funded seams.
//!
//! An operation's size-derived reference envelope is `updates` primitive
//! updates over `bytes` of additional evaluation-owned capacity. The envelope
//! is bulk when it exceeds 256 updates or 512 bytes; both thresholds are
//! inclusive for the ordinary treatment. A bulk envelope is charged one W per
//! started 512 bytes of its full capacity and one W per started block of 256
//! updates; an ordinary envelope is charged none.
//!
//! The byte bound decides alone only where the capacity is smaller than the
//! update count: a copy (`4 * limbs` bytes for `limbs` updates) is ordinary at
//! exactly 512 bytes and bulk at 516. For the digit census, the multiply, the
//! linear arithmetic and the power pair, every envelope of 512 bytes already
//! exceeds 256 updates, so their byte bound never changes a schedule.

/// Updates one compute block grants.
pub(crate) const COMPUTE_BLOCK_UPDATES: u64 = 256;
/// Bytes one capacity block grants.
pub(crate) const CAPACITY_BLOCK_BYTES: u64 = 512;

/// Whether an envelope of `updates` over `bytes` is bulk.
pub(crate) const fn is_bulk(updates: u64, bytes: u64) -> bool {
    updates > COMPUTE_BLOCK_UPDATES || bytes > CAPACITY_BLOCK_BYTES
}

/// The W blocks of a stage of a schedule already decided bulk:
/// `(capacity, compute)` = `(ceil(bytes / 512), ceil(updates / 256))`.
pub(crate) const fn bulk_stage_blocks(updates: u64, bytes: u64) -> (u64, u64) {
    (
        bytes.div_ceil(CAPACITY_BLOCK_BYTES),
        updates.div_ceil(COMPUTE_BLOCK_UPDATES),
    )
}

/// The W blocks of an envelope: `(capacity, compute)`, both zero when the
/// envelope is ordinary and [`bulk_stage_blocks`] when it is bulk.
pub(crate) const fn blocks(updates: u64, bytes: u64) -> (u64, u64) {
    if is_bulk(updates, bytes) {
        bulk_stage_blocks(updates, bytes)
    } else {
        (0, 0)
    }
}
