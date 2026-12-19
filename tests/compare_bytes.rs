// SPDX-License-Identifier: AGPL-3.0-or-later
//! Exercise bounded byte-string comparison through the public crate API only.

use core::cmp::Ordering;

use filament_exact::{
    compare_bytes, Bounds, Cancel, CancelCause, LimitKind, Needed, Stop, StorageBudget,
    StorageClass, ValueLimits,
};
use ix_trace_rs::trace;

fn bounds_with(text_input_bytes: u64, cancel: Cancel) -> Bounds {
    Bounds::new(
        ValueLimits {
            integer_bits: 64,
            decimal_digits: 64,
            scale_expansion: 64,
            text_input_bytes,
            text_scalars: 64,
            normalized_scalars: 64,
            unit_edges: 8,
            value_occurrences: 8,
        },
        cancel,
    )
}

fn bounds(text_input_bytes: u64) -> Bounds {
    bounds_with(text_input_bytes, Cancel::new())
}

fn no_storage() -> StorageBudget {
    StorageBudget::new(StorageClass::Workspace, 0)
}

#[test]
#[trace("FR-418-AC-31")]
fn bytes_order_by_first_difference_then_length_without_storage() {
    let compare = |left: &[u8], right: &[u8]| compare_bytes(left, right, &bounds(8), &no_storage());
    assert_eq!(compare(b"abc", b"abd"), Ok(Ordering::Less));
    assert_eq!(compare(b"abd", b"abc"), Ok(Ordering::Greater));
    assert_eq!(compare(b"abc", b"abc"), Ok(Ordering::Equal));
    assert_eq!(compare(b"ab", b"abc"), Ok(Ordering::Less));
    assert_eq!(compare(b"", b""), Ok(Ordering::Equal));
}

#[test]
#[trace("FR-418-AC-31")]
fn text_input_bytes_admit_the_exact_length_and_refuse_one_over() {
    let short = b"abcd";
    let long = b"abcde";
    assert_eq!(
        compare_bytes(short, long, &bounds(5), &no_storage()),
        Ok(Ordering::Less)
    );
    assert_eq!(
        compare_bytes(short, long, &bounds(4), &no_storage()),
        Err(Stop::ValueLimit {
            limit: LimitKind::TextInputBytes,
            bound: 4,
            needed: Needed::Exact(5),
        })
    );
}

#[test]
#[trace("FR-418-AC-31")]
fn a_cancelled_handle_stops_with_its_observed_cause() {
    let cancel = Cancel::new();
    cancel.cancel(CancelCause::Deadline);
    assert_eq!(
        compare_bytes(b"abc", b"abc", &bounds_with(8, cancel), &no_storage()),
        Err(Stop::Cancelled {
            cause: CancelCause::Deadline
        })
    );
}
