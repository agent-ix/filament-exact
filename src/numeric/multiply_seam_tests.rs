//! Physical chunk width and allocation failure against the logical multiply
//! schedule, through the private seams of the v2 multiply.

use ix_trace_rs::trace;

use super::*;
use crate::accounting::ScalarLimits;
use crate::accounting_v2::SelectedAccount;
use crate::location::{Origin, Role};
use crate::node::{NodeKey, PathSegment};
use crate::{Cancel, CancelCause};

fn location() -> Location {
    Location::new(
        NodeKey::new("seam", vec![PathSegment::Text("expression".into())], 1)
            .expect("valid node key"),
        Origin::new(Role::from("expression"), 0),
    )
}

fn account(work: u64) -> SelectedAccount {
    SelectedAccount::new(
        ScalarLimits {
            integer_bits: u64::MAX,
            decimal_digits: u64::MAX,
            scale_expansion: u64::MAX,
            text_input_bytes: u64::MAX,
            text_scalars: u64::MAX,
            normalized_scalars: u64::MAX,
            unit_edges: u64::MAX,
            value_occurrences: u64::MAX,
            work_units: work,
            result_units: u64::MAX,
            projection_bytes: u64::MAX,
        },
        EventDescriptor {
            kind: EventKind::BulkCapacity(BulkPhase::MultiplyCapacity),
            stream_ordinal: 0,
            phase_block: Some(0),
            locus: EventLocus::Checked(location()),
        },
    )
    .expect("valid first pending descriptor")
}

/// `2^(32 * limbs - 1)`: exactly `limbs` canonical u32 digits.
fn limb_sized(limbs: u64) -> Integer {
    Integer::from(2_i64).pow(&Integer::from(32 * limbs - 1))
}

fn real_allocation(digits: usize) -> Result<Vec<u32>, ()> {
    let mut output = Vec::new();
    output.try_reserve_exact(digits).map_err(|_| ())?;
    Ok(output)
}

#[test]
#[trace("FR-371-AC-1")]
fn denied_block_does_not_depend_on_physical_chunk_width() {
    let (left, right) = (limb_sized(1000), limb_sized(1000));
    for limit in [1_u64, 2, 3, 4, 3938] {
        let mut observed = Vec::new();
        for width in [1_usize, 7, 256] {
            let mut account = account(limit);
            let mut cursor = account.cursor();
            let failure = evaluate_integer_multiply_v2_with_chunk_width(
                &left,
                &right,
                &mut cursor,
                &location(),
                width,
            )
            .expect_err("a short grant yields no value");
            let IntegerV2Error::Admission(AdmissionResult::Denied(denial)) = failure else {
                panic!("limit {limit} width {width} must end in a logical denial");
            };
            assert_eq!(
                cursor.snapshot().consumed(LimitKind::WorkUnits),
                Some(limit)
            );
            assert_eq!(cursor.pending(), &denial.event);
            observed.push((denial.event, denial.denied, cursor.snapshot()));
        }
        assert!(
            observed.windows(2).all(|pair| pair[0] == pair[1]),
            "limit {limit}: denial differs across chunk widths"
        );
    }
}

#[test]
#[trace("FR-371-AC-1")]
fn allocation_failure_at_1000_by_1000_keeps_the_capacity_prefix_and_a_fresh_cursor_succeeds() {
    let (left, right) = (limb_sized(1000), limb_sized(1000));
    let mut failed = account(3939);
    let mut cursor = failed.cursor();
    let failure = evaluate_integer_multiply_v2_with_allocator(
        &left,
        &right,
        &mut cursor,
        &location(),
        256,
        || {},
        |_| Err(()),
    )
    .expect_err("allocation failure yields no value");
    // 2,001 limbs is 8,004 bytes.
    assert!(matches!(
        failure,
        IntegerV2Error::Kernel(crate::integer::IntegerReserveError::Allocation { requested: 8004 })
    ));
    // The 16 capacity grants are paid; initialization is pending.
    assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(16));
    assert_eq!(
        cursor.pending().kind,
        EventKind::BulkCompute(BulkPhase::MultiplyInitialization)
    );
    assert_eq!(cursor.pending().phase_block, Some(0));

    let mut fresh = account(3939);
    let mut cursor = fresh.cursor();
    let product = evaluate_integer_multiply_v2_with_allocator(
        &left,
        &right,
        &mut cursor,
        &location(),
        256,
        || {},
        real_allocation,
    )
    .expect("a fresh cursor admits the same multiply");
    assert_eq!(
        product,
        Integer::from(2_i64).pow(&Integer::from(32_u64 * 2000 - 2))
    );
    assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(3939));
}

#[test]
#[trace("FR-371-AC-1")]
fn cancellation_after_capacity_grants_keeps_the_prefix_and_never_allocates() {
    let (left, right) = (limb_sized(1000), limb_sized(1000));
    let cancel = Cancel::new();
    let mut cancelled = account(3939).with_cancel(cancel.clone());
    let mut cursor = cancelled.cursor();
    let failure = evaluate_integer_multiply_v2_with_allocator(
        &left,
        &right,
        &mut cursor,
        &location(),
        256,
        || cancel.cancel(CancelCause::Requested),
        |_| panic!("allocation must not run after cancellation"),
    )
    .expect_err("cancellation yields no value");
    assert!(matches!(failure, IntegerV2Error::CancellationObserved));
    let evidence = cursor.observe_cancellation().unwrap();
    assert_eq!(evidence.paid.consumed(LimitKind::WorkUnits), Some(16));
    assert_eq!(
        evidence.pending.kind,
        EventKind::BulkCompute(BulkPhase::MultiplyInitialization)
    );

    let mut fresh = account(3939);
    let mut cursor = fresh.cursor();
    evaluate_integer_multiply_v2_with_allocator(
        &left,
        &right,
        &mut cursor,
        &location(),
        256,
        || {},
        real_allocation,
    )
        .expect("a fresh cursor admits the same multiply");
}
