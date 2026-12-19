// SPDX-License-Identifier: AGPL-3.0-or-later
//! Exercise public shared allocation ownership from a downstream crate.

use filament_exact::{
    Bounds, Cancel, CancelCause, Needed, PhysicalStop, Stop, StorageBox, StorageBudget,
    StorageClass, ValueLimits,
};
use ix_trace_rs::trace;

fn bounds(cancel: Cancel) -> Bounds {
    Bounds::new(
        ValueLimits {
            integer_bits: 128,
            decimal_digits: 128,
            scale_expansion: 128,
            text_input_bytes: 128,
            text_scalars: 128,
            normalized_scalars: 128,
            unit_edges: 128,
            value_occurrences: 128,
        },
        cancel,
    )
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-15", "FR-418-AC-16")]
fn public_storage_box_denies_before_allocation_and_retains_exact_fit_through_clones() {
    let bounds = bounds(Cancel::new());
    let ample = StorageBudget::new(StorageClass::Retained, 4096);
    let payload = [17_u8; 32];
    let mut admitted = None;
    let allocation = allocation_counter::measure(|| {
        admitted = Some(StorageBox::admitted(payload, &bounds, &ample).unwrap());
    });
    assert_eq!(allocation.count_total, 1);
    let bytes = ample.live();
    assert_eq!(bytes, allocation.bytes_total);
    assert!(bytes > 0);
    drop(admitted);
    assert_eq!(ample.live(), 0);

    let prefix = 23;
    let short = StorageBudget::new(StorageClass::Retained, prefix + bytes - 1);
    let existing = short.reserve(prefix).unwrap();
    let denied = allocation_counter::measure(|| {
        assert_eq!(
            StorageBox::admitted(payload, &bounds, &short).unwrap_err(),
            Stop::Physical(PhysicalStop::WorkspaceLimit {
                class: StorageClass::Retained,
                bound: prefix + bytes - 1,
                requested: Needed::Exact(prefix + bytes),
            }),
        );
    });
    assert_eq!(denied.count_total, 0);
    assert_eq!(short.live(), prefix);
    drop(existing);
    assert_eq!(short.live(), 0);

    let exact = StorageBudget::new(StorageClass::Retained, prefix + bytes);
    let existing = exact.reserve(prefix).unwrap();
    let cancelled = bounds.cancel();
    cancelled.cancel(CancelCause::Deadline);
    let denied = allocation_counter::measure(|| {
        assert_eq!(
            StorageBox::admitted(payload, &bounds, &exact).unwrap_err(),
            Stop::Cancelled {
                cause: CancelCause::Deadline,
            },
        );
    });
    assert_eq!(denied.count_total, 0);
    assert_eq!(exact.live(), prefix);

    let live_bounds = self::bounds(Cancel::new());
    let value = StorageBox::admitted(payload, &live_bounds, &exact).unwrap();
    assert_eq!(value.as_ref(), &payload);
    assert_eq!(exact.live(), prefix + bytes);
    let mut clone = None;
    let allocation = allocation_counter::measure(|| clone = Some(value.clone()));
    assert_eq!(allocation.count_total, 0);
    drop(value);
    assert_eq!(clone.as_ref().unwrap().as_ref(), &payload);
    assert_eq!(exact.live(), prefix + bytes);
    drop(clone);
    assert_eq!(exact.live(), prefix);
    drop(existing);
    assert_eq!(exact.live(), 0);
}

#[test]
#[trace("FR-418-AC-15", "FR-418-AC-16")]
fn nested_owner_moves_without_double_reservation_or_early_release() {
    let bounds = bounds(Cancel::new());
    let storage = StorageBudget::new(StorageClass::Retained, 4096);
    let inner = StorageBox::admitted([32_u8; 64], &bounds, &storage).unwrap();
    let inner_bytes = storage.live();
    let mut outer = None;
    let allocation = allocation_counter::measure(|| {
        outer = Some(StorageBox::admitted(inner, &bounds, &storage).unwrap());
    });
    assert_eq!(allocation.count_total, 1);
    assert_eq!(storage.live(), inner_bytes + allocation.bytes_total);

    let outer = outer.unwrap();
    let clone = outer.clone();
    drop(outer);
    assert_eq!(clone.as_ref().as_ref(), &[32_u8; 64]);
    assert_eq!(storage.live(), inner_bytes + allocation.bytes_total);
    drop(clone);
    assert_eq!(storage.live(), 0);
}
