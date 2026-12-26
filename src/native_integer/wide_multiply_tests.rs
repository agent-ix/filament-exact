// SPDX-License-Identifier: AGPL-3.0-or-later
use super::*;
use crate::{
    evaluate_integer_arithmetic, Cancel, CancelCause, IntegerArithmetic, Needed, PhysicalStop,
    SemanticStop, StorageBudget, StorageClass, ValueLimits,
};
use ix_trace_rs::trace;

fn bounds(integer_bits: u64) -> Bounds {
    Bounds::new(
        ValueLimits {
            integer_bits,
            decimal_digits: u64::MAX,
            scale_expansion: u64::MAX,
            text_input_bytes: u64::MAX,
            text_scalars: u64::MAX,
            normalized_scalars: u64::MAX,
            unit_edges: u64::MAX,
            value_occurrences: 1,
        },
        Cancel::new(),
    )
}

fn multiply(
    left: i64,
    right: i64,
    interval: NativeIntegerInterval,
    bounds: &Bounds,
    storage: &StorageBudget,
) -> [Outcome<NativeInteger>; 2] {
    let native = evaluate_native_integer_multiply_i64(
        NativeInteger::new(i128::from(left)),
        NativeInteger::new(i128::from(right)),
        Some(interval),
        bounds,
        storage,
    )
    .unwrap();
    let general = evaluate_integer_arithmetic(
        IntegerArithmetic::Multiply(&Integer::from(left), &Integer::from(right)),
        Some(&interval.to_integer_interval()),
        bounds,
        storage,
    );
    let general = match general {
        Outcome::Completed(value) => {
            Outcome::Completed(NativeInteger::new(value.native().unwrap()))
        }
        Outcome::Stopped(stop) => Outcome::Stopped(stop),
    };
    [native, general]
}

#[test]
#[trace("FR-397-AC-9", "FR-418-AC-9")]
fn signed_i64_product_checks_both_exact_endpoints_and_refusal_storage() {
    let bounds = bounds(128);
    let storage = || StorageBudget::new(StorageClass::Workspace, 1 << 20);
    for interval in [
        NativeIntegerInterval::new(i128::MIN, 9).unwrap(),
        NativeIntegerInterval::new(9, i128::MAX).unwrap(),
    ] {
        assert_eq!(
            multiply(3, 3, interval, &bounds, &storage()),
            [
                Outcome::Completed(NativeInteger::new(9)),
                Outcome::Completed(NativeInteger::new(9))
            ]
        );
    }

    for interval in [
        NativeIntegerInterval::new(i128::MIN, 8).unwrap(),
        NativeIntegerInterval::new(10, i128::MAX).unwrap(),
    ] {
        let storage = storage();
        for outcome in multiply(3, 3, interval, &bounds, &storage) {
            let Outcome::Stopped(Stop::Semantic(SemanticStop::Refused(
                Refusal::IntegerOutOfDomain { target },
            ))) = outcome
            else {
                panic!("expected an exact interval refusal, got {outcome:?}");
            };
            assert_eq!(
                NativeIntegerInterval::try_from(target.as_ref()),
                Ok(interval)
            );
        }
        assert_eq!(storage.live(), 0);
    }

    let storage = StorageBudget::new(StorageClass::Workspace, 0);
    let interval = NativeIntegerInterval::new(i128::MIN, 8).unwrap();
    for outcome in multiply(3, 3, interval, &bounds, &storage) {
        assert!(matches!(
            outcome,
            Outcome::Stopped(Stop::Physical(PhysicalStop::WorkspaceLimit {
                class: StorageClass::Workspace,
                bound: 0,
                requested: Needed::Exact(needed),
            })) if needed > 0
        ));
    }
    assert_eq!(storage.live(), 0);
}

#[test]
#[trace("FR-397-AC-9", "FR-418-AC-9")]
fn signed_i64_product_keeps_capacity_size_and_cancellation_precedence() {
    let interval = NativeIntegerInterval::new(10, i128::MAX).unwrap();
    let storage = StorageBudget::new(StorageClass::Workspace, 0);
    for outcome in multiply(3, 3, interval, &bounds(3), &storage) {
        assert!(matches!(
            outcome,
            Outcome::Stopped(Stop::ValueLimit {
                limit: LimitKind::IntegerBits,
                bound: 3,
                needed: Needed::Exact(4),
            })
        ));
    }

    let cancelled = bounds(128);
    cancelled.cancel().cancel(CancelCause::Requested);
    for outcome in multiply(3, 3, interval, &cancelled, &storage) {
        assert_eq!(
            outcome,
            Outcome::Stopped(Stop::Cancelled {
                cause: CancelCause::Requested
            })
        );
    }
    assert!(matches!(
        evaluate_native_integer_multiply_i64(
            NativeInteger::new(i128::from(i64::MIN)),
            NativeInteger::new(-1),
            Some(interval),
            &cancelled,
            &storage,
        ),
        Err(NativeIntegerAdmissionError::CapacityExceeded {
            operation: NativeIntegerOperationKind::Multiply,
        })
    ));
    assert_eq!(storage.live(), 0);
}

#[test]
#[trace("FR-397-AC-9")]
fn signed_i64_production_entries_pass_the_original_operands_and_retain_the_product() {
    let bounds = bounds(128);
    let storage = StorageBudget::new(StorageClass::Workspace, 1 << 20);
    let interval = NativeIntegerInterval::new(-35, -35).unwrap();
    for outcome in multiply(-7, 5, interval, &bounds, &storage) {
        assert_eq!(outcome, Outcome::Completed(NativeInteger::new(-35)));
    }
}
