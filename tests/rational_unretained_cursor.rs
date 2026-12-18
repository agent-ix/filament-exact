// SPDX-License-Identifier: AGPL-3.0-or-later
//! Rational operations on the cursor that retain no result: the grants equal
//! those of the retaining operations, minus the result unit, so an owner that
//! composes several of them retains its own value once.
//!
//! The work counts are derived by hand from the schedule rules, not read
//! from the implementation. `1/2 + 1/3` has operands of at most 2 bits, one
//! 32-bit limb, so A = 3 result positions and one cross product:
//! three products cost 1 + 1 + 1 blocks each (9), the numerator sum costs
//! ceil((5 * 1 + 6) / 256) = 1, the 5-bit reduction costs
//! ceil(64 * 6^3 / 256) = 54 and all capacity fits one 512-byte block (452
//! bytes): 1 + 9 + 1 + 54 = 65 work grants. `5/6 * 1/2` has operands of at
//! most 3 bits: two products (6), the 6-bit reduction ceil(64 * 7^3 / 256)
//! = 86 and one capacity block (496 bytes): 1 + 6 + 86 = 93.

use std::cell::Cell;
use std::cmp::Ordering;

use filament_exact::accounting_v2::{
    AdmissionResult, BulkPhase, Counter, Cursor, EventDescriptor, EventKind, EventLocus,
    GrantRequest, InvalidRequest, PreflightOutcome, PreflightStop, SelectedAccount,
};
use filament_exact::{
    compare_unretained_v2, compare_unretained_v2_schedule, compare_unretained_v2_with_funding,
    evaluate_rational_arithmetic_unretained_v2,
    evaluate_rational_arithmetic_unretained_v2_with_funding, evaluate_rational_arithmetic_v2,
    rational_arithmetic_unretained_v2_grants, Cancel, CancelCause, Integer, IntegerInterval,
    LimitKind, Outcome, Rational, RationalArithmetic, RationalArithmeticV2Error, RationalDomain,
    RationalV2Error, Refusal, Reservation, ReservationDenied, ScalarLimits, Undefined, V2Funded,
    ValueFundingRequest,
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

fn event(kind: EventKind, ordinal: u64, block: Option<u64>) -> EventDescriptor {
    EventDescriptor {
        kind,
        stream_ordinal: ordinal,
        phase_block: block,
        locus: EventLocus::RoutePosition {
            route: 9,
            ordinal: 0,
        },
    }
}

/// The owner's next event: its own result retention at `ordinal`.
fn after(ordinal: u64) -> EventDescriptor {
    event(EventKind::Span, ordinal, None)
}

fn owner(ordinal: u64) -> EventDescriptor {
    event(EventKind::ResultRetention, ordinal, None)
}

fn arithmetic_start() -> EventDescriptor {
    event(
        EventKind::BulkCapacity(BulkPhase::RationalCapacity),
        0,
        Some(0),
    )
}

fn limits() -> ScalarLimits {
    ScalarLimits {
        integer_bits: u64::MAX,
        decimal_digits: u64::MAX,
        scale_expansion: u64::MAX,
        text_input_bytes: u64::MAX,
        text_scalars: u64::MAX,
        normalized_scalars: u64::MAX,
        unit_edges: u64::MAX,
        value_occurrences: u64::MAX,
        work_units: u64::MAX,
        result_units: u64::MAX,
        projection_bytes: u64::MAX,
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn latched_cancellation_precedes_zero_divisor_for_retaining_and_unretained() {
    let one = ratio(1, 1);
    let zero = ratio(0, 1);
    for unretained in [false, true] {
        let pending = arithmetic_start();
        let cancel = Cancel::new();
        cancel.cancel(CancelCause::Deadline);
        let mut account = SelectedAccount::new(limits(), pending.clone())
            .expect("account")
            .with_cancel(cancel);
        let mut cursor = account.cursor();
        let result = if unretained {
            evaluate_rational_arithmetic_unretained_v2(
                RationalArithmetic::Divide(&one, &zero),
                None,
                &mut cursor,
                after(0),
                &mut Permit,
            )
            .map(|_| ())
        } else {
            evaluate_rational_arithmetic_v2(
                RationalArithmetic::Divide(&one, &zero),
                None,
                &mut cursor,
                owner(0),
                &mut Permit,
            )
            .map(|_| ())
        };
        assert_eq!(result, Err(RationalV2Error::CancellationObserved.into()));
        assert_eq!(cursor.pending(), &pending);
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));
    }
}

fn ratio(numerator: i64, denominator: i64) -> Rational {
    Rational::new(Integer::from(numerator), Integer::from(denominator)).expect("nonzero")
}

fn big(value: &BigInt) -> Integer {
    Integer::from_big(value.clone())
}

fn consumed(cursor: &Cursor<'_>, kind: LimitKind) -> u64 {
    cursor.snapshot().consumed(kind).expect("counter")
}

fn completed(outcome: Outcome<Rational>) -> Rational {
    outcome.completed().expect("completed value")
}

/// Retain one result unit as the owner does after its last operation.
fn owner_retains(cursor: &mut Cursor<'_>, next_ordinal: u64) {
    let pending = cursor.pending().clone();
    assert_eq!(pending.kind, EventKind::ResultRetention);
    let PreflightOutcome::Ready(token) = cursor.preflight(GrantRequest {
        event: pending,
        next_pending: event(EventKind::Span, next_ordinal, None),
        work: 0,
        results: 1,
        projection: 0,
        sizes: Vec::new(),
    }) else {
        panic!("the owner's retention preflights");
    };
    assert!(matches!(cursor.commit(token), AdmissionResult::Granted(_)));
}

#[test]
#[trace("FR-418-AC-2")]
fn grants_are_hand_pinned_and_the_last_ends_at_the_owner() {
    let (half, third) = (ratio(1, 2), ratio(1, 3));
    let operation = RationalArithmetic::Add(&half, &third);
    assert_eq!(rational_arithmetic_unretained_v2_grants(operation), Ok(65));
    let mut account = SelectedAccount::new(limits(), arithmetic_start()).expect("account");
    let mut cursor = account.cursor();
    let value = evaluate_rational_arithmetic_unretained_v2(
        operation,
        None,
        &mut cursor,
        owner(65),
        &mut Permit,
    )
    .expect("grants");
    assert_eq!(completed(value), ratio(5, 6));
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 65);
    assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);
    // Two cross products of at most 3 bits sum to at most 4 bits.
    assert_eq!(consumed(&cursor, LimitKind::IntegerBits), 4);
    assert_eq!(consumed(&cursor, LimitKind::ValueOccurrences), 2);
    assert_eq!(cursor.pending(), &owner(65));

    let (five_sixths, half) = (ratio(5, 6), ratio(1, 2));
    let operation = RationalArithmetic::Multiply(&five_sixths, &half);
    assert_eq!(rational_arithmetic_unretained_v2_grants(operation), Ok(93));
}

#[test]
#[trace("FR-418-AC-2")]
fn the_retaining_operation_makes_the_same_work_grants_plus_one_result() {
    let (half, third) = (ratio(1, 2), ratio(1, 3));
    let operation = RationalArithmetic::Add(&half, &third);
    let mut account = SelectedAccount::new(limits(), arithmetic_start()).expect("account");
    let mut cursor = account.cursor();
    let value = evaluate_rational_arithmetic_v2(
        operation,
        None,
        &mut cursor,
        event(EventKind::Span, 66, None),
        &mut Permit,
    )
    .expect("grants");
    assert_eq!(completed(value), ratio(5, 6));
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 65);
    assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 1);
}

#[test]
#[trace("FR-418-AC-2")]
fn a_two_operation_chain_pays_one_result_only_through_the_owner() {
    let (half, third) = (ratio(1, 2), ratio(1, 3));

    // Two unretained operations and the owner's one retention.
    let mut account = SelectedAccount::new(limits(), arithmetic_start()).expect("account");
    let mut cursor = account.cursor();
    let sum = completed(
        evaluate_rational_arithmetic_unretained_v2(
            RationalArithmetic::Add(&half, &third),
            None,
            &mut cursor,
            event(
                EventKind::BulkCapacity(BulkPhase::RationalCapacity),
                65,
                Some(0),
            ),
            &mut Permit,
        )
        .expect("first"),
    );
    let product = completed(
        evaluate_rational_arithmetic_unretained_v2(
            RationalArithmetic::Multiply(&sum, &half),
            None,
            &mut cursor,
            owner(158),
            &mut Permit,
        )
        .expect("second"),
    );
    assert_eq!(product, ratio(5, 12));
    assert_eq!(
        (
            consumed(&cursor, LimitKind::WorkUnits),
            consumed(&cursor, LimitKind::ResultUnits)
        ),
        (158, 0)
    );
    owner_retains(&mut cursor, 159);
    assert_eq!(
        (
            consumed(&cursor, LimitKind::WorkUnits),
            consumed(&cursor, LimitKind::ResultUnits)
        ),
        (158, 1)
    );

    // Two retaining operations pay the result twice.
    let mut account = SelectedAccount::new(limits(), arithmetic_start()).expect("account");
    let mut cursor = account.cursor();
    let sum = completed(
        evaluate_rational_arithmetic_v2(
            RationalArithmetic::Add(&half, &third),
            None,
            &mut cursor,
            event(
                EventKind::BulkCapacity(BulkPhase::RationalCapacity),
                66,
                Some(0),
            ),
            &mut Permit,
        )
        .expect("first"),
    );
    let product = completed(
        evaluate_rational_arithmetic_v2(
            RationalArithmetic::Multiply(&sum, &half),
            None,
            &mut cursor,
            event(EventKind::Span, 160, None),
            &mut Permit,
        )
        .expect("second"),
    );
    assert_eq!(product, ratio(5, 12));
    assert_eq!(
        (
            consumed(&cursor, LimitKind::WorkUnits),
            consumed(&cursor, LimitKind::ResultUnits)
        ),
        (158, 2)
    );
}

#[test]
#[trace("FR-418-AC-2")]
fn the_last_work_grant_is_denied_one_short_and_admitted_exactly() {
    let (half, third) = (ratio(1, 2), ratio(1, 3));
    let operation = RationalArithmetic::Add(&half, &third);
    let run = |work_units: u64| {
        let mut account = SelectedAccount::new(
            ScalarLimits {
                work_units,
                ..limits()
            },
            arithmetic_start(),
        )
        .expect("account");
        let mut cursor = account.cursor();
        let result = evaluate_rational_arithmetic_unretained_v2(
            operation,
            None,
            &mut cursor,
            owner(65),
            &mut Permit,
        );
        (result, consumed(&cursor, LimitKind::WorkUnits))
    };
    let (exact, paid) = run(65);
    assert_eq!(completed(exact.expect("exact")), ratio(5, 6));
    assert_eq!(paid, 65);

    let (short, paid) = run(64);
    assert_eq!(paid, 64);
    let Err(RationalArithmeticV2Error::Normalization(RationalV2Error::Admission(
        AdmissionResult::Denied(denial),
    ))) = short
    else {
        panic!("the last gcd block is denied");
    };
    assert_eq!(denial.denied.counter, Counter::Work);
    assert_eq!(
        (
            denial.denied.limit,
            denial.denied.consumed,
            denial.denied.next
        ),
        (64, 64, 1)
    );
    assert_eq!(
        denial.event.kind,
        EventKind::BulkCompute(BulkPhase::RationalGcd)
    );
    assert_eq!(denial.event.stream_ordinal, 64);
    assert_eq!(denial.event.phase_block, Some(53));
}

#[test]
#[trace("FR-418-AC-2")]
fn semantic_sizes_ride_on_the_first_grant_and_one_short_denies_before_any_work() {
    let (half, third) = (ratio(1, 2), ratio(1, 3));
    let operation = RationalArithmetic::Add(&half, &third);
    for (limits, counter, limit, next) in [
        (
            ScalarLimits {
                integer_bits: 3,
                ..limits()
            },
            LimitKind::IntegerBits,
            3,
            4,
        ),
        (
            ScalarLimits {
                value_occurrences: 1,
                ..limits()
            },
            LimitKind::ValueOccurrences,
            1,
            2,
        ),
    ] {
        let mut account = SelectedAccount::new(limits, arithmetic_start()).expect("account");
        let mut cursor = account.cursor();
        let result = evaluate_rational_arithmetic_unretained_v2(
            operation,
            None,
            &mut cursor,
            owner(65),
            &mut Permit,
        );
        let Err(RationalArithmeticV2Error::Normalization(RationalV2Error::Preflight(
            PreflightStop::Denied(denial),
        ))) = result
        else {
            panic!("a size denial precedes every grant");
        };
        assert_eq!(denial.denied.counter, Counter::Size(counter));
        assert_eq!((denial.denied.limit, denial.denied.next), (limit, next));
        assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 0);
        assert_eq!(cursor.pending(), &arithmetic_start());
    }

    let mut account = SelectedAccount::new(
        ScalarLimits {
            integer_bits: 4,
            value_occurrences: 2,
            ..limits()
        },
        arithmetic_start(),
    )
    .expect("account");
    let mut cursor = account.cursor();
    let exact = evaluate_rational_arithmetic_unretained_v2(
        operation,
        None,
        &mut cursor,
        owner(65),
        &mut Permit,
    );
    assert_eq!(completed(exact.expect("exact sizes")), ratio(5, 6));
}

#[test]
#[trace("FR-418-AC-2")]
fn a_zero_divisor_is_undefined_before_any_grant() {
    let (half, zero) = (ratio(1, 2), ratio(0, 1));
    let operation = RationalArithmetic::Divide(&half, &zero);
    assert_eq!(rational_arithmetic_unretained_v2_grants(operation), Ok(0));
    let mut account = SelectedAccount::new(limits(), arithmetic_start()).expect("account");
    let mut cursor = account.cursor();
    let outcome = evaluate_rational_arithmetic_unretained_v2(
        operation,
        None,
        &mut cursor,
        owner(1),
        &mut Permit,
    )
    .expect("undefined is a value");
    assert_eq!(outcome, Outcome::Undefined(Undefined::DivisionByZero));
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 0);
    assert_eq!(consumed(&cursor, LimitKind::IntegerBits), 0);
    assert_eq!(cursor.pending(), &arithmetic_start());
}

#[test]
#[trace("FR-418-AC-2")]
fn a_result_outside_the_domain_is_refused_after_all_grants_with_no_result() {
    let (half, third) = (ratio(1, 2), ratio(1, 3));
    let domain = RationalDomain::new(
        IntegerInterval::new(Integer::from(0_i64), Integer::from(0_i64)).unwrap(),
        IntegerInterval::new(Integer::one(), Integer::from(10_i64)).unwrap(),
    )
    .unwrap();
    let mut account = SelectedAccount::new(limits(), arithmetic_start()).expect("account");
    let mut cursor = account.cursor();
    let outcome = evaluate_rational_arithmetic_unretained_v2(
        RationalArithmetic::Add(&half, &third),
        Some(&domain),
        &mut cursor,
        owner(65),
        &mut Permit,
    )
    .expect("a refusal is a value");
    assert!(matches!(
        outcome,
        Outcome::Refused(Refusal::RationalOutOfDomain { .. })
    ));
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 65);
    assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);
    assert_eq!(cursor.pending(), &owner(65));
}

#[test]
#[trace("FR-418-AC-2")]
fn cancellation_in_the_kernel_is_observed_after_the_grants() {
    // 131-bit parts use several limbs, so the kernel requests blocks.
    let power = BigInt::one() << 130;
    let left = Rational::new(big(&(&power + 1)), big(&(&power + 3))).unwrap();
    let right = Rational::new(big(&(&power + 5)), big(&(&power - 1))).unwrap();
    let operation = RationalArithmetic::Add(&left, &right);
    let grants = rational_arithmetic_unretained_v2_grants(operation).expect("grants");
    let cancel = Cancel::new();
    let mut account = SelectedAccount::new(limits(), arithmetic_start())
        .expect("account")
        .with_cancel(cancel.clone());
    let mut cursor = account.cursor();
    let result = evaluate_rational_arithmetic_unretained_v2(
        operation,
        None,
        &mut cursor,
        owner(grants),
        &mut CancelOnReserve(cancel),
    );
    assert_eq!(
        result,
        Err(RationalArithmeticV2Error::Normalization(
            RationalV2Error::CancellationObserved
        ))
    );
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), grants);
    assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);
}

#[test]
#[trace("FR-418-AC-2")]
fn large_coprime_operands_agree_with_reference_arithmetic() {
    let power = BigInt::one() << 140;
    let left = Rational::new(big(&(&power + 1)), big(&(&power + 3))).unwrap();
    let right = Rational::new(big(&(&power + 5)), big(&(&power - 1))).unwrap();
    let zero = ratio(0, 1);
    for (operation, expected) in [
        (RationalArithmetic::Add(&left, &right), left.add(&right)),
        (
            RationalArithmetic::Subtract(&left, &right),
            left.sub(&right),
        ),
        (
            RationalArithmetic::Multiply(&left, &right),
            left.mul(&right),
        ),
        (
            RationalArithmetic::Divide(&left, &right),
            left.div(&right).expect("nonzero"),
        ),
        (RationalArithmetic::Negate(&left), left.neg()),
        (RationalArithmetic::Add(&left, &zero), left.clone()),
    ] {
        let grants = rational_arithmetic_unretained_v2_grants(operation).expect("grants");
        let mut account = SelectedAccount::new(limits(), arithmetic_start()).expect("account");
        let mut cursor = account.cursor();
        let value = evaluate_rational_arithmetic_unretained_v2(
            operation,
            None,
            &mut cursor,
            owner(grants),
            &mut Permit,
        )
        .expect("operation");
        assert_eq!(completed(value), expected);
        assert_eq!(consumed(&cursor, LimitKind::WorkUnits), grants);
        assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn equivalent_fractions_reduce_to_one_value() {
    let (a, b) = (ratio(2, 4), ratio(-3, -6));
    let mut account = SelectedAccount::new(limits(), arithmetic_start()).expect("account");
    let mut cursor = account.cursor();
    let zero = ratio(0, 1);
    let grants = rational_arithmetic_unretained_v2_grants(RationalArithmetic::Add(&a, &zero))
        .expect("grants");
    let value = evaluate_rational_arithmetic_unretained_v2(
        RationalArithmetic::Add(&a, &zero),
        None,
        &mut cursor,
        owner(grants),
        &mut Permit,
    )
    .expect("operation");
    assert_eq!(completed(value), b);
}

#[test]
#[trace("FR-418-AC-2")]
fn native_funding_refusal_returns_the_callers_error_unchanged() {
    let (half, third) = (ratio(1, 2), ratio(1, 3));
    let operation = RationalArithmetic::Add(&half, &third);

    let requests = Cell::new(0_u64);
    let mut account = SelectedAccount::new(limits(), arithmetic_start()).expect("account");
    let mut cursor = account.cursor();
    let value = evaluate_rational_arithmetic_unretained_v2_with_funding(
        operation,
        None,
        &mut cursor,
        owner(65),
        &mut |_request: ValueFundingRequest| -> Result<(), &'static str> {
            requests.set(requests.get() + 1);
            Ok(())
        },
    )
    .expect("funded");
    assert_eq!(completed(value), ratio(5, 6));
    assert!(requests.get() > 0);

    let refuse_at = requests.get();
    let seen = Cell::new(0_u64);
    let mut account = SelectedAccount::new(limits(), arithmetic_start()).expect("account");
    let mut cursor = account.cursor();
    let result = evaluate_rational_arithmetic_unretained_v2_with_funding(
        operation,
        None,
        &mut cursor,
        owner(65),
        &mut |_request: ValueFundingRequest| -> Result<(), &'static str> {
            seen.set(seen.get() + 1);
            if seen.get() == refuse_at {
                Err("caller refused")
            } else {
                Ok(())
            }
        },
    );
    assert_eq!(result, Err(V2Funded::Funding("caller refused")));
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 65);
    assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);
}

fn ordering_start(first: (EventKind, Option<u64>)) -> EventDescriptor {
    event(first.0, 0, first.1)
}

#[test]
#[trace("FR-418-AC-2")]
fn an_ordinary_ordering_is_one_size_grant_with_no_work_and_no_result() {
    let (half, third) = (ratio(1, 2), ratio(1, 3));
    let schedule = compare_unretained_v2_schedule(&half, &third).expect("schedule");
    assert_eq!(
        schedule.first_event_unretained(),
        (EventKind::ScalarSize, None)
    );
    assert_eq!(schedule.grants_unretained(), Some(1));

    let mut account =
        SelectedAccount::new(limits(), ordering_start(schedule.first_event_unretained()))
            .expect("account");
    let mut cursor = account.cursor();
    let ordering =
        compare_unretained_v2(&half, &third, &mut cursor, owner(1), &mut Permit).expect("order");
    assert_eq!(ordering, Ordering::Greater);
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 0);
    assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);
    // Cross products 1 * 3 and 1 * 2 are 3 bits wide, each part at most 2.
    assert_eq!(consumed(&cursor, LimitKind::IntegerBits), 3);
    assert_eq!(consumed(&cursor, LimitKind::ValueOccurrences), 2);
    assert_eq!(cursor.pending(), &owner(1));

    // One short on integer bits denies the one grant.
    let mut account = SelectedAccount::new(
        ScalarLimits {
            integer_bits: 2,
            ..limits()
        },
        ordering_start(schedule.first_event_unretained()),
    )
    .expect("account");
    let mut cursor = account.cursor();
    let result = compare_unretained_v2(&half, &third, &mut cursor, owner(1), &mut Permit);
    assert!(matches!(
        result,
        Err(RationalV2Error::Preflight(PreflightStop::Denied(_)))
    ));
    assert_eq!(
        cursor.pending(),
        &ordering_start(schedule.first_event_unretained())
    );
}

/// The pending descriptor's kind and phase block are the owner's fixed
/// cancellation descriptor, not a rule: every entry grants at the pending
/// stream ordinal with the schedule's own kinds, so its W, R, S and ordinals
/// do not depend on what the owner named as pending.
#[test]
#[trace("FR-418-AC-2")]
fn the_pending_kind_is_not_compared_only_the_ordinal() {
    let (half, third) = (ratio(1, 2), ratio(1, 3));
    let power = BigInt::one() << 1000;
    let left = Rational::new(big(&(&power + 7)), big(&(&power + 1))).unwrap();
    let right = Rational::new(big(&(&power + 5)), big(&(&power + 3))).unwrap();
    let kinds = [
        EventKind::ScalarSize,
        EventKind::ResultRetention,
        EventKind::Span,
        EventKind::Dispatch,
    ];
    let totals = |cursor: &Cursor<'_>| {
        (
            consumed(cursor, LimitKind::WorkUnits),
            consumed(cursor, LimitKind::ResultUnits),
            consumed(cursor, LimitKind::IntegerBits),
        )
    };
    for kind in kinds {
        let start = event(kind, 0, None);

        // Arithmetic, which is always bulk: 65 W, no result.
        let mut account = SelectedAccount::new(limits(), start.clone()).expect("account");
        let mut cursor = account.cursor();
        let sum = evaluate_rational_arithmetic_unretained_v2(
            RationalArithmetic::Add(&half, &third),
            None,
            &mut cursor,
            owner(65),
            &mut Permit,
        )
        .expect("unretained arithmetic");
        assert_eq!(completed(sum), ratio(5, 6), "{kind:?}");
        assert_eq!(totals(&cursor), (65, 0, 4), "{kind:?}");
        assert_eq!(cursor.pending(), &owner(65));

        // The retaining arithmetic pays the same work and one result.
        let mut account = SelectedAccount::new(limits(), start.clone()).expect("account");
        let mut cursor = account.cursor();
        let sum = evaluate_rational_arithmetic_v2(
            RationalArithmetic::Add(&half, &third),
            None,
            &mut cursor,
            after(66),
            &mut Permit,
        )
        .expect("retained arithmetic");
        assert_eq!(completed(sum), ratio(5, 6), "{kind:?}");
        assert_eq!(totals(&cursor), (65, 1, 4), "{kind:?}");
        assert_eq!(cursor.pending(), &after(66));

        // Ordinary orderings: one size grant, with and without a result.
        let mut account = SelectedAccount::new(limits(), start.clone()).expect("account");
        let mut cursor = account.cursor();
        let ordering = compare_unretained_v2(&half, &third, &mut cursor, owner(1), &mut Permit)
            .expect("order");
        assert_eq!(ordering, Ordering::Greater, "{kind:?}");
        assert_eq!(totals(&cursor), (0, 0, 3), "{kind:?}");
        assert_eq!(cursor.pending(), &owner(1));

        let mut account = SelectedAccount::new(limits(), start.clone()).expect("account");
        let mut cursor = account.cursor();
        let ordering = half
            .compare_v2(&third, &mut cursor, after, &mut Permit)
            .expect("order");
        assert_eq!(ordering, Ordering::Greater, "{kind:?}");
        assert_eq!(totals(&cursor), (0, 1, 3), "{kind:?}");
        assert_eq!(cursor.pending(), &after(1));

        // Bulk orderings: 13 work grants, with and without a result.
        let mut account = SelectedAccount::new(limits(), start.clone()).expect("account");
        let mut cursor = account.cursor();
        let ordering = compare_unretained_v2(&left, &right, &mut cursor, owner(13), &mut Permit)
            .expect("order");
        assert_eq!(ordering, Ordering::Greater, "{kind:?}");
        assert_eq!(totals(&cursor), (13, 0, 2002), "{kind:?}");
        assert_eq!(cursor.pending(), &owner(13));

        let mut account = SelectedAccount::new(limits(), start).expect("account");
        let mut cursor = account.cursor();
        let ordering = left
            .compare_v2(&right, &mut cursor, after, &mut Permit)
            .expect("order");
        assert_eq!(ordering, Ordering::Greater, "{kind:?}");
        assert_eq!(totals(&cursor), (13, 1, 2002), "{kind:?}");
        assert_eq!(cursor.pending(), &after(14));
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn a_disagreeing_stream_ordinal_is_the_only_cursor_error() {
    let (half, third) = (ratio(1, 2), ratio(1, 3));
    let mut account =
        SelectedAccount::new(limits(), event(EventKind::Span, 0, None)).expect("account");
    let mut cursor = account.cursor();
    let result = compare_unretained_v2(&half, &third, &mut cursor, owner(5), &mut Permit);
    assert!(matches!(
        result,
        Err(RationalV2Error::Preflight(PreflightStop::Invalid(
            InvalidRequest::NextOrdinal {
                current: 0,
                next: 5
            }
        )))
    ));
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 0);
}

/// 1001-bit coprime parts: each cross product has 32 x 32 limbs. Both
/// products need 65 result positions (130 in all, 520 bytes), 2 x 1,024
/// cross-product updates and 65 comparison updates. Capacity needs
/// ceil(520 / 512) = 2 blocks, initialization ceil(130 / 256) = 1, the cross
/// products ceil(2,048 / 256) = 8, finish 1 and the comparison
/// ceil(65 / 256) = 1: 13 work grants.
#[test]
#[trace("FR-418-AC-2")]
fn a_bulk_ordering_ends_at_its_last_block_with_no_result() {
    let power = BigInt::one() << 1000;
    let left = Rational::new(big(&(&power + 7)), big(&(&power + 1))).unwrap();
    let right = Rational::new(big(&(&power + 5)), big(&(&power + 3))).unwrap();
    let schedule = compare_unretained_v2_schedule(&left, &right).expect("schedule");
    assert_eq!(
        schedule.first_event_unretained(),
        (
            EventKind::BulkCapacity(BulkPhase::MultiplyCapacity),
            Some(0)
        )
    );
    assert_eq!(schedule.grants_unretained(), Some(13));

    let run = |work_units: u64| {
        let mut account = SelectedAccount::new(
            ScalarLimits {
                work_units,
                ..limits()
            },
            ordering_start(schedule.first_event_unretained()),
        )
        .expect("account");
        let mut cursor = account.cursor();
        let result = compare_unretained_v2(&left, &right, &mut cursor, owner(13), &mut Permit);
        (
            result,
            consumed(&cursor, LimitKind::WorkUnits),
            consumed(&cursor, LimitKind::ResultUnits),
            consumed(&cursor, LimitKind::IntegerBits),
            cursor.pending().clone(),
        )
    };
    let (result, work, results, bits, pending) = run(13);
    assert_eq!(result, Ok(Ordering::Greater));
    assert_eq!((work, results, bits), (13, 0, 2002));
    assert_eq!(pending, owner(13));

    let (result, work, results, _, pending) = run(12);
    let Err(RationalV2Error::Admission(AdmissionResult::Denied(denial))) = result else {
        panic!("the last block is denied");
    };
    assert_eq!(denial.denied.counter, Counter::Work);
    assert_eq!(denial.event.stream_ordinal, 12);
    assert_eq!((work, results), (12, 0));
    assert_ne!(pending, owner(13));
}

#[test]
#[trace("FR-418-AC-2")]
fn a_bulk_ordering_observes_cancellation_in_the_kernel() {
    let power = BigInt::one() << 1000;
    let left = Rational::new(big(&(&power + 7)), big(&(&power + 1))).unwrap();
    let right = Rational::new(big(&(&power + 5)), big(&(&power + 3))).unwrap();
    let schedule = compare_unretained_v2_schedule(&left, &right).expect("schedule");
    let cancel = Cancel::new();
    let mut account =
        SelectedAccount::new(limits(), ordering_start(schedule.first_event_unretained()))
            .expect("account")
            .with_cancel(cancel.clone());
    let mut cursor = account.cursor();
    let result = compare_unretained_v2(
        &left,
        &right,
        &mut cursor,
        owner(13),
        &mut CancelOnReserve(cancel),
    );
    assert_eq!(result, Err(RationalV2Error::CancellationObserved));
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 13);
    assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);
}

#[test]
#[trace("FR-418-AC-2")]
fn ordering_agrees_with_reference_and_forwards_native_refusal() {
    let (small, large) = (ratio(-7, 3), ratio(5, 11));
    for (left, right) in [(&small, &large), (&large, &small), (&small, &small)] {
        let schedule = compare_unretained_v2_schedule(left, right).expect("schedule");
        let mut account =
            SelectedAccount::new(limits(), ordering_start(schedule.first_event_unretained()))
                .expect("account");
        let mut cursor = account.cursor();
        let ordering = compare_unretained_v2_with_funding(
            left,
            right,
            &mut cursor,
            owner(1),
            &mut |_request: ValueFundingRequest| -> Result<(), &'static str> { Ok(()) },
        )
        .expect("order");
        assert_eq!(ordering, left.cmp(right));
    }
    let schedule = compare_unretained_v2_schedule(&small, &large).expect("schedule");
    let mut account =
        SelectedAccount::new(limits(), ordering_start(schedule.first_event_unretained()))
            .expect("account");
    let mut cursor = account.cursor();
    let refused = compare_unretained_v2_with_funding(
        &small,
        &large,
        &mut cursor,
        owner(1),
        &mut |_request: ValueFundingRequest| -> Result<(), &'static str> { Err("refused") },
    );
    assert_eq!(refused, Err(V2Funded::Funding("refused")));
    assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);
}
