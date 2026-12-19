//! Bulk multiply capacity and compute grants at exact and one-short limits,
//! observed through the exported accounting-v2 interface only.

use filament_exact::accounting_v2::{
    AdmissionResult, BulkPhase, EventDescriptor, EventKind, EventLocus, PreflightStop,
    SelectedAccount,
};
use filament_exact::{
    evaluate_integer_arithmetic_v2, Cancel, CancelCause, Integer, IntegerArithmetic,
    IntegerV2Error, LimitKind, Location, NodeKey, Origin, PathSegment, Role, ScalarLimits,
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

/// Block counts of the QSL-4874 multiply schedule for `n` by `m` limbs.
struct Schedule {
    capacity: u64,
    init: u64,
    cross: u64,
    finish: u64,
    bulk: bool,
}

impl Schedule {
    fn new(n: u64, m: u64) -> Self {
        let a = n + m + 1;
        let updates = 2 * a + n * m;
        let bytes = a * 4;
        let bulk = updates > 256 || bytes > 512;
        Self {
            capacity: if bulk { (a * 4).div_ceil(512) } else { 0 },
            init: a.div_ceil(256),
            cross: (n * m).div_ceil(256),
            finish: a.div_ceil(256),
            bulk,
        }
    }

    fn total(&self) -> u64 {
        if self.bulk {
            self.capacity + self.init + self.cross + self.finish
        } else {
            0
        }
    }

    /// Kind and phase block of the grant that takes ordinal `index`.
    fn event(&self, index: u64) -> (EventKind, Option<u64>) {
        let mut rest = index;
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

fn evaluate_integer_multiply_v2(
    left: &Integer,
    right: &Integer,
    cursor: &mut filament_exact::accounting_v2::Cursor<'_>,
    location: &Location,
) -> Result<Integer, IntegerV2Error> {
    let schedule = Schedule::new(
        left.magnitude_bits().div_ceil(32),
        right.magnitude_bits().div_ceil(32),
    );
    let grants = if schedule.bulk {
        schedule.total() + 1
    } else {
        1
    };
    let next_pending = EventDescriptor {
        kind: EventKind::Span,
        stream_ordinal: cursor.pending().stream_ordinal + grants,
        phase_block: None,
        locus: EventLocus::Settlement(location.clone()),
    };
    evaluate_integer_arithmetic_v2(
        IntegerArithmetic::Multiply(left, right),
        None,
        cursor,
        next_pending,
    )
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
fn multiply_13_by_16_limbs_pays_bulk_then_one_retention_and_short_grants_deny() {
    let (left, right) = (limb_sized(13), limb_sized(16));
    let schedule = Schedule::new(13, 16);
    assert_eq!(schedule.total(), 4);

    let mut exact = account(4);
    let mut cursor = exact.cursor();
    let product = evaluate_integer_multiply_v2(&left, &right, &mut cursor, &location())
        .expect("four bulk W plus one retention admit the product");
    assert_eq!(
        product,
        Integer::from(2_i64).pow(&Integer::from(32_u64 * 29 - 2))
    );
    assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(4));
    assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(1));

    for limit in 0..4 {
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
    assert_eq!(schedule.total(), 3939);

    // Each phase's first and last ordinal, and the final grant.
    let capacity_end = 16;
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
        3938,
    ] {
        assert_one_short(&left, &right, &schedule, limit);
    }
}

#[test]
#[trace("FR-371-AC-1")]
fn multiply_1000_by_1000_limbs_denies_after_exact_grant_leaves_no_partial_spend() {
    // 3,938 is the last denied grant; 3,939 is exact. Retrying at exact
    // confirms the denial did not depend on state left by the failed run.
    let (left, right) = (limb_sized(1000), limb_sized(1000));
    let mut short = account(3938);
    let mut cursor = short.cursor();
    assert!(evaluate_integer_multiply_v2(&left, &right, &mut cursor, &location()).is_err());

    let mut exact = account(3939);
    let mut cursor = exact.cursor();
    let product = evaluate_integer_multiply_v2(&left, &right, &mut cursor, &location())
        .expect("3,939 bulk W plus retention admit the product");
    assert_eq!(
        product,
        Integer::from(2_i64).pow(&Integer::from(32_u64 * 2000 - 2))
    );
    assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(3939));
}

#[test]
#[trace("FR-371-AC-1")]
fn multiply_selects_bulk_only_when_the_envelope_exceeds_256_updates() {
    // 15 by 13 limbs: envelope 2 * 29 + 195 = 253 updates and 116 bytes, so
    // the ordinary treatment pays no routine work.
    let (left, right) = (limb_sized(15), limb_sized(13));
    let mut ordinary = account(0);
    let mut cursor = ordinary.cursor();
    evaluate_integer_multiply_v2(&left, &right, &mut cursor, &location())
        .expect("ordinary multiply is admitted with size and retention");
    assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));

    // 15 by 14 limbs: envelope 2 * 30 + 210 = 270 updates selects bulk.
    let (left, right) = (limb_sized(15), limb_sized(14));
    let schedule = Schedule::new(15, 14);
    assert_eq!(schedule.total(), 4);
    let mut bulk = account(4);
    let mut cursor = bulk.cursor();
    evaluate_integer_multiply_v2(&left, &right, &mut cursor, &location())
        .expect("bulk multiply takes the four-phase schedule");
    assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(4));
    assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(1));
    assert_one_short(&left, &right, &schedule, 3);
}

#[test]
#[trace("FR-371-AC-1")]
fn multiply_cancelled_before_the_first_grant_reports_the_first_pending_event() {
    let cancel = Cancel::new();
    cancel.cancel(CancelCause::Requested);
    let (left, right) = (limb_sized(13), limb_sized(16));
    let mut account = account(4).with_cancel(cancel);
    let mut cursor = account.cursor();
    let failure = evaluate_integer_multiply_v2(&left, &right, &mut cursor, &location())
        .expect_err("a cancelled handle yields no value");
    assert!(matches!(
        failure,
        IntegerV2Error::Preflight(PreflightStop::Cancelled(_))
            | IntegerV2Error::CancellationObserved
    ));
    assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));
    assert_eq!(cursor.pending().kind, EventKind::BulkCapacity(BulkPhase::MultiplyCapacity));
    assert_eq!(cursor.pending().stream_ordinal, 0);
}
