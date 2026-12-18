// SPDX-License-Identifier: AGPL-3.0-or-later
//! Cursor entry points of the rational ordering and quantity family under the
//! one accounting: exact and one-short grants, large operands, ill-typed units
//! consuming nothing, and refusal before result retention.

use std::cmp::Ordering;

use filament_exact::accounting_v2::{
    AdmissionResult, EventDescriptor, EventKind, EventLocus, PreflightStop, SelectedAccount,
};
use filament_exact::{
    admit_quantity_result_v2, admit_quantity_result_v2_schedule, compare_quantity_v2,
    compare_quantity_v2_schedule, evaluate_quantity_arithmetic_v2, Cancel, CancelCause,
    ComparisonOperator, IllTypedCause, Integer, LimitKind, NodeKey, Outcome, Quantity,
    QuantityArithmetic, QuantityResultInterval, QuantityV2Error, Rational, RationalV2Error,
    Refusal, Reservation, ReservationDenied, ScalarLimits, UnitId,
};
use ix_trace_rs::trace;
use num_bigint::BigInt;
use num_traits::One;

struct Permit;

impl Reservation for Permit {
    fn reserve(&mut self, _bytes: usize) -> Result<(), ReservationDenied> {
        Ok(())
    }
}

struct CancelOnReserve(Cancel);

impl Reservation for CancelOnReserve {
    fn reserve(&mut self, _bytes: usize) -> Result<(), ReservationDenied> {
        self.0.cancel(CancelCause::Deadline);
        Ok(())
    }
}

fn locus() -> EventLocus {
    EventLocus::RoutePosition {
        route: 7,
        ordinal: 0,
    }
}

fn event(kind: EventKind, ordinal: u64, block: Option<u64>) -> EventDescriptor {
    EventDescriptor {
        kind,
        stream_ordinal: ordinal,
        phase_block: block,
        locus: locus(),
    }
}

fn after(ordinal: u64) -> EventDescriptor {
    event(EventKind::Span, ordinal, None)
}

fn limits(work: u64, results: u64) -> ScalarLimits {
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
        result_units: results,
        projection_bytes: u64::MAX,
    }
}

fn unit(byte: u8) -> UnitId {
    UnitId::declared(
        NodeKey::new(
            "test",
            vec![filament_exact::PathSegment::Text(byte.to_string())],
            0,
        )
        .expect("key"),
    )
}

fn integer(value: &BigInt) -> Integer {
    Integer::from_big(value.clone())
}

fn ratio(numerator: &BigInt, denominator: &BigInt) -> Rational {
    Rational::new(integer(numerator), integer(denominator)).expect("nonzero denominator")
}

fn small(numerator: i64, denominator: i64) -> Rational {
    ratio(&BigInt::from(numerator), &BigInt::from(denominator))
}

fn quantity(magnitude: Rational, of: u8) -> Quantity {
    Quantity::new(magnitude, unit(of))
}

fn power(bits: usize, offset: u32) -> BigInt {
    (BigInt::one() << bits) + BigInt::from(offset)
}

/// Two coprime rationals with 512-bit parts: a bulk ordering.
fn large_pair() -> (Rational, Rational) {
    (
        ratio(&power(512, 1), &power(511, 3)),
        ratio(&power(512, 5), &power(511, 9)),
    )
}

fn oracle(left: &Rational, right: &Rational) -> Ordering {
    let big = |value: &Integer| value.as_big().clone();
    let (a, b) = (big(left.numerator()), big(left.denominator()));
    let (c, d) = (big(right.numerator()), big(right.denominator()));
    (a * d).cmp(&(c * b))
}

#[test]
#[trace("FR-418-AC-2")]
fn ordinary_rational_ordering_adds_no_work_and_retains_once() {
    let (left, right) = (small(1, 2), small(1, 3));
    let schedule = left.order_v2_schedule(&right).expect("schedule");
    assert_eq!(schedule.first_event(), (EventKind::ResultRetention, None));
    assert_eq!(schedule.grants(), Some(1));

    let mut account =
        SelectedAccount::new(limits(0, 1), event(EventKind::ResultRetention, 0, None))
            .expect("account");
    let mut cursor = account.cursor();
    let ordering = left
        .compare_v2(&right, &mut cursor, after, &mut Permit)
        .expect("exact");
    assert_eq!(ordering, Ordering::Greater);
    assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));
    assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(1));
    assert_eq!(cursor.pending(), &after(1));
}

#[test]
#[trace("FR-418-AC-2")]
fn ordinary_rational_ordering_denials_leave_nothing_spent() {
    let (left, right) = (small(1, 2), small(1, 3));
    // Result retention one short.
    let mut account =
        SelectedAccount::new(limits(0, 0), event(EventKind::ResultRetention, 0, None))
            .expect("account");
    let mut cursor = account.cursor();
    assert!(matches!(
        left.compare_v2(&right, &mut cursor, after, &mut Permit),
        Err(RationalV2Error::Admission(AdmissionResult::Denied(_)))
    ));
    assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
    assert_eq!(cursor.pending().kind, EventKind::ResultRetention);

    // The cross-product size is 3 bits; two is one short.
    for (bits, granted) in [(3, true), (2, false)] {
        let mut limited = limits(0, 1);
        limited.integer_bits = bits;
        let mut account = SelectedAccount::new(limited, event(EventKind::ResultRetention, 0, None))
            .expect("account");
        let mut cursor = account.cursor();
        let result = left.compare_v2(&right, &mut cursor, after, &mut Permit);
        if granted {
            assert_eq!(result, Ok(Ordering::Greater));
        } else {
            assert!(matches!(
                result,
                Err(RationalV2Error::Preflight(PreflightStop::Denied(_)))
            ));
            assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
        }
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn large_rational_ordering_grants_exact_and_one_short() {
    let (left, right) = large_pair();
    let schedule = left.order_v2_schedule(&right).expect("schedule");
    let (kind, block) = schedule.first_event();
    assert_ne!(kind, EventKind::ResultRetention);
    assert_eq!(block, Some(0));
    // Hand-derived for 17- and 16-limb factors: 1 capacity + 1 initialization
    // + 3 cross-product + 1 finish + 1 comparison block, then the retention.
    let work = 7;
    assert_eq!(schedule.grants(), Some(work + 1));

    let mut account =
        SelectedAccount::new(limits(work, 1), event(kind, 0, block)).expect("account");
    let mut cursor = account.cursor();
    let ordering = left
        .compare_v2(&right, &mut cursor, after, &mut Permit)
        .expect("exact");
    assert_eq!(ordering, oracle(&left, &right));
    assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(work));
    assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(1));
    assert_eq!(cursor.pending(), &after(work + 1));

    let mut account =
        SelectedAccount::new(limits(work - 1, 1), event(kind, 0, block)).expect("account");
    let mut cursor = account.cursor();
    assert!(matches!(
        left.compare_v2(&right, &mut cursor, after, &mut Permit),
        Err(RationalV2Error::Admission(AdmissionResult::Denied(_)))
    ));
    assert_eq!(
        cursor.snapshot().consumed(LimitKind::WorkUnits),
        Some(work - 1)
    );
    assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
}

#[test]
#[trace("FR-418-AC-2")]
fn equivalent_fractions_negatives_and_zero_order_exactly() {
    let run = |left: &Rational, right: &Rational| {
        let schedule = left.order_v2_schedule(right).expect("schedule");
        let (kind, block) = schedule.first_event();
        let mut account = SelectedAccount::new(limits(u64::MAX, u64::MAX), event(kind, 0, block))
            .expect("account");
        let mut cursor = account.cursor();
        left.compare_v2(right, &mut cursor, after, &mut Permit)
            .expect("admitted")
    };
    let unreduced = Rational::new(Integer::from(10_i64), Integer::from(12_i64)).expect("nonzero");
    assert_eq!(run(&unreduced, &small(5, 6)), Ordering::Equal);
    assert_eq!(run(&small(-1, 2), &small(1, 3)), Ordering::Less);
    assert_eq!(run(&small(-1, 2), &small(-1, 3)), Ordering::Less);
    assert_eq!(
        run(&Rational::from_integer(Integer::zero()), &small(-1, 3)),
        Ordering::Greater
    );
    let (left, right) = large_pair();
    assert_eq!(run(&left, &left), Ordering::Equal);
    assert_eq!(run(&left, &right), oracle(&left, &right));
}

#[test]
#[trace("FR-418-AC-2")]
fn large_rational_ordering_observes_cancellation_before_retention() {
    let (left, right) = large_pair();
    let schedule = left.order_v2_schedule(&right).expect("schedule");
    let (kind, block) = schedule.first_event();
    let cancel = Cancel::new();
    let mut account = SelectedAccount::new(limits(u64::MAX, u64::MAX), event(kind, 0, block))
        .expect("account")
        .with_cancel(cancel.clone());
    let mut cursor = account.cursor();
    assert_eq!(
        left.compare_v2(&right, &mut cursor, after, &mut CancelOnReserve(cancel)),
        Err(RationalV2Error::CancellationObserved)
    );
    assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn quantity_compare_applies_the_operator_and_consumes_nothing_across_units() {
    let (left, right) = (quantity(small(1, 2), 1), quantity(small(1, 3), 1));
    let schedule = compare_quantity_v2_schedule(&left, &right).expect("schedule");
    let (kind, block) = schedule.first_event();
    let mut account = SelectedAccount::new(limits(0, 1), event(kind, 0, block)).expect("account");
    let mut cursor = account.cursor();
    assert_eq!(
        compare_quantity_v2(
            ComparisonOperator::Greater,
            &left,
            &right,
            &mut cursor,
            after,
            &mut Permit
        ),
        Ok(true)
    );

    let foreign = quantity(small(1, 3), 2);
    assert!(matches!(
        compare_quantity_v2_schedule(&left, &foreign),
        Err(QuantityV2Error::IllTyped(ill)) if ill.cause == IllTypedCause::DistinctUnits
    ));
    let mut account = SelectedAccount::new(limits(0, 0), event(kind, 0, block)).expect("account");
    let mut cursor = account.cursor();
    assert!(matches!(
        compare_quantity_v2(
            ComparisonOperator::Equal,
            &left,
            &foreign,
            &mut cursor,
            after,
            &mut Permit
        ),
        Err(QuantityV2Error::IllTyped(_))
    ));
    assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
    assert_eq!(cursor.pending(), &event(kind, 0, block));
}

#[test]
#[trace("FR-418-AC-2")]
fn large_quantity_compare_grants_exact_and_one_short() {
    let (a, b) = large_pair();
    let (left, right) = (quantity(a, 1), quantity(b, 1));
    let schedule = compare_quantity_v2_schedule(&left, &right).expect("schedule");
    let (kind, block) = schedule.first_event();
    let work = 7;
    assert_eq!(schedule.grants(), Some(work + 1));
    let expected = oracle(left.magnitude(), right.magnitude()) == Ordering::Less;
    let run = |work: u64| {
        let mut account =
            SelectedAccount::new(limits(work, 1), event(kind, 0, block)).expect("account");
        let mut cursor = account.cursor();
        let result = compare_quantity_v2(
            ComparisonOperator::Less,
            &left,
            &right,
            &mut cursor,
            after,
            &mut Permit,
        );
        (result, cursor.snapshot().consumed(LimitKind::WorkUnits))
    };
    assert_eq!(run(work), (Ok(expected), Some(work)));
    let (short, consumed) = run(work - 1);
    assert!(matches!(
        short,
        Err(QuantityV2Error::Order(RationalV2Error::Admission(
            AdmissionResult::Denied(_)
        )))
    ));
    assert_eq!(consumed, Some(work - 1));
}

#[test]
#[trace("FR-418-AC-2")]
fn quantity_arithmetic_retains_one_result_unit_and_the_exact_value() {
    let (left, right) = (quantity(small(1, 2), 1), quantity(small(1, 3), 1));
    let b = left
        .magnitude()
        .max_part_bits()
        .max(right.magnitude().max_part_bits());
    let n = b.div_ceil(32).max(1);
    let a = 2 * n + 1;
    let add_limbs = (2 * b).div_ceil(32).max(1);
    let gcd_bits = 2 * b + 1;
    let compute = 3 * (a.div_ceil(256) * 2 + (n * n).div_ceil(256))
        + (5 * add_limbs + 6).div_ceil(256)
        + Rational::v2_gcd_work_units(gcd_bits).expect("bounded");
    let capacity = 3 * (4 * a)
        + 4 * (add_limbs + 1)
        + Rational::v2_gcd_capacity_bytes(gcd_bits).expect("bounded");
    let work = capacity.div_ceil(512) + compute;
    let entry = event(
        EventKind::BulkCapacity(filament_exact::accounting_v2::BulkPhase::RationalCapacity),
        0,
        Some(0),
    );

    let run = |work: u64, results: u64, operation: QuantityArithmetic<'_>| {
        let mut account =
            SelectedAccount::new(limits(work, results), entry.clone()).expect("account");
        let mut cursor = account.cursor();
        let outcome = evaluate_quantity_arithmetic_v2(operation, &mut cursor, after, &mut Permit);
        (
            outcome,
            cursor.snapshot().consumed(LimitKind::WorkUnits),
            cursor.snapshot().consumed(LimitKind::ResultUnits),
        )
    };
    let (outcome, spent_work, spent_results) = run(work, 1, QuantityArithmetic::Add(&left, &right));
    let Ok(Outcome::Completed(sum)) = outcome else {
        panic!("expected a completed quantity");
    };
    assert_eq!(sum, quantity(small(5, 6), 1));
    assert_eq!((spent_work, spent_results), (Some(work), Some(1)));

    // The one retention is the only result unit; none left is denied after
    // the work stays paid.
    let (outcome, spent_work, spent_results) = run(work, 0, QuantityArithmetic::Add(&left, &right));
    assert!(matches!(
        outcome,
        Err(QuantityV2Error::Arithmetic(_)) | Err(QuantityV2Error::Order(_))
    ));
    assert_eq!((spent_work, spent_results), (Some(work), Some(0)));

    let (outcome, spent_work, spent_results) =
        run(work - 1, 1, QuantityArithmetic::Subtract(&left, &right));
    assert!(outcome.is_err());
    assert_eq!((spent_work, spent_results), (Some(work - 1), Some(0)));

    let foreign = quantity(small(1, 3), 2);
    let (outcome, spent_work, spent_results) = run(0, 0, QuantityArithmetic::Add(&left, &foreign));
    assert!(matches!(outcome, Err(QuantityV2Error::IllTyped(_))));
    assert_eq!((spent_work, spent_results), (Some(0), Some(0)));
}

#[test]
#[trace("FR-418-AC-2")]
fn quantity_arithmetic_minimum_size_has_no_ordinary_schedule() {
    let magnitude = small(1, 1);
    let left = quantity(magnitude.clone(), 1);
    let right = quantity(magnitude, 1);
    let entry = event(
        EventKind::BulkCapacity(filament_exact::accounting_v2::BulkPhase::RationalCapacity),
        0,
        Some(0),
    );
    let mut account = SelectedAccount::new(limits(27, 1), entry).expect("account");
    let mut cursor = account.cursor();
    let result = evaluate_quantity_arithmetic_v2(
        QuantityArithmetic::Add(&left, &right),
        &mut cursor,
        after,
        &mut Permit,
    )
    .expect("minimum-size quantity still admits its GCD bulk envelope");
    assert_eq!(result, Outcome::Completed(quantity(small(2, 1), 1)));
    assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(27));
    assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(1));
}

#[test]
#[trace("FR-418-AC-2")]
fn quantity_arithmetic_denies_the_last_gcd_block_before_kernel_result() {
    let (left, right) = (quantity(small(1, 2), 1), quantity(small(1, 3), 1));
    let entry = event(
        EventKind::BulkCapacity(filament_exact::accounting_v2::BulkPhase::RationalCapacity),
        0,
        Some(0),
    );
    let mut account = SelectedAccount::new(limits(64, 1), entry).expect("account");
    let mut cursor = account.cursor();
    let failure = evaluate_quantity_arithmetic_v2(
        QuantityArithmetic::Add(&left, &right),
        &mut cursor,
        after,
        &mut Permit,
    )
    .expect_err("one short of the aggregate schedule stops before arithmetic");
    let QuantityV2Error::Arithmetic(filament_exact::RationalArithmeticV2Error::Normalization(
        RationalV2Error::Admission(AdmissionResult::Denied(denial)),
    )) = failure
    else {
        panic!("the first unavailable grant is the last GCD block");
    };
    assert_eq!(
        denial.event.kind,
        EventKind::BulkCompute(filament_exact::accounting_v2::BulkPhase::RationalGcd)
    );
    assert_eq!(denial.event.phase_block, Some(53));
    assert_eq!(cursor.pending(), &denial.event);
    assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(64));
    assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
}

fn target(min: i64, max: i64, of: u8) -> QuantityResultInterval {
    QuantityResultInterval::new(unit(of), small(min, 1), small(max, 1))
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn admission_refuses_with_the_target_before_result_retention() {
    let inside = quantity(small(5, 1), 1);
    let outside = quantity(small(11, 1), 1);
    let interval = target(0, 10, 1);
    let schedule = admit_quantity_result_v2_schedule(&inside, &interval).expect("schedule");
    let (kind, block) = schedule.first_event();
    assert_eq!(schedule.grants(), Some(1));

    let mut account = SelectedAccount::new(limits(0, 1), event(kind, 0, block)).expect("account");
    let mut cursor = account.cursor();
    let admitted =
        admit_quantity_result_v2(inside, &interval, &mut cursor, after, &mut Permit).expect("ok");
    assert!(matches!(admitted, Outcome::Completed(_)));
    assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(1));

    // No result unit is one short of the one retention.
    let mut account = SelectedAccount::new(limits(0, 0), event(kind, 0, block)).expect("account");
    let mut cursor = account.cursor();
    assert!(matches!(
        admit_quantity_result_v2(
            quantity(small(5, 1), 1),
            &interval,
            &mut cursor,
            after,
            &mut Permit
        ),
        Err(QuantityV2Error::Order(RationalV2Error::Admission(
            AdmissionResult::Denied(_)
        )))
    ));
    assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));

    // No result unit is left, yet the refusal still comes: it precedes retention.
    let mut account = SelectedAccount::new(limits(0, 0), event(kind, 0, block)).expect("account");
    let mut cursor = account.cursor();
    let refused =
        admit_quantity_result_v2(outside, &interval, &mut cursor, after, &mut Permit).expect("ok");
    let Outcome::Refused(Refusal::BoundedQuantityOutOfDomain { target }) = refused else {
        panic!("expected a bounded refusal");
    };
    assert_eq!(*target, interval);
    assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
    assert_eq!(cursor.pending(), &event(kind, 0, block));
}

#[test]
#[trace("FR-418-AC-2")]
fn admission_of_a_large_result_pays_both_orderings_and_one_result_unit() {
    // Each ordering has the shape of `large_pair`, so costs 7 work blocks.
    let interval = QuantityResultInterval::new(
        unit(1),
        ratio(&power(512, 5), &power(511, 9)),
        ratio(&power(512, 7), &power(511, 1)),
    );
    let result = || quantity(ratio(&power(512, 1), &power(511, 3)), 1);
    let schedule = admit_quantity_result_v2_schedule(&result(), &interval).expect("schedule");
    let (kind, block) = schedule.first_event();
    let work = 14;
    assert_eq!(schedule.grants(), Some(work + 1));
    let run = |work: u64, results: u64| {
        let mut account =
            SelectedAccount::new(limits(work, results), event(kind, 0, block)).expect("account");
        let mut cursor = account.cursor();
        let outcome =
            admit_quantity_result_v2(result(), &interval, &mut cursor, after, &mut Permit);
        let snapshot = cursor.snapshot();
        (
            outcome,
            snapshot.consumed(LimitKind::WorkUnits),
            snapshot.consumed(LimitKind::ResultUnits),
        )
    };

    let (outcome, spent_work, spent_results) = run(work, 1);
    assert!(matches!(outcome, Ok(Outcome::Completed(_))));
    assert_eq!((spent_work, spent_results), (Some(work), Some(1)));

    let (outcome, spent_work, spent_results) = run(work, 0);
    assert!(matches!(
        outcome,
        Err(QuantityV2Error::Order(RationalV2Error::Admission(
            AdmissionResult::Denied(_)
        )))
    ));
    assert_eq!((spent_work, spent_results), (Some(work), Some(0)));

    let (outcome, spent_work, spent_results) = run(work - 1, 1);
    assert!(matches!(
        outcome,
        Err(QuantityV2Error::Order(RationalV2Error::Admission(
            AdmissionResult::Denied(_)
        )))
    ));
    assert_eq!((spent_work, spent_results), (Some(work - 1), Some(0)));
}

/// `(2^bits + 1) / (2^bits + 3)` against `(2^bits + 5) / (2^bits + 9)`: every
/// factor is `bits.div_ceil(32)` limbs, past the multiply kernel's Karatsuba
/// threshold at 64.
fn limb_pair(bits: usize) -> (Rational, Rational) {
    (
        ratio(&power(bits, 1), &power(bits, 3)),
        ratio(&power(bits, 5), &power(bits, 9)),
    )
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn karatsuba_sized_operands_complete_with_exactly_the_reference_grants() {
    // (bits, hand-derived work blocks for exactly 64 and 128 limbs): capacity + init + cross + finish +
    // comparison for two products of limbs x limbs.
    for (bits, work) in [
        (2047_usize, Some(40_u64)),
        (2048, None),
        (4095, Some(141)),
        (4096, None),
    ] {
        let (a, b) = limb_pair(bits);
        let expected = oracle(&a, &b);
        let schedule = a.order_v2_schedule(&b).expect("schedule");
        // 2048 and 4096 bits add a limb to each factor: no hand-derived pin.
        let work = work.unwrap_or_else(|| schedule.grants().expect("bounded") - 1);
        assert_eq!(schedule.grants(), Some(work + 1), "{bits} bits");
        let (kind, block) = schedule.first_event();
        let run = |work: u64, results: u64| {
            let mut account = SelectedAccount::new(limits(work, results), event(kind, 0, block))
                .expect("account");
            let mut cursor = account.cursor();
            let rational = a.compare_v2(&b, &mut cursor, after, &mut Permit);
            let spent = cursor.snapshot().consumed(LimitKind::WorkUnits);

            let mut account = SelectedAccount::new(limits(work, results), event(kind, 0, block))
                .expect("account");
            let mut cursor = account.cursor();
            let compared = compare_quantity_v2(
                ComparisonOperator::Less,
                &quantity(ratio(&power(bits, 1), &power(bits, 3)), 1),
                &quantity(ratio(&power(bits, 5), &power(bits, 9)), 1),
                &mut cursor,
                after,
                &mut Permit,
            );
            (rational, spent, compared)
        };
        let (rational, spent, compared) = run(work, 1);
        assert_eq!(rational, Ok(expected), "{bits} bits");
        assert_eq!(spent, Some(work));
        assert_eq!(compared, Ok(expected == Ordering::Less));
        let (rational, spent, _) = run(work - 1, 1);
        assert!(matches!(
            rational,
            Err(RationalV2Error::Admission(AdmissionResult::Denied(_)))
        ));
        assert_eq!(spent, Some(work - 1));

        // Admission: the result sits inside an interval of the same shape.
        let interval = QuantityResultInterval::new(
            unit(1),
            ratio(&power(bits, 0), &power(bits, 3)),
            ratio(&power(bits, 9), &power(bits, 3)),
        );
        let result = quantity(ratio(&power(bits, 1), &power(bits, 3)), 1);
        let schedule = admit_quantity_result_v2_schedule(&result, &interval).expect("schedule");
        let (kind, block) = schedule.first_event();
        let grants = schedule.grants().expect("bounded");
        let mut account =
            SelectedAccount::new(limits(grants - 1, 1), event(kind, 0, block)).expect("account");
        let mut cursor = account.cursor();
        let outcome = admit_quantity_result_v2(result, &interval, &mut cursor, after, &mut Permit);
        assert!(
            matches!(outcome, Ok(Outcome::Completed(_))),
            "{bits} bits: {outcome:?}"
        );
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn admission_in_another_unit_is_ill_typed_and_consumes_nothing() {
    let result = quantity(small(5, 1), 1);
    let interval = target(0, 10, 2);
    assert!(matches!(
        admit_quantity_result_v2_schedule(&result, &interval),
        Err(QuantityV2Error::IllTyped(_))
    ));
    let entry = event(EventKind::ResultRetention, 0, None);
    let mut account = SelectedAccount::new(limits(0, 1), entry.clone()).expect("account");
    let mut cursor = account.cursor();
    assert!(matches!(
        admit_quantity_result_v2(result, &interval, &mut cursor, after, &mut Permit),
        Err(QuantityV2Error::IllTyped(_))
    ));
    assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
    assert_eq!(cursor.pending(), &entry);
}

#[test]
#[trace("FR-418-AC-2")]
fn prior_spend_stays_when_a_later_ordering_is_denied() {
    let (left, right) = (small(1, 2), small(1, 3));
    let entry = event(EventKind::ResultRetention, 0, None);
    let mut account = SelectedAccount::new(limits(0, 1), entry).expect("account");
    let mut cursor = account.cursor();
    let next_entry = |ordinal| event(EventKind::ResultRetention, ordinal, None);
    assert_eq!(
        left.compare_v2(&right, &mut cursor, next_entry, &mut Permit),
        Ok(Ordering::Greater)
    );
    assert!(matches!(
        left.compare_v2(&right, &mut cursor, next_entry, &mut Permit),
        Err(RationalV2Error::Admission(AdmissionResult::Denied(_)))
    ));
    assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(1));
    assert_eq!(cursor.pending(), &next_entry(1));
}
