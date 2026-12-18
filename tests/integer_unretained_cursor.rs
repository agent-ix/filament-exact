// SPDX-License-Identifier: AGPL-3.0-or-later
//! Integer primitives on the cursor that retain no result.
//!
//! Every count below is derived by hand from the schedule rules, not read from
//! the implementation. The power vectors use base `2^32 - 1` (one full limb,
//! so `limbs(k) = k`) and base ten (four bits, so `limbs(k) = ceil(k / 8)`).

use filament_exact::accounting_v2::{
    AdmissionResult, BulkPhase, Counter, Cursor, EventDescriptor, EventKind, EventLocus,
    GrantRequest, PreflightOutcome, PreflightStop, SelectedAccount,
};
use filament_exact::{
    evaluate_integer_arithmetic_unretained_v2, evaluate_integer_arithmetic_v2,
    evaluate_integer_division_pair_unretained_v2, evaluate_integer_division_unretained_v2,
    evaluate_integer_division_v2, evaluate_integer_modulo_unretained_v2,
    evaluate_integer_modulo_v2, evaluate_integer_pow10_unretained_v2,
    evaluate_integer_pow_unretained_v2, evaluate_integer_pow_v2,
    integer_arithmetic_unretained_v2_schedule, integer_division_unretained_v2_schedule, Cancel,
    CancelCause, DivisionMember, DivisionProfile, DivisionV2Error, Integer, IntegerArithmetic,
    IntegerDomain, IntegerInterval, IntegerPowV2Error, IntegerV2Error, LimitKind, NonZeroInteger,
    Refusal, ScalarLimits,
};
use ix_trace_rs::trace;
use num_bigint::BigInt;
use num_traits::One;

/// `2^32 - 1`.
const FULL_LIMB: i64 = 4_294_967_295;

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
fn owner(ordinal: u64) -> EventDescriptor {
    event(EventKind::ResultRetention, ordinal, None)
}

fn size_event(ordinal: u64) -> EventDescriptor {
    event(EventKind::ScalarSize, ordinal, None)
}

fn limits(work: u64) -> ScalarLimits {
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
    }
}

fn account(limits: ScalarLimits) -> SelectedAccount {
    SelectedAccount::new(limits, size_event(0)).expect("a size event opens an account")
}

fn consumed(cursor: &Cursor<'_>, kind: LimitKind) -> u64 {
    cursor.snapshot().consumed(kind).expect("counter")
}

fn integer(value: i64) -> Integer {
    Integer::from(value)
}

/// The owner retains its value once at its pending result-retention event.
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

fn pow_unretained(
    base: &Integer,
    exponent: &Integer,
    bound: Option<&IntegerInterval>,
    limits: ScalarLimits,
    after: u64,
) -> (Result<Integer, IntegerPowV2Error>, SelectedAccount) {
    let mut account = account(limits);
    let result = evaluate_integer_pow_unretained_v2(
        base,
        exponent,
        bound,
        &mut account.cursor(),
        |ordinal| {
            assert_eq!(ordinal, after, "the owner's event follows the last grant");
            owner(ordinal)
        },
    );
    (result, account)
}

#[test]
#[trace("FR-418-AC-2")]
fn an_ordinary_power_pays_its_size_gate_and_no_result() {
    // 3^5 = 243, 8 bits: one S, no W, and the owner's event is ordinal 1.
    let (result, mut account) = pow_unretained(&integer(3), &integer(5), None, limits(0), 1);
    assert_eq!(result.unwrap(), integer(243));
    let cursor = account.cursor();
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 0);
    assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);
    assert_eq!(consumed(&cursor, LimitKind::IntegerBits), 8);
    assert_eq!(consumed(&cursor, LimitKind::ValueOccurrences), 2);
    assert_eq!(cursor.pending(), &owner(1));
}

#[test]
#[trace("FR-418-AC-2")]
fn trivial_powers_end_at_the_owner_after_one_size_gate() {
    for (base, exponent, expected) in [(7, 0, 1), (0, 5, 0), (1, 90, 1), (-1, 3, -1), (-1, 4, 1)] {
        let (result, mut account) =
            pow_unretained(&integer(base), &integer(exponent), None, limits(0), 1);
        assert_eq!(result.unwrap(), integer(expected));
        let cursor = account.cursor();
        assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);
        assert_eq!(consumed(&cursor, LimitKind::IntegerBits), 1);
        assert_eq!(cursor.pending(), &owner(1));
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn the_last_ordinary_and_first_bulk_powers_pay_zero_and_twenty_four_work() {
    // e = 18: operands (1,1) (2,2) (4,4) (8,1) (9,9) total 202 updates and 184
    // bytes: ordinary. e = 19 adds (18,1): 260 updates: bulk, six steps of one
    // block per phase = 24 W, then the owner's event at ordinal 25.
    let base = integer(FULL_LIMB);
    let (ordinary, mut account) = pow_unretained(&base, &integer(18), None, limits(0), 1);
    assert_eq!(ordinary.unwrap(), base.pow(&integer(18)));
    assert_eq!(consumed(&account.cursor(), LimitKind::WorkUnits), 0);

    let (bulk, mut account) = pow_unretained(&base, &integer(19), None, limits(24), 25);
    assert_eq!(bulk.unwrap(), base.pow(&integer(19)));
    let cursor = account.cursor();
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 24);
    assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);
    assert_eq!(cursor.pending(), &owner(25));

    let (short, mut account) = pow_unretained(&base, &integer(19), None, limits(23), 25);
    let Err(IntegerPowV2Error::Admission(AdmissionResult::Denied(denial))) = short else {
        panic!("23 W cannot pay 24 grants");
    };
    assert_eq!(
        denial.event.kind,
        EventKind::BulkCompute(BulkPhase::MultiplyFinish)
    );
    assert_eq!(denial.event.stream_ordinal, 24);
    assert_eq!(denial.denied.counter, Counter::Work);
    assert_eq!(consumed(&account.cursor(), LimitKind::WorkUnits), 23);
}

#[test]
#[trace("FR-418-AC-2")]
fn a_power_of_ten_matches_the_reference_and_pays_hand_counted_work() {
    // bits(10^3) = 10; every step is ordinary.
    let mut account = account(limits(0));
    let value = evaluate_integer_pow10_unretained_v2(3, None, &mut account.cursor(), owner)
        .expect("ordinary");
    assert_eq!(value, integer(1_000));
    let cursor = account.cursor();
    assert_eq!(consumed(&cursor, LimitKind::IntegerBits), 10);
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 0);
    assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);
    assert_eq!(cursor.pending(), &owner(1));

    // 10^1024: ten squarings with limbs(k) = ceil(k / 8): operands (1,1) four
    // times, then (2,2) (4,4) (8,8) (16,16) (32,32) (64,64). Four blocks each
    // for the first four and the (2,2) to (16,16) steps = 32; (32,32) has
    // X = 1024 so four cross blocks: 7; (64,64) reaches the Karatsuba bound,
    // C = 516 + 4096 = 4612 bytes, ten capacity blocks, X = 4096 sixteen cross
    // blocks: 28. Total 67 W. bits(10^1024) = floor(1024 log2 10) + 1 = 3402.
    let mut exact = account_with_work(67);
    let value = evaluate_integer_pow10_unretained_v2(1024, None, &mut exact.cursor(), owner_at(68))
        .expect("bulk");
    assert_eq!(value, Integer::power_of_ten(1024));
    let cursor = exact.cursor();
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 67);
    assert_eq!(consumed(&cursor, LimitKind::IntegerBits), 3_402);
    assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);
    assert_eq!(cursor.pending(), &owner(68));

    let mut short = account_with_work(66);
    let failure =
        evaluate_integer_pow10_unretained_v2(1024, None, &mut short.cursor(), owner_at(68));
    let Err(IntegerPowV2Error::Admission(AdmissionResult::Denied(denial))) = failure else {
        panic!("66 W cannot pay 67 grants");
    };
    assert_eq!(denial.denied.counter, Counter::Work);
    assert_eq!(denial.event.stream_ordinal, 67);
    assert_eq!(consumed(&short.cursor(), LimitKind::WorkUnits), 66);
}

fn account_with_work(work: u64) -> SelectedAccount {
    account(limits(work))
}

/// A descriptor source that insists the owner's event is exactly `ordinal`.
fn owner_at(expected: u64) -> impl FnMut(u64) -> EventDescriptor {
    move |ordinal| {
        assert_eq!(ordinal, expected);
        owner(ordinal)
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn the_size_gate_is_exact_and_one_short_denies_before_any_work() {
    // bits(10^1024) = 3402.
    let mut exact = limits(67);
    exact.integer_bits = 3_402;
    let mut account = account(exact);
    evaluate_integer_pow10_unretained_v2(1024, None, &mut account.cursor(), owner_at(68))
        .expect("exact size");

    let mut short = limits(67);
    short.integer_bits = 3_401;
    let mut account = self::account(short);
    let failure =
        evaluate_integer_pow10_unretained_v2(1024, None, &mut account.cursor(), owner_at(68));
    let Err(IntegerPowV2Error::Preflight(PreflightStop::Denied(denial))) = failure else {
        panic!("one bit short is denied by the size gate");
    };
    assert_eq!(denial.denied.counter, Counter::Size(LimitKind::IntegerBits));
    assert_eq!(denial.denied.next, 3_402);
    let cursor = account.cursor();
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 0);
    assert_eq!(cursor.pending().stream_ordinal, 0);
}

#[test]
#[trace("FR-418-AC-2")]
fn the_domain_size_is_the_last_grant_when_a_bound_is_given() {
    let bound = IntegerInterval::new(integer(0), integer(1_000)).unwrap();
    let (inside, mut account) =
        pow_unretained(&integer(3), &integer(5), Some(&bound), limits(0), 2);
    assert_eq!(inside.unwrap(), integer(243));
    let cursor = account.cursor();
    assert_eq!(consumed(&cursor, LimitKind::ValueOccurrences), 3);
    assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);
    assert_eq!(cursor.pending(), &owner(2));

    // The domain S names the owner's event before the value is checked, so the
    // descriptor is requested even though a refusal leaves the cursor at S.
    let (outside, mut account) =
        pow_unretained(&integer(3), &integer(7), Some(&bound), limits(0), 2);
    assert_eq!(outside, Err(IntegerPowV2Error::DomainRefused));
    let cursor = account.cursor();
    assert_eq!(consumed(&cursor, LimitKind::ValueOccurrences), 2);
    assert_eq!(cursor.pending().stream_ordinal, 1);
}

#[test]
#[trace("FR-418-AC-2")]
fn cancellation_before_the_first_grant_leaves_the_cursor_unmoved() {
    let cancel = Cancel::new();
    cancel.cancel(CancelCause::Requested);
    let mut account = account(limits(24)).with_cancel(cancel);
    let failure = evaluate_integer_pow_unretained_v2(
        &integer(FULL_LIMB),
        &integer(19),
        None,
        &mut account.cursor(),
        owner,
    );
    assert!(matches!(
        failure,
        Err(IntegerPowV2Error::Preflight(PreflightStop::Cancelled(_)))
    ));
    let cursor = account.cursor();
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 0);
    assert_eq!(cursor.pending().stream_ordinal, 0);
}

#[test]
#[trace("FR-418-AC-2")]
fn the_retaining_power_is_the_unretained_power_plus_one_result() {
    let base = integer(FULL_LIMB);
    for (exponent, work) in [(5, 0), (19, 24), (45, 33)] {
        let mut retaining = account(limits(work));
        let value = evaluate_integer_pow_v2(
            &base,
            &integer(exponent),
            None,
            &mut retaining.cursor(),
            |n| event(EventKind::Span, n, None),
        )
        .expect("retaining");
        let (unretained, mut account) =
            pow_unretained(&base, &integer(exponent), None, limits(work), work + 1);
        assert_eq!(unretained.unwrap(), value);
        for kind in [
            LimitKind::WorkUnits,
            LimitKind::IntegerBits,
            LimitKind::ValueOccurrences,
        ] {
            assert_eq!(
                consumed(&account.cursor(), kind),
                consumed(&retaining.cursor(), kind),
                "{kind:?}"
            );
        }
        assert_eq!(consumed(&retaining.cursor(), LimitKind::ResultUnits), 1);
        assert_eq!(consumed(&account.cursor(), LimitKind::ResultUnits), 0);
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn the_owner_retains_a_power_once_at_the_event_after_the_last_grant() {
    let mut account = account(limits(24));
    let value = evaluate_integer_pow_unretained_v2(
        &integer(FULL_LIMB),
        &integer(19),
        None,
        &mut account.cursor(),
        owner_at(25),
    )
    .expect("bulk");
    assert_eq!(value, integer(FULL_LIMB).pow(&integer(19)));
    let mut cursor = account.cursor();
    owner_retains(&mut cursor, 26);
    assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 1);
}

fn power_of_two(exponent: usize) -> Integer {
    Integer::from_big(BigInt::one() << exponent)
}

fn arithmetic_start(operation: IntegerArithmetic<'_>) -> EventDescriptor {
    match integer_arithmetic_unretained_v2_schedule(operation)
        .expect("schedule")
        .first_event
    {
        Some(kind) => event(kind, 0, Some(0)),
        None => size_event(0),
    }
}

fn arithmetic_unretained(
    operation: IntegerArithmetic<'_>,
    bound: Option<&IntegerInterval>,
    limits: ScalarLimits,
    after: u64,
) -> (Result<Integer, IntegerV2Error>, SelectedAccount) {
    let mut account = SelectedAccount::new(limits, arithmetic_start(operation)).expect("account");
    let result = evaluate_integer_arithmetic_unretained_v2(
        operation,
        bound,
        &mut account.cursor(),
        owner(after),
    );
    (result, account)
}

fn arithmetic_limits(work: u64) -> ScalarLimits {
    limits(work)
}

/// The ordinal of the owner's event after an arithmetic operation of `work`
/// grants: a bulk operation's first grant is at the pending ordinal 0, so its
/// last is `work - 1`; an ordinary one makes one grant at ordinal 0.
fn after_arithmetic(work: u64) -> u64 {
    work.max(1)
}

#[test]
#[trace("FR-418-AC-2")]
fn ordinary_arithmetic_pays_only_the_size_gate() {
    // 6 * 7: bits 3 and 3, product bound 6, one S grant, no W, no R.
    let (six, seven) = (integer(6), integer(7));
    let operation = IntegerArithmetic::Multiply(&six, &seven);
    let schedule = integer_arithmetic_unretained_v2_schedule(operation).unwrap();
    assert_eq!((schedule.work_grants, schedule.first_event), (0, None));
    let (result, mut account) = arithmetic_unretained(operation, None, arithmetic_limits(0), 1);
    assert_eq!(result.unwrap(), integer(42));
    let cursor = account.cursor();
    assert_eq!(consumed(&cursor, LimitKind::IntegerBits), 6);
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 0);
    assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);
    assert_eq!(cursor.pending(), &owner(1));

    // Add: bits max(7, 3) + 1 = 8. Negate: bits(100) = 7.
    let hundred = integer(100);
    let operation = IntegerArithmetic::Add(&hundred, &seven);
    let (result, mut account) = arithmetic_unretained(operation, None, arithmetic_limits(0), 1);
    assert_eq!(result.unwrap(), integer(107));
    assert_eq!(consumed(&account.cursor(), LimitKind::IntegerBits), 8);
    let operation = IntegerArithmetic::Negate(&hundred);
    let (result, mut account) = arithmetic_unretained(operation, None, arithmetic_limits(0), 1);
    assert_eq!(result.unwrap(), integer(-100));
    assert_eq!(consumed(&account.cursor(), LimitKind::IntegerBits), 7);
}

#[test]
#[trace("FR-418-AC-2")]
fn linear_arithmetic_is_ordinary_at_fifty_limbs_and_bulk_at_fifty_one() {
    // L limbs: envelope 5L + 6 updates, capacity 4(L + 1) bytes. L = 50 gives
    // 256 updates and 204 bytes: ordinary. L = 51 gives 261 updates: one
    // capacity block and ceil(261 / 256) = 2 compute blocks, 3 W.
    let one = integer(1);
    let fifty = power_of_two(1_599);
    let operation = IntegerArithmetic::Add(&fifty, &one);
    assert_eq!(fifty.magnitude_bits(), 1_600);
    assert_eq!(
        integer_arithmetic_unretained_v2_schedule(operation)
            .unwrap()
            .work_grants,
        0
    );

    let fifty_one = power_of_two(1_600);
    let operation = IntegerArithmetic::Add(&fifty_one, &one);
    let schedule = integer_arithmetic_unretained_v2_schedule(operation).unwrap();
    assert_eq!(schedule.work_grants, 3);
    assert_eq!(
        schedule.first_event,
        Some(EventKind::BulkCapacity(
            BulkPhase::IntegerArithmeticCapacity
        ))
    );
    let (result, mut account) = arithmetic_unretained(operation, None, arithmetic_limits(3), 3);
    assert_eq!(result.unwrap(), power_of_two(1_600).add(&integer(1)));
    let cursor = account.cursor();
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 3);
    assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);
    // bits(2^1600) = 1601; the sum needs 1602.
    assert_eq!(consumed(&cursor, LimitKind::IntegerBits), 1_602);
    assert_eq!(cursor.pending(), &owner(3));

    let (short, mut account) = arithmetic_unretained(operation, None, arithmetic_limits(2), 3);
    let Err(IntegerV2Error::Admission(AdmissionResult::Denied(denial))) = short else {
        panic!("2 W cannot pay 3 grants");
    };
    assert_eq!(
        denial.event.kind,
        EventKind::BulkCompute(BulkPhase::IntegerArithmeticCompute)
    );
    assert_eq!(denial.event.phase_block, Some(1));
    assert_eq!(denial.event.stream_ordinal, 2);
    assert_eq!(consumed(&account.cursor(), LimitKind::WorkUnits), 2);

    // L = 128 limbs: 516 bytes, two capacity blocks; 646 updates, three
    // compute blocks: 5 W. 2^4070 has 4071 bits, 128 limbs.
    let wide = power_of_two(4_070);
    let operation = IntegerArithmetic::Subtract(&wide, &one);
    assert_eq!(
        integer_arithmetic_unretained_v2_schedule(operation)
            .unwrap()
            .work_grants,
        5
    );
    let (result, _) = arithmetic_unretained(operation, None, arithmetic_limits(5), 5);
    assert_eq!(result.unwrap(), power_of_two(4_070).sub(&integer(1)));
}

#[test]
#[trace("FR-418-AC-2")]
fn multiply_is_ordinary_at_fourteen_limbs_and_bulk_at_fifteen() {
    // n = m = 14: A = 29, X = 196, 2A + X = 254 updates, 116 bytes: ordinary.
    // n = m = 15: A = 31, X = 225, 287 updates: one block per phase, 4 W.
    // n = m = 17: A = 35, X = 289 needs two cross blocks: 5 W.
    let cases = [(440, 0_u64), (450, 4), (520, 5)];
    for (exponent, work) in cases {
        let factor = power_of_two(exponent);
        let operation = IntegerArithmetic::Multiply(&factor, &factor);
        let schedule = integer_arithmetic_unretained_v2_schedule(operation).unwrap();
        assert_eq!(schedule.work_grants, work, "2^{exponent}");
        let (result, mut account) = arithmetic_unretained(
            operation,
            None,
            arithmetic_limits(work),
            after_arithmetic(work),
        );
        assert_eq!(result.unwrap(), power_of_two(2 * exponent), "2^{exponent}");
        let cursor = account.cursor();
        assert_eq!(consumed(&cursor, LimitKind::WorkUnits), work);
        assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);
        assert_eq!(
            consumed(&cursor, LimitKind::IntegerBits),
            2 * (exponent as u64 + 1)
        );

        if work > 0 {
            let (short, _) =
                arithmetic_unretained(operation, None, arithmetic_limits(work - 1), work);
            let Err(IntegerV2Error::Admission(AdmissionResult::Denied(denial))) = short else {
                panic!("one W short must deny");
            };
            assert_eq!(
                denial.event.kind,
                EventKind::BulkCompute(BulkPhase::MultiplyFinish)
            );
            assert_eq!(denial.event.stream_ordinal, work - 1);
        }
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn multiply_is_ordinary_at_exactly_256_updates_and_bulk_at_257() {
    // n x m limbs: A = n + m + 1, X = n m, envelope 2A + X = (n + 2)(m + 2) - 2.
    // 1 x 84: 3 * 86 - 2 = 256 updates, 344 bytes: ordinary.
    // 5 x 35: 7 * 37 - 2 = 257 updates, 164 bytes: one block per phase, 4 W.
    // 1 x 85: 3 * 87 - 2 = 259 updates, 4 W.
    let cases = [(31, 2_687, 0_u64), (159, 1_119, 4), (31, 2_719, 4)];
    for (left, right, work) in cases {
        let (left, right) = (power_of_two(left), power_of_two(right));
        let operation = IntegerArithmetic::Multiply(&left, &right);
        let schedule = integer_arithmetic_unretained_v2_schedule(operation).unwrap();
        assert_eq!(
            schedule.work_grants,
            work,
            "{} x {}",
            left.magnitude_bits(),
            right.magnitude_bits()
        );
        let (result, mut account) = arithmetic_unretained(
            operation,
            None,
            arithmetic_limits(work),
            after_arithmetic(work),
        );
        assert_eq!(result.unwrap(), left.mul(&right));
        assert_eq!(consumed(&account.cursor(), LimitKind::WorkUnits), work);
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn arithmetic_values_equal_integer_reference_arithmetic() {
    let big = Integer::from_big((BigInt::one() << 700) - 12_345);
    let negative = Integer::from_big(-(BigInt::one() << 650usize) - 99);
    let small = integer(-7);
    let zero = integer(0);
    let cases = [
        (IntegerArithmetic::Add(&big, &negative), big.add(&negative)),
        (
            IntegerArithmetic::Subtract(&negative, &big),
            negative.sub(&big),
        ),
        (
            IntegerArithmetic::Multiply(&big, &negative),
            big.mul(&negative),
        ),
        (
            IntegerArithmetic::Multiply(&small, &negative),
            small.mul(&negative),
        ),
        (IntegerArithmetic::Multiply(&zero, &big), zero.mul(&big)),
        (IntegerArithmetic::Negate(&negative), negative.neg()),
        (IntegerArithmetic::Add(&small, &small), small.add(&small)),
        (IntegerArithmetic::Multiply(&small, &small), integer(49)),
    ];
    for (operation, expected) in cases {
        let work = integer_arithmetic_unretained_v2_schedule(operation)
            .unwrap()
            .work_grants;
        let (result, _) = arithmetic_unretained(
            operation,
            None,
            arithmetic_limits(work),
            after_arithmetic(work),
        );
        assert_eq!(result.unwrap(), expected);
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn arithmetic_grants_equal_the_retaining_entry_minus_its_result() {
    let wide = power_of_two(520);
    let narrow = integer(-3);
    let sum_operand = power_of_two(1_600);
    let cases = [
        IntegerArithmetic::Multiply(&integer(6), &integer(7)),
        IntegerArithmetic::Multiply(&wide, &wide),
        IntegerArithmetic::Multiply(&wide, &narrow),
        IntegerArithmetic::Add(&sum_operand, &narrow),
        IntegerArithmetic::Subtract(&narrow, &sum_operand),
        IntegerArithmetic::Negate(&sum_operand),
        IntegerArithmetic::Add(&integer(i64::MAX), &integer(1)),
    ];
    for operation in cases {
        let work = integer_arithmetic_unretained_v2_schedule(operation)
            .unwrap()
            .work_grants;
        let (unretained, mut plain) = arithmetic_unretained(
            operation,
            None,
            arithmetic_limits(work),
            after_arithmetic(work),
        );
        let mut retaining =
            SelectedAccount::new(limits(work), arithmetic_start(operation)).unwrap();
        let value = evaluate_integer_arithmetic_v2(
            operation,
            None,
            &mut retaining.cursor(),
            event(EventKind::Span, work + 1, None),
        )
        .expect("retaining");
        assert_eq!(unretained.unwrap(), value);
        for kind in [LimitKind::WorkUnits, LimitKind::IntegerBits] {
            assert_eq!(
                consumed(&plain.cursor(), kind),
                consumed(&retaining.cursor(), kind),
                "{kind:?}"
            );
        }
        assert_eq!(consumed(&retaining.cursor(), LimitKind::ResultUnits), 1);
        assert_eq!(consumed(&plain.cursor(), LimitKind::ResultUnits), 0);
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn the_arithmetic_size_gate_is_exact_and_a_bound_refuses_after_the_grants() {
    let (six, seven) = (integer(6), integer(7));
    let operation = IntegerArithmetic::Multiply(&six, &seven);
    let mut exact = limits(0);
    exact.integer_bits = 6;
    assert!(arithmetic_unretained(operation, None, exact, 1).0.is_ok());
    let mut short = limits(0);
    short.integer_bits = 5;
    let (failure, mut account) = arithmetic_unretained(operation, None, short, 1);
    let Err(IntegerV2Error::Preflight(PreflightStop::Denied(denial))) = failure else {
        panic!("one bit short is denied by the size gate");
    };
    assert_eq!(denial.denied.counter, Counter::Size(LimitKind::IntegerBits));
    assert_eq!(denial.denied.next, 6);
    assert_eq!(account.cursor().pending(), &size_event(0));

    let bound = IntegerInterval::new(integer(0), integer(41)).unwrap();
    let (failure, mut account) = arithmetic_unretained(operation, Some(&bound), limits(0), 1);
    assert_eq!(failure, Err(IntegerV2Error::DomainRefused));
    assert_eq!(consumed(&account.cursor(), LimitKind::IntegerBits), 0);

    let wide = power_of_two(450);
    let operation = IntegerArithmetic::Multiply(&wide, &wide);
    let bound = IntegerInterval::new(integer(0), integer(1)).unwrap();
    let (failure, mut account) = arithmetic_unretained(operation, Some(&bound), limits(4), 4);
    assert_eq!(failure, Err(IntegerV2Error::DomainRefused));
    let cursor = account.cursor();
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 4);
    assert_eq!(cursor.pending(), &owner(4));
}

#[test]
#[trace("FR-418-AC-2")]
fn the_pending_event_kind_is_never_compared_only_the_ordinal() {
    // A caller learns that an operation is bulk only after its predecessor
    // ran, so the pending event may be of any kind at the right ordinal.
    let wide = power_of_two(450);
    let operation = IntegerArithmetic::Multiply(&wide, &wide);
    for pending in [
        size_event(0),
        owner(0),
        event(EventKind::Span, 0, None),
        event(
            EventKind::BulkCompute(BulkPhase::IntegerDivision),
            0,
            Some(3),
        ),
    ] {
        let mut account = SelectedAccount::new(limits(4), pending).unwrap();
        let value = evaluate_integer_arithmetic_unretained_v2(
            operation,
            None,
            &mut account.cursor(),
            owner(4),
        )
        .unwrap();
        assert_eq!(value, power_of_two(900));
        let cursor = account.cursor();
        assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 4);
        assert_eq!(cursor.pending(), &owner(4));
    }

    // An ordinary operation records its one grant as a size event wherever the
    // cursor is.
    let (six, seven) = (integer(6), integer(7));
    let ordinary = IntegerArithmetic::Multiply(&six, &seven);
    let mut account = SelectedAccount::new(limits(0), owner(0)).unwrap();
    evaluate_integer_arithmetic_unretained_v2(ordinary, None, &mut account.cursor(), owner(1))
        .unwrap();
    assert_eq!(account.cursor().pending(), &owner(1));

    // Only the ordinal is checked: a next event at the wrong ordinal is invalid.
    let mut account = SelectedAccount::new(limits(0), owner(0)).unwrap();
    let failure =
        evaluate_integer_arithmetic_unretained_v2(ordinary, None, &mut account.cursor(), owner(5));
    assert!(matches!(
        failure,
        Err(IntegerV2Error::Preflight(PreflightStop::Invalid(_)))
    ));
}

#[test]
#[trace("FR-418-AC-2")]
fn bulk_arithmetic_cancels_cleanly() {
    let wide = power_of_two(450);
    let operation = IntegerArithmetic::Multiply(&wide, &wide);
    let cancel = Cancel::new();
    cancel.cancel(CancelCause::Requested);
    let mut account = SelectedAccount::new(limits(4), arithmetic_start(operation))
        .unwrap()
        .with_cancel(cancel);
    let failure =
        evaluate_integer_arithmetic_unretained_v2(operation, None, &mut account.cursor(), owner(4));
    assert!(matches!(
        failure,
        Err(IntegerV2Error::Preflight(PreflightStop::Cancelled(_)))
    ));
    assert_eq!(consumed(&account.cursor(), LimitKind::WorkUnits), 0);
}

/// The descriptor of stream ordinal `ordinal` for a division whose first
/// event after the size gate is `first`: `capacity` capacity blocks, then
/// `compute` compute blocks, then the `tail` events.
fn division_stream(
    first: u64,
    capacity: u64,
    compute: u64,
    tail: &'static [EventKind],
) -> impl FnMut(u64) -> EventDescriptor {
    move |ordinal| {
        let index = ordinal.checked_sub(first).expect("after the size gate");
        if index < capacity {
            event(
                EventKind::BulkCapacity(BulkPhase::IntegerDivisionCapacity),
                ordinal,
                Some(index),
            )
        } else if index < capacity + compute {
            event(
                EventKind::BulkCompute(BulkPhase::IntegerDivision),
                ordinal,
                Some(index - capacity),
            )
        } else {
            let kind = tail[(index - capacity - compute) as usize];
            event(kind, ordinal, None)
        }
    }
}

const DOMAIN_THEN_OWNER: &[EventKind] = &[EventKind::ScalarSize, EventKind::ResultRetention];

fn divide_unretained(
    dividend: &Integer,
    divisor: &Integer,
    domain: &IntegerDomain,
    limits: ScalarLimits,
    capacity: u64,
    compute: u64,
) -> (Result<Integer, DivisionV2Error>, SelectedAccount) {
    let mut account = account(limits);
    let result = evaluate_integer_division_unretained_v2(
        DivisionProfile::Floor,
        DivisionMember::Quotient,
        dividend,
        divisor,
        domain,
        &mut account.cursor(),
        division_stream(1, capacity, compute, DOMAIN_THEN_OWNER),
    );
    (result, account)
}

#[test]
#[trace("FR-396-AC-11", "FR-418-AC-2")]
fn an_ordinary_division_pays_two_size_gates_and_no_result() {
    // 100 / 7: bits 7, one S then the domain S; quotient 14.
    let (result, mut account) = divide_unretained(
        &integer(100),
        &integer(7),
        &IntegerDomain::Mathematical,
        limits(0),
        0,
        0,
    );
    assert_eq!(result.unwrap(), integer(14));
    let cursor = account.cursor();
    assert_eq!(consumed(&cursor, LimitKind::IntegerBits), 7);
    assert_eq!(consumed(&cursor, LimitKind::ValueOccurrences), 3);
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 0);
    assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);
    assert_eq!(cursor.pending(), &owner(2));
    let schedule = integer_division_unretained_v2_schedule(&integer(100), &integer(7)).unwrap();
    assert_eq!(schedule.work_grants(), 0);
}

#[test]
#[trace("FR-396-AC-11", "FR-418-AC-2")]
fn bulk_division_schedules_are_hand_counted() {
    // limbs L, digits D = ceil(L / 2): compute = D(2D + 4) + 36L + 64 updates,
    // capacity = 16D + 8L + 24 bytes. L = 4 (97..128 bits): 16 + 144 + 64 =
    // 224 updates: ordinary. L = 5 (129..160 bits): D = 3, 30 + 180 + 64 = 274
    // updates and 112 bytes: no capacity block, two compute blocks. L = 31
    // (961..992 bits): D = 16, 576 + 1116 + 64 = 1756 updates (7 blocks) and
    // 256 + 248 + 24 = 528 bytes (2 capacity blocks): 9 W.
    let three = integer(3);
    for (exponent, capacity, compute) in [(100, 0, 0), (140, 0, 2), (970, 2, 7)] {
        let dividend = power_of_two(exponent);
        let schedule = integer_division_unretained_v2_schedule(&dividend, &three).unwrap();
        assert_eq!(
            (schedule.capacity_blocks, schedule.compute_blocks),
            (capacity, compute),
            "2^{exponent}"
        );
    }

    // 2^970 / 3: S at 0, nine grants at 1..=9, the domain S pending at 10, the
    // owner's event at 11.
    let dividend = power_of_two(970);
    let (result, mut account) = divide_unretained(
        &dividend,
        &three,
        &IntegerDomain::Mathematical,
        limits(9),
        2,
        7,
    );
    assert_eq!(
        result.unwrap(),
        Integer::from_big((BigInt::one() << 970) / 3)
    );
    let cursor = account.cursor();
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 9);
    assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);
    assert_eq!(consumed(&cursor, LimitKind::IntegerBits), 971);
    assert_eq!(cursor.pending(), &owner(11));

    let (short, mut account) = divide_unretained(
        &dividend,
        &three,
        &IntegerDomain::Mathematical,
        limits(8),
        2,
        7,
    );
    let Err(DivisionV2Error::Admission(AdmissionResult::Denied(denial))) = short else {
        panic!("8 W cannot pay 9 grants");
    };
    assert_eq!(
        denial.event.kind,
        EventKind::BulkCompute(BulkPhase::IntegerDivision)
    );
    assert_eq!(denial.event.phase_block, Some(6));
    assert_eq!(denial.event.stream_ordinal, 9);
    assert_eq!(consumed(&account.cursor(), LimitKind::WorkUnits), 8);
}

#[test]
#[trace("FR-396-AC-11", "FR-418-AC-2")]
fn the_division_size_gate_is_exact_and_the_domain_refuses_after_the_grants() {
    let dividend = power_of_two(140);
    let three = integer(3);
    let mut exact = limits(2);
    exact.integer_bits = 141;
    assert!(
        divide_unretained(&dividend, &three, &IntegerDomain::Mathematical, exact, 0, 2)
            .0
            .is_ok()
    );
    let mut short = limits(2);
    short.integer_bits = 140;
    let (failure, mut account) =
        divide_unretained(&dividend, &three, &IntegerDomain::Mathematical, short, 0, 2);
    let Err(DivisionV2Error::Preflight(PreflightStop::Denied(denial))) = failure else {
        panic!("one bit short is denied by the size gate");
    };
    assert_eq!(denial.denied.next, 141);
    assert_eq!(consumed(&account.cursor(), LimitKind::WorkUnits), 0);

    let domain = IntegerDomain::Bounded(IntegerInterval::new(integer(0), integer(10)).unwrap());
    let (failure, mut account) = divide_unretained(&dividend, &three, &domain, limits(2), 0, 2);
    assert!(matches!(
        failure,
        Err(DivisionV2Error::Refused(
            Refusal::DivisionOutOfDomain { .. }
        ))
    ));
    let cursor = account.cursor();
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 2);
    assert_eq!(cursor.pending().kind, EventKind::ScalarSize);
    assert_eq!(cursor.pending().stream_ordinal, 3);

    let (failure, _) = divide_unretained(
        &integer(1),
        &integer(0),
        &IntegerDomain::Mathematical,
        limits(0),
        0,
        0,
    );
    assert!(matches!(failure, Err(DivisionV2Error::Undefined(_))));
}

#[test]
#[trace("FR-396-AC-11", "FR-418-AC-2")]
fn division_and_modulo_values_equal_the_integer_reference() {
    let dividend = Integer::from_big(-(BigInt::one() << 300usize) - 12_345);
    let divisor = integer(1_000_003);
    let nonzero = NonZeroInteger::try_from(&divisor).unwrap();
    let schedule = integer_division_unretained_v2_schedule(&dividend, &divisor).unwrap();
    let (capacity, compute) = (schedule.capacity_blocks, schedule.compute_blocks);
    let work = schedule.work_grants();
    let owner_ordinal = work + 2;

    let mut floor = account(limits(work));
    let quotient = evaluate_integer_division_unretained_v2(
        DivisionProfile::Floor,
        DivisionMember::Quotient,
        &dividend,
        &divisor,
        &IntegerDomain::Mathematical,
        &mut floor.cursor(),
        division_stream(1, capacity, compute, DOMAIN_THEN_OWNER),
    )
    .unwrap();
    assert_eq!(quotient, dividend.div_mod_floor(nonzero).0);

    let mut truncating = account(limits(work));
    let remainder = evaluate_integer_division_unretained_v2(
        DivisionProfile::Truncating,
        DivisionMember::Remainder,
        &dividend,
        &divisor,
        &IntegerDomain::Mathematical,
        &mut truncating.cursor(),
        division_stream(1, capacity, compute, DOMAIN_THEN_OWNER),
    )
    .unwrap();
    assert_eq!(remainder, dividend.div_rem_truncating(nonzero).1);

    let mut euclidean = account(limits(work));
    let modulus = evaluate_integer_modulo_unretained_v2(
        &dividend,
        &divisor,
        &IntegerDomain::Mathematical,
        &mut euclidean.cursor(),
        division_stream(1, capacity, compute, DOMAIN_THEN_OWNER),
    )
    .unwrap();
    // A positive divisor makes the Euclidean remainder the floor remainder.
    assert_eq!(modulus, dividend.div_mod_floor(nonzero).1);
    assert_eq!(euclidean.cursor().pending().stream_ordinal, owner_ordinal);
}

/// The owner names only its own next event, a `Span` at whatever ordinal is
/// asked for; the bulk blocks take their kind and phase from the schedule and
/// only the ordinal is the owner's. 2^970 / 3 (nine bulk grants, `2` capacity
/// and `7` compute blocks) completes with 9 W and one result unit: the size
/// gate at 0, the blocks at 1 to 9, the domain gate at 10, the retention at
/// 11, and the stream ends at 12.
#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn a_bulk_division_takes_only_the_ordinal_of_an_opaque_owner_descriptor() {
    let dividend = power_of_two(970);
    let mut retaining = account(limits(9));
    let quotient = evaluate_integer_division_v2(
        DivisionProfile::Floor,
        DivisionMember::Quotient,
        &dividend,
        &integer(3),
        &IntegerDomain::Mathematical,
        &mut retaining.cursor(),
        |ordinal| event(EventKind::Span, ordinal, None),
    )
    .unwrap();
    assert_eq!(quotient, Integer::from_big((BigInt::one() << 970) / 3));
    let cursor = retaining.cursor();
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 9);
    assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 1);
    assert_eq!(cursor.pending(), &event(EventKind::Span, 12, None));
}

#[test]
#[trace("FR-396-AC-11", "FR-418-AC-2")]
fn the_retaining_division_and_modulo_pay_the_same_grants_plus_one_result() {
    let dividend = power_of_two(970);
    let divisor = integer(3);
    let mut retaining = account(limits(9));
    let quotient = evaluate_integer_division_v2(
        DivisionProfile::Floor,
        DivisionMember::Quotient,
        &dividend,
        &divisor,
        &IntegerDomain::Mathematical,
        &mut retaining.cursor(),
        division_stream(
            1,
            2,
            7,
            &[
                EventKind::ScalarSize,
                EventKind::ResultRetention,
                EventKind::Span,
            ],
        ),
    )
    .unwrap();
    let (unretained, mut plain) = divide_unretained(
        &dividend,
        &divisor,
        &IntegerDomain::Mathematical,
        limits(9),
        2,
        7,
    );
    assert_eq!(unretained.unwrap(), quotient);
    for kind in [
        LimitKind::WorkUnits,
        LimitKind::IntegerBits,
        LimitKind::ValueOccurrences,
    ] {
        assert_eq!(
            consumed(&plain.cursor(), kind),
            consumed(&retaining.cursor(), kind),
            "{kind:?}"
        );
    }
    assert_eq!(consumed(&retaining.cursor(), LimitKind::ResultUnits), 1);
    assert_eq!(consumed(&plain.cursor(), LimitKind::ResultUnits), 0);
    // The domain S is at 10, the result retention at 11 and the stream ends at 12.
    assert_eq!(retaining.cursor().pending().stream_ordinal, 12);

    let mut modulo = account(limits(0));
    let remainder = evaluate_integer_modulo_v2(
        &integer(100),
        &integer(7),
        &IntegerDomain::Mathematical,
        &mut modulo.cursor(),
        division_stream(
            1,
            0,
            0,
            &[
                EventKind::ScalarSize,
                EventKind::ResultRetention,
                EventKind::Span,
            ],
        ),
    )
    .unwrap();
    assert_eq!(remainder, integer(2));
    assert_eq!(consumed(&modulo.cursor(), LimitKind::ResultUnits), 1);
}

#[test]
#[trace("FR-396-AC-11", "FR-418-AC-2", "FR-418-AC-4")]
fn power_of_ten_multiply_divide_then_one_owner_retention_costs_one_result() {
    // x * 10^40 / 7 for x = 12345.
    //  pow10: 10^40 has 133 bits; every multiply step is ordinary (65 updates),
    //         so one S and no W.
    //  multiply: bits 14 and 133, ordinary (n = 1, m = 5): one S of 147 bits.
    //  divide: operands of at most 147 bits are 5 limbs, D = 3: 274 updates and
    //         112 bytes, so two compute blocks, 2 W.
    // Stream: pow S at 0; multiply at 1; division S at 2; compute blocks at 3
    // and 4; the domain S at 5; the owner's retention at 6.
    let x = integer(12_345);
    let seven = integer(7);
    let mut account = account(limits(2));
    let mut cursor = account.cursor();

    let power = evaluate_integer_pow10_unretained_v2(40, None, &mut cursor, size_event_at(1))
        .expect("pow10");
    assert_eq!(cursor.pending(), &size_event(1));
    let product = evaluate_integer_arithmetic_unretained_v2(
        IntegerArithmetic::Multiply(&x, &power),
        None,
        &mut cursor,
        size_event(2),
    )
    .expect("multiply");
    assert_eq!(cursor.pending(), &size_event(2));
    let quotient = evaluate_integer_division_unretained_v2(
        DivisionProfile::Floor,
        DivisionMember::Quotient,
        &product,
        &seven,
        &IntegerDomain::Mathematical,
        &mut cursor,
        division_stream(3, 0, 2, DOMAIN_THEN_OWNER),
    )
    .expect("divide");
    assert_eq!(cursor.pending(), &owner(6));
    let expected = Integer::from_big(BigInt::from(12_345) * BigInt::from(10).pow(40) / 7);
    assert_eq!(quotient, expected);
    assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 2);
    assert_eq!(consumed(&cursor, LimitKind::IntegerBits), 147);

    owner_retains(&mut cursor, 7);
    assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 1);

    // The retaining entries charge one result unit for each of the three.
    let mut retaining = SelectedAccount::new(limits(2), size_event(0)).unwrap();
    let mut cursor = retaining.cursor();
    let power = evaluate_integer_pow_v2(&integer(10), &integer(40), None, &mut cursor, |n| {
        event(EventKind::ResultRetention, n, None)
    })
    .expect("pow");
    let product = evaluate_integer_arithmetic_v2(
        IntegerArithmetic::Multiply(&x, &power),
        None,
        &mut cursor,
        size_event(3),
    )
    .expect("multiply");
    let quotient = evaluate_integer_division_v2(
        DivisionProfile::Floor,
        DivisionMember::Quotient,
        &product,
        &seven,
        &IntegerDomain::Mathematical,
        &mut cursor,
        division_stream(
            4,
            0,
            2,
            &[
                EventKind::ScalarSize,
                EventKind::ResultRetention,
                EventKind::Span,
            ],
        ),
    )
    .expect("divide");
    assert_eq!(quotient, expected);
    assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 3);
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 2);
}

fn size_event_at(expected: u64) -> impl FnMut(u64) -> EventDescriptor {
    move |ordinal| {
        assert_eq!(ordinal, expected);
        size_event(ordinal)
    }
}

fn divide_pair(
    dividend: &Integer,
    divisor: &Integer,
    domain: &IntegerDomain,
    limits: ScalarLimits,
    capacity: u64,
    compute: u64,
) -> (Result<(Integer, Integer), DivisionV2Error>, SelectedAccount) {
    const TAIL: &[EventKind] = &[
        EventKind::ScalarSize,
        EventKind::ScalarSize,
        EventKind::ResultRetention,
    ];
    let mut account = account(limits);
    let result = evaluate_integer_division_pair_unretained_v2(
        DivisionProfile::Floor,
        dividend,
        divisor,
        domain,
        &mut account.cursor(),
        division_stream(1, capacity, compute, TAIL),
    );
    (result, account)
}

#[test]
#[trace("FR-396-AC-11", "FR-418-AC-2")]
fn a_division_pair_pays_one_schedule_and_a_domain_size_per_member() {
    // 2^970 / 3: 9 W once (not 18), the size gate once, then two domain S.
    // S at 0, grants 1..=9, domain S at 10 and 11, the owner's event at 12.
    let dividend = power_of_two(970);
    let divisor = integer(3);
    let (result, mut account) = divide_pair(
        &dividend,
        &divisor,
        &IntegerDomain::Mathematical,
        limits(9),
        2,
        7,
    );
    let (quotient, remainder) = result.unwrap();
    let nonzero = NonZeroInteger::try_from(&divisor).unwrap();
    assert_eq!((quotient, remainder), dividend.div_mod_floor(nonzero));
    let cursor = account.cursor();
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 9);
    assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);
    assert_eq!(consumed(&cursor, LimitKind::IntegerBits), 971);
    assert_eq!(consumed(&cursor, LimitKind::ValueOccurrences), 3);
    assert_eq!(cursor.pending(), &owner(12));

    let (short, mut account) = divide_pair(
        &dividend,
        &divisor,
        &IntegerDomain::Mathematical,
        limits(8),
        2,
        7,
    );
    let Err(DivisionV2Error::Admission(AdmissionResult::Denied(denial))) = short else {
        panic!("8 W cannot pay 9 grants");
    };
    assert_eq!(denial.event.stream_ordinal, 9);
    assert_eq!(consumed(&account.cursor(), LimitKind::WorkUnits), 8);

    // Two single-member divisions pay the schedule twice.
    let (quotient_only, mut first) = divide_unretained(
        &dividend,
        &divisor,
        &IntegerDomain::Mathematical,
        limits(9),
        2,
        7,
    );
    assert!(quotient_only.is_ok());
    assert_eq!(consumed(&first.cursor(), LimitKind::WorkUnits), 9);
}

#[test]
#[trace("FR-396-AC-11", "FR-418-AC-2")]
fn a_division_pair_refuses_the_member_outside_the_domain() {
    let (hundred, seven) = (integer(100), integer(7));
    // 100 / 7 = 14 remainder 2: S at 0, quotient domain S at 1, remainder
    // domain S at 2, owner at 3.
    let domain = |low: i64, high: i64| {
        IntegerDomain::Bounded(IntegerInterval::new(integer(low), integer(high)).unwrap())
    };
    let (result, mut account) = divide_pair(&hundred, &seven, &domain(0, 20), limits(0), 0, 0);
    assert_eq!(result.unwrap(), (integer(14), integer(2)));
    let cursor = account.cursor();
    assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);
    assert_eq!(cursor.pending(), &owner(3));

    let (result, mut account) = divide_pair(&hundred, &seven, &domain(0, 10), limits(0), 0, 0);
    assert!(matches!(
        result,
        Err(DivisionV2Error::Refused(Refusal::DivisionOutOfDomain {
            member: DivisionMember::Quotient,
            ..
        }))
    ));
    assert_eq!(account.cursor().pending().stream_ordinal, 1);

    let (result, mut account) = divide_pair(&hundred, &seven, &domain(3, 20), limits(0), 0, 0);
    assert!(matches!(
        result,
        Err(DivisionV2Error::Refused(Refusal::DivisionOutOfDomain {
            member: DivisionMember::Remainder,
            ..
        }))
    ));
    let cursor = account.cursor();
    assert_eq!(cursor.pending().stream_ordinal, 2);
    assert_eq!(consumed(&cursor, LimitKind::ValueOccurrences), 3);
}

#[test]
#[trace("FR-418-AC-2", "FR-396-AC-11")]
fn power_and_division_accept_any_pending_event_kind() {
    // 2^970 / 3 and (2^32-1)^19 (24 W) from a cursor pending at a Span event.
    let mut account = SelectedAccount::new(limits(24), event(EventKind::Span, 0, None)).unwrap();
    let value = evaluate_integer_pow_unretained_v2(
        &integer(FULL_LIMB),
        &integer(19),
        None,
        &mut account.cursor(),
        owner_at(25),
    )
    .unwrap();
    assert_eq!(value, integer(FULL_LIMB).pow(&integer(19)));
    assert_eq!(consumed(&account.cursor(), LimitKind::WorkUnits), 24);

    let mut account = SelectedAccount::new(limits(9), owner(0)).unwrap();
    let quotient = evaluate_integer_division_unretained_v2(
        DivisionProfile::Floor,
        DivisionMember::Quotient,
        &power_of_two(970),
        &integer(3),
        &IntegerDomain::Mathematical,
        &mut account.cursor(),
        division_stream(1, 2, 7, DOMAIN_THEN_OWNER),
    )
    .unwrap();
    assert_eq!(quotient, Integer::from_big((BigInt::one() << 970usize) / 3));
    let cursor = account.cursor();
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 9);
    assert_eq!(cursor.pending(), &owner(11));
}

#[test]
#[trace("FR-418-AC-2")]
fn a_pre_cancelled_power_stops_before_planning_with_nothing_consumed() {
    let cancel = Cancel::new();
    cancel.cancel(CancelCause::Deadline);
    let mut account = account(limits(24)).with_cancel(cancel);
    let mut planned = false;
    let failure = evaluate_integer_pow_unretained_v2(
        &integer(3),
        &integer(1 << 60),
        None,
        &mut account.cursor(),
        |ordinal| {
            planned = true;
            owner(ordinal)
        },
    );
    let Err(IntegerPowV2Error::Preflight(PreflightStop::Cancelled(status))) = failure else {
        panic!("a cancelled cursor stops before any grant");
    };
    assert_eq!(status.cause, CancelCause::Deadline);
    assert!(!planned, "the owner's descriptor is not requested");
    let cursor = account.cursor();
    for kind in [
        LimitKind::WorkUnits,
        LimitKind::ResultUnits,
        LimitKind::IntegerBits,
        LimitKind::ValueOccurrences,
    ] {
        assert_eq!(consumed(&cursor, kind), 0, "{kind:?}");
    }
    assert_eq!(cursor.pending().stream_ordinal, 0);
}

#[test]
#[trace("FR-418-AC-2")]
fn a_huge_exponent_is_denied_at_the_size_gate_without_long_planning() {
    // 3^(2^60) has more than 2^60 bits; the planner brackets it from sizes
    // alone, so a small IntegerBits limit denies the first S at once.
    let exponent = integer(1 << 60);
    let mut small = limits(u64::MAX);
    small.integer_bits = 1_000_000;
    let mut account = account(small);
    let started = std::time::Instant::now();
    let failure = evaluate_integer_pow_unretained_v2(
        &integer(3),
        &exponent,
        None,
        &mut account.cursor(),
        owner,
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
    let Err(IntegerPowV2Error::Preflight(PreflightStop::Denied(denial))) = failure else {
        panic!("the size gate denies the first S");
    };
    assert_eq!(denial.denied.counter, Counter::Size(LimitKind::IntegerBits));
    assert!(denial.denied.next > 1 << 60);
    let cursor = account.cursor();
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 0);
    assert_eq!(consumed(&cursor, LimitKind::IntegerBits), 0);
    assert_eq!(cursor.pending().stream_ordinal, 0);
}

#[test]
#[trace("FR-396-AC-11", "FR-418-AC-2")]
fn the_division_schedule_pins_the_size_gate_and_total_grants() {
    // 2^970 / 3: 971 bits, 9 W; the size gate, nine blocks, one domain S (or
    // two for the pair) put the owner's event 11 (or 12) ordinals on.
    let schedule =
        integer_division_unretained_v2_schedule(&power_of_two(970), &integer(3)).unwrap();
    assert_eq!(schedule.bits, 971);
    assert_eq!(schedule.work_grants(), 9);
    assert_eq!(schedule.grants(), 11);
    assert_eq!(schedule.pair_grants(), 12);
    let sizes = schedule.first_sizes();
    assert_eq!(
        (sizes[0].kind, sizes[0].amount),
        (LimitKind::IntegerBits, 971)
    );
    assert_eq!(
        (sizes[1].kind, sizes[1].amount),
        (LimitKind::ValueOccurrences, 2)
    );
    // 100 / 7 is ordinary: S and the domain S.
    let ordinary = integer_division_unretained_v2_schedule(&integer(100), &integer(7)).unwrap();
    assert_eq!(
        (ordinary.bits, ordinary.grants(), ordinary.pair_grants()),
        (7, 2, 3)
    );
}
