//! Bulk multiply capacity and compute grants at exact and one-short limits,
//! observed through the exported accounting-v2 interface only.

use filament_exact::accounting_v2::{
    AdmissionResult, BulkPhase, EventDescriptor, EventKind, EventLocus, PreflightStop,
    SelectedAccount,
};
use filament_exact::{
    evaluate_integer_multiply_v2, Cancel, CancelCause, Integer, IntegerV2Error, LimitKind,
    Location, NodeKey, Origin, PathSegment, Role, ScalarLimits,
};
use ix_trace_rs::trace;

fn location() -> Location {
    Location::new(
        NodeKey::new(
            "bulk-capacity",
            vec![PathSegment::Text("expression".into())],
            1,
        )
        .expect("valid node key"),
        Origin::new(Role::from("expression"), 0),
    )
}

fn account(work: u64) -> SelectedAccount {
    let limits = ScalarLimits {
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
    };
    SelectedAccount::new(
        limits,
        EventDescriptor {
            kind: EventKind::Span,
            stream_ordinal: 0,
            phase_block: None,
            locus: EventLocus::Checked(location()),
        },
    )
    .expect("valid first pending descriptor")
}

/// `2^(32 * limbs - 1)`: exactly `limbs` canonical u32 digits.
fn limb_sized(limbs: u64) -> Integer {
    Integer::from(2_i64).pow(&Integer::from(32 * limbs - 1))
}

/// Block counts of the QSL-4874 multiply schedule for `n` by `m` limbs.
struct Schedule {
    capacity: u64,
    init: u64,
    cross: u64,
    finish: u64,
}

impl Schedule {
    fn new(n: u64, m: u64) -> Self {
        let a = n + m + 1;
        Self {
            capacity: (a * 4).div_ceil(512),
            init: a.div_ceil(256),
            cross: (n * m).div_ceil(256),
            finish: a.div_ceil(256),
        }
    }

    fn total(&self) -> u64 {
        1 + self.capacity + self.init + self.cross + self.finish
    }

    /// Kind and phase block of the grant that takes ordinal `index`.
    fn event(&self, index: u64) -> (EventKind, Option<u64>) {
        let mut rest = index;
        if rest == 0 {
            return (EventKind::Span, None);
        }
        rest -= 1;
        for (count, phase) in [
            (self.capacity, None),
            (self.init, Some(BulkPhase::MultiplyInitialization)),
            (self.cross, Some(BulkPhase::MultiplyCrossProduct)),
            (self.finish, Some(BulkPhase::MultiplyFinish)),
        ] {
            if rest < count {
                let kind = match phase {
                    Some(phase) => EventKind::BulkCompute(phase),
                    None => EventKind::BulkCapacity(BulkPhase::MultiplyCapacity),
                };
                return (kind, Some(rest));
            }
            rest -= count;
        }
        panic!("ordinal {index} is past the schedule");
    }
}

fn assert_one_short(left: &Integer, right: &Integer, schedule: &Schedule, limit: u64) {
    let mut account = account(limit);
    let mut cursor = account.cursor();
    let failure = evaluate_integer_multiply_v2(left, right, &mut cursor, &location())
        .expect_err("a grant below the schedule total cannot yield a value");
    let IntegerV2Error::Admission(AdmissionResult::Denied(denial)) = failure else {
        panic!("limit {limit} must end in a logical denial");
    };
    let (kind, block) = schedule.event(limit);
    assert_eq!(denial.event.kind, kind, "limit {limit}");
    assert_eq!(denial.event.phase_block, block, "limit {limit}");
    assert_eq!(denial.event.stream_ordinal, limit, "limit {limit}");
    assert_eq!(denial.denied.consumed, limit, "limit {limit}");
    assert_eq!(denial.denied.limit, limit, "limit {limit}");
    assert_eq!(denial.denied.next, 1, "limit {limit}");
    assert_eq!(
        cursor.snapshot().consumed(LimitKind::WorkUnits),
        Some(limit)
    );
    assert_eq!(cursor.pending(), &denial.event, "limit {limit}");
}

#[test]
#[trace("FR-371-AC-1")]
fn multiply_13_by_16_limbs_costs_5_work_units_and_every_shorter_grant_denies_its_event() {
    let (left, right) = (limb_sized(13), limb_sized(16));
    let schedule = Schedule::new(13, 16);
    assert_eq!(schedule.total(), 5);

    let mut exact = account(5);
    let mut cursor = exact.cursor();
    let product = evaluate_integer_multiply_v2(&left, &right, &mut cursor, &location())
        .expect("5 W admit the whole product");
    assert_eq!(
        product,
        Integer::from(2_i64).pow(&Integer::from(32_u64 * 29 - 2))
    );
    assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(5));

    for limit in 0..5 {
        assert_one_short(&left, &right, &schedule, limit);
    }
}

#[test]
#[trace("FR-371-AC-1")]
fn multiply_1000_by_1000_limbs_denies_the_first_event_of_every_phase_when_short() {
    let (left, right) = (limb_sized(1000), limb_sized(1000));
    let schedule = Schedule::new(1000, 1000);
    assert_eq!(
        (
            schedule.capacity,
            schedule.init,
            schedule.cross,
            schedule.finish
        ),
        (16, 8, 3907, 8)
    );
    assert_eq!(schedule.total(), 3940);

    // Each phase's first and last ordinal, and the final grant.
    let capacity_end = 1 + 16;
    let init_end = capacity_end + 8;
    let cross_end = init_end + 3907;
    for limit in [
        0,
        1,
        capacity_end - 1,
        capacity_end,
        init_end - 1,
        init_end,
        cross_end - 1,
        cross_end,
        3939,
    ] {
        assert_one_short(&left, &right, &schedule, limit);
    }
}

#[test]
#[trace("FR-371-AC-1")]
fn multiply_1000_by_1000_limbs_denies_after_exact_grant_leaves_no_partial_spend() {
    // 3,939 is the last denied grant; 3,940 is exact. Retrying at exact
    // confirms the denial did not depend on state left by the failed run.
    let (left, right) = (limb_sized(1000), limb_sized(1000));
    let mut short = account(3939);
    let mut cursor = short.cursor();
    assert!(evaluate_integer_multiply_v2(&left, &right, &mut cursor, &location()).is_err());

    let mut exact = account(3940);
    let mut cursor = exact.cursor();
    let product = evaluate_integer_multiply_v2(&left, &right, &mut cursor, &location())
        .expect("3,940 W admit the whole product");
    assert_eq!(
        product,
        Integer::from(2_i64).pow(&Integer::from(32_u64 * 2000 - 2))
    );
    assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(3940));
}

#[test]
#[trace("FR-371-AC-1")]
fn multiply_selects_bulk_only_when_the_envelope_exceeds_256_updates() {
    // 15 by 13 limbs: envelope 2 * 29 + 195 = 253 updates and 116 bytes, so
    // the ordinary treatment pays one span grant.
    let (left, right) = (limb_sized(15), limb_sized(13));
    let mut ordinary = account(1);
    let mut cursor = ordinary.cursor();
    evaluate_integer_multiply_v2(&left, &right, &mut cursor, &location())
        .expect("ordinary multiply takes one span grant");
    assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(1));

    // 15 by 14 limbs: envelope 2 * 30 + 210 = 270 updates selects bulk.
    let (left, right) = (limb_sized(15), limb_sized(14));
    let schedule = Schedule::new(15, 14);
    assert_eq!(schedule.total(), 5);
    let mut bulk = account(5);
    let mut cursor = bulk.cursor();
    evaluate_integer_multiply_v2(&left, &right, &mut cursor, &location())
        .expect("bulk multiply takes the five-grant schedule");
    assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(5));
    assert_one_short(&left, &right, &schedule, 4);
}

#[test]
#[trace("FR-371-AC-1")]
fn multiply_cancelled_before_the_first_grant_reports_the_first_pending_event() {
    let cancel = Cancel::new();
    cancel.cancel(CancelCause::Requested);
    let (left, right) = (limb_sized(13), limb_sized(16));
    let mut account = account(5).with_cancel(cancel);
    let mut cursor = account.cursor();
    let failure = evaluate_integer_multiply_v2(&left, &right, &mut cursor, &location())
        .expect_err("a cancelled handle yields no value");
    assert!(matches!(
        failure,
        IntegerV2Error::Preflight(PreflightStop::Cancelled(_))
            | IntegerV2Error::CancellationObserved
    ));
    assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));
    assert_eq!(cursor.pending().kind, EventKind::Span);
    assert_eq!(cursor.pending().stream_ordinal, 0);
}
