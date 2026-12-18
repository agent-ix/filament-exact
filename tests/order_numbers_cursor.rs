// SPDX-License-Identifier: AGPL-3.0-or-later
//! Cursor entry point of exact numeric ordering under the one accounting:
//! every operator over integers, rationals and decimals, exact and one-short
//! semantic sizes, hand-pinned bulk work, result retention and cancellation.
//!
//! `OrderedOperands` pairs two numbers of one kind, so an ill-typed pair is
//! unrepresentable and no ill-typed case exists to consume nothing.

use std::cell::Cell;
use std::cmp::Ordering;

use filament_exact::accounting_v2::{
    AdmissionResult, Counter, EventDescriptor, EventKind, EventLocus, PreflightStop,
    SelectedAccount,
};
use filament_exact::{
    decimal_order_v2_schedule, order_numbers_unretained_v2,
    order_numbers_unretained_v2_first_event, order_numbers_unretained_v2_grants, order_numbers_v2,
    order_numbers_v2_first_event, order_numbers_v2_grants, Cancel, CancelCause, Decimal,
    DecimalOrderV2Error, Integer, IntegerV2Error, LimitKind, OrderNumbersV2Error, OrderedOperands,
    OrderingOperator, Rational, RationalV2Error, Reservation, ReservationDenied, ScalarLimits,
};
use ix_trace_rs::trace;
use num_bigint::BigInt;
use num_traits::One;

const OPERATORS: [OrderingOperator; 4] = [
    OrderingOperator::Less,
    OrderingOperator::LessOrEqual,
    OrderingOperator::Greater,
    OrderingOperator::GreaterOrEqual,
];

struct Permit;

impl Reservation for Permit {
    fn reserve(&mut self, _bytes: usize) -> Result<(), ReservationDenied> {
        Ok(())
    }
}

/// Counts the block requests of the kernel.
struct Counting<'a>(&'a Cell<usize>);

impl Reservation for Counting<'_> {
    fn reserve(&mut self, _bytes: usize) -> Result<(), ReservationDenied> {
        self.0.set(self.0.get() + 1);
        Ok(())
    }
}

/// Cancels at its `n`th block request, counting from one.
struct CancelOnReserve {
    cancel: Cancel,
    left: usize,
}

impl Reservation for CancelOnReserve {
    fn reserve(&mut self, _bytes: usize) -> Result<(), ReservationDenied> {
        self.left -= 1;
        if self.left == 0 {
            self.cancel.cancel(CancelCause::Deadline);
        }
        Ok(())
    }
}

fn event(kind: EventKind, ordinal: u64, block: Option<u64>) -> EventDescriptor {
    EventDescriptor {
        kind,
        stream_ordinal: ordinal,
        phase_block: block,
        locus: EventLocus::RoutePosition {
            route: 7,
            ordinal: 0,
        },
    }
}

fn after(ordinal: u64) -> EventDescriptor {
    event(EventKind::Span, ordinal, None)
}

fn open_limits() -> ScalarLimits {
    limits(u64::MAX, u64::MAX)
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

fn integer(value: i64) -> Integer {
    Integer::from(value)
}

fn big(value: &BigInt) -> Integer {
    Integer::from_big(value.clone())
}

fn ratio(numerator: i64, denominator: i64) -> Rational {
    Rational::new(integer(numerator), integer(denominator)).expect("nonzero denominator")
}

fn decimal(coefficient: i64, scale: u32) -> Decimal {
    Decimal::new(integer(coefficient), scale)
}

fn big_decimal(coefficient: &BigInt, scale: u32) -> Decimal {
    Decimal::new(big(coefficient), scale)
}

fn power_of_two(bits: usize) -> BigInt {
    BigInt::one() << bits
}

fn ten_to(exponent: u32) -> BigInt {
    BigInt::from(10).pow(exponent)
}

/// Whether `ordering` satisfies `operator`, from the operator's meaning.
fn holds(operator: OrderingOperator, ordering: Ordering) -> bool {
    match operator {
        OrderingOperator::Less => ordering == Ordering::Less,
        OrderingOperator::LessOrEqual => ordering != Ordering::Greater,
        OrderingOperator::Greater => ordering == Ordering::Greater,
        OrderingOperator::GreaterOrEqual => ordering != Ordering::Less,
    }
}

/// Order through a fresh account positioned at the first event of the pair and
/// with open limits. Returns the result, the work and result units consumed
/// and the pending descriptor.
fn run(
    operator: OrderingOperator,
    operands: OrderedOperands<'_>,
) -> (Result<bool, OrderNumbersV2Error>, u64, u64, EventDescriptor) {
    run_with(operator, operands, open_limits())
}

fn run_with(
    operator: OrderingOperator,
    operands: OrderedOperands<'_>,
    limits: ScalarLimits,
) -> (Result<bool, OrderNumbersV2Error>, u64, u64, EventDescriptor) {
    let (kind, block) = order_numbers_v2_first_event(operands).expect("schedule");
    let mut account = SelectedAccount::new(limits, event(kind, 0, block)).expect("account");
    let mut cursor = account.cursor();
    let result = order_numbers_v2(operator, operands, &mut cursor, after, &mut Permit);
    let work = cursor.snapshot().consumed(LimitKind::WorkUnits).expect("W");
    let results = cursor
        .snapshot()
        .consumed(LimitKind::ResultUnits)
        .expect("R");
    (result, work, results, cursor.pending().clone())
}

/// Every operator over one pair against its known ordering, with the ordinary
/// schedule's W = 0 and R = 1.
fn assert_ordinary(operands: OrderedOperands<'_>, expected: Ordering) {
    assert_eq!(
        order_numbers_v2_first_event(operands).expect("schedule"),
        (EventKind::ResultRetention, None)
    );
    for operator in OPERATORS {
        let (result, work, results, pending) = run(operator, operands);
        assert_eq!(result, Ok(holds(operator, expected)), "{operator:?}");
        assert_eq!((work, results), (0, 1), "{operator:?}");
        assert_eq!(pending, after(1));
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn integers_order_under_every_operator() {
    for (left, right, expected) in [
        (3, 3, Ordering::Equal),
        (-4, 9, Ordering::Less),
        (9, -4, Ordering::Greater),
        (0, 0, Ordering::Equal),
        (-7, -2, Ordering::Less),
    ] {
        let (left, right) = (integer(left), integer(right));
        assert_ordinary(OrderedOperands::Integers(&left, &right), expected);
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn rationals_order_under_every_operator() {
    let unreduced = Rational::new(integer(10), integer(12)).expect("nonzero");
    for (left, right, expected) in [
        (ratio(1, 2), ratio(1, 2), Ordering::Equal),
        (unreduced, ratio(5, 6), Ordering::Equal),
        (ratio(1, 3), ratio(1, 2), Ordering::Less),
        (ratio(2, 3), ratio(1, 2), Ordering::Greater),
        (ratio(-1, 2), ratio(1, 3), Ordering::Less),
        (ratio(-1, 3), ratio(-1, 2), Ordering::Greater),
        (ratio(0, 5), ratio(0, 1), Ordering::Equal),
        (ratio(0, 1), ratio(-1, 3), Ordering::Greater),
    ] {
        assert_ordinary(OrderedOperands::Rationals(&left, &right), expected);
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn decimals_order_under_every_operator() {
    for (left, right, expected) in [
        // Same scale.
        (decimal(5, 2), decimal(5, 2), Ordering::Equal),
        (decimal(5, 2), decimal(7, 2), Ordering::Less),
        (decimal(9, 2), decimal(7, 2), Ordering::Greater),
        // Different scales, shifted side on either operand.
        (decimal(1, 0), decimal(999, 3), Ordering::Greater),
        (decimal(999, 3), decimal(1, 0), Ordering::Less),
        (decimal(11, 1), decimal(1099, 3), Ordering::Greater),
        // Equal values at different retained scales.
        (decimal(150, 2), decimal(15, 1), Ordering::Equal),
        (decimal(15, 1), decimal(150, 2), Ordering::Equal),
        (decimal(110, 2), decimal(11, 1), Ordering::Equal),
        // Negative and zero.
        (decimal(-5, 1), decimal(-45, 2), Ordering::Less),
        (decimal(-45, 2), decimal(-5, 1), Ordering::Greater),
        (decimal(-1, 0), decimal(1, 5), Ordering::Less),
        (decimal(0, 3), decimal(0, 0), Ordering::Equal),
        (decimal(0, 5), decimal(-1, 2), Ordering::Greater),
        (decimal(1, 4), decimal(0, 0), Ordering::Greater),
    ] {
        let representations = (
            left.representation().clone(),
            right.representation().clone(),
        );
        assert_ordinary(OrderedOperands::Decimals(&left, &right), expected);
        assert_eq!(oracle_decimals(&left, &right), expected);
        // The retained representations are unchanged.
        assert_eq!(left.representation(), &representations.0);
        assert_eq!(right.representation(), &representations.1);
    }
}

/// An independent exact comparison of retained decimals by BigInt alignment.
fn oracle_decimals(left: &Decimal, right: &Decimal) -> Ordering {
    let (lr, rr) = (left.representation(), right.representation());
    let target = lr.scale().max(rr.scale());
    let aligned = |representation: &filament_exact::DecimalRepresentation| {
        representation.coefficient().as_big() * ten_to(target - representation.scale())
    };
    aligned(lr).cmp(&aligned(rr))
}

#[test]
#[trace("FR-418-AC-2")]
fn decimal_semantic_sizes_are_pinned_and_one_short_denies() {
    // (110, 2) against (11, 1): t = 2, k = (0, 1). integer_bits is
    // max(B(110) = 7, B(11) + B(10) = 4 + 4) = 8, decimal_digits
    // max(3, 2 + 1) = 3, scale_expansion 1 and value_occurrences 2.
    let (left, right) = (decimal(110, 2), decimal(11, 1));
    let operands = OrderedOperands::Decimals(&left, &right);
    let exact = [
        (LimitKind::IntegerBits, 8),
        (LimitKind::DecimalDigits, 3),
        (LimitKind::ScaleExpansion, 1),
        (LimitKind::ValueOccurrences, 2),
    ];
    let mut at_exact = open_limits();
    at_exact.integer_bits = 8;
    at_exact.decimal_digits = 3;
    at_exact.scale_expansion = 1;
    at_exact.value_occurrences = 2;
    at_exact.work_units = 0;
    at_exact.result_units = 1;
    let (result, work, results, _) = run_with(OrderingOperator::Less, operands, at_exact);
    assert_eq!(result, Ok(false));
    assert_eq!((work, results), (0, 1));

    for (kind, amount) in exact {
        let mut short = at_exact;
        match kind {
            LimitKind::IntegerBits => short.integer_bits = amount - 1,
            LimitKind::DecimalDigits => short.decimal_digits = amount - 1,
            LimitKind::ScaleExpansion => short.scale_expansion = amount - 1,
            _ => short.value_occurrences = amount - 1,
        }
        let (result, work, results, pending) = run_with(OrderingOperator::Less, operands, short);
        let Err(OrderNumbersV2Error::Decimal(DecimalOrderV2Error::Preflight(
            PreflightStop::Denied(record),
        ))) = result
        else {
            panic!("{kind:?}: {result:?}");
        };
        assert_eq!(record.denied.counter, Counter::Size(kind));
        assert_eq!(record.denied.next, amount);
        assert_eq!(record.denied.limit, amount - 1);
        assert_eq!((work, results), (0, 0), "{kind:?}");
        assert_eq!(pending.kind, EventKind::ResultRetention);
    }

    // The narrow pair: 4 bits, 2 digits and no expansion.
    let (left, right) = (decimal(11, 1), decimal(11, 1));
    let mut narrow = at_exact;
    narrow.integer_bits = 4;
    narrow.decimal_digits = 2;
    narrow.scale_expansion = 0;
    let (result, _, results, _) = run_with(
        OrderingOperator::Less,
        OrderedOperands::Decimals(&left, &right),
        narrow,
    );
    assert_eq!((result, results), (Ok(false), 1));
}

#[test]
#[trace("FR-418-AC-2")]
fn integer_and_rational_one_short_sizes_deny() {
    // 5 against 3 is three bits.
    let (left, right) = (integer(5), integer(3));
    for (bits, granted) in [(3, true), (2, false)] {
        let mut limited = limits(0, 1);
        limited.integer_bits = bits;
        let (result, _, results, _) = run_with(
            OrderingOperator::Greater,
            OrderedOperands::Integers(&left, &right),
            limited,
        );
        if granted {
            assert_eq!((result, results), (Ok(true), 1));
        } else {
            assert!(matches!(
                result,
                Err(OrderNumbersV2Error::Integer(IntegerV2Error::Preflight(
                    PreflightStop::Denied(_)
                )))
            ));
            assert_eq!(results, 0);
        }
    }
    // 1/2 against 1/3: the cross products are three bits.
    let (left, right) = (ratio(1, 2), ratio(1, 3));
    for (bits, granted) in [(3, true), (2, false)] {
        let mut limited = limits(0, 1);
        limited.integer_bits = bits;
        let (result, _, results, _) = run_with(
            OrderingOperator::Greater,
            OrderedOperands::Rationals(&left, &right),
            limited,
        );
        if granted {
            assert_eq!((result, results), (Ok(true), 1));
        } else {
            assert!(matches!(
                result,
                Err(OrderNumbersV2Error::Rational(RationalV2Error::Preflight(
                    PreflightStop::Denied(_)
                )))
            ));
            assert_eq!(results, 0);
        }
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn decimal_power_of_ten_is_not_formed_before_the_size_gate() {
    // Retained (1, 0) < (1, u32::MAX) under decimal_digits 64: the digits are
    // 1 + u32::MAX = 4,294,967,296. The envelope is bulk by the power of ten,
    // so the digit census of the two one-bit coefficients is paid first: each
    // is 5 updates over 4 bytes, one capacity and one compute block, 4 W. The
    // digit gate rides on the first alignment grant and denies there, with the
    // census done (one chunk reserve each) and no power of ten formed.
    let (left, right) = (decimal(1, 0), decimal(1, u32::MAX));
    let operands = OrderedOperands::Decimals(&left, &right);
    let (kind, block) = order_numbers_v2_first_event(operands).expect("schedule");
    assert_eq!(block, Some(0));
    assert_eq!(
        kind,
        EventKind::BulkCapacity(filament_exact::accounting_v2::BulkPhase::IntegerDecimalCapacity)
    );
    let mut limited = open_limits();
    limited.decimal_digits = 64;
    let requests = Cell::new(0);
    let mut account = SelectedAccount::new(limited, event(kind, 0, block)).expect("account");
    let mut cursor = account.cursor();
    let result = order_numbers_v2(
        OrderingOperator::Less,
        operands,
        &mut cursor,
        after,
        &mut Counting(&requests),
    );
    let Err(OrderNumbersV2Error::Decimal(DecimalOrderV2Error::Preflight(PreflightStop::Denied(
        record,
    )))) = result
    else {
        panic!("{result:?}");
    };
    assert_eq!(
        record.denied.counter,
        Counter::Size(LimitKind::DecimalDigits)
    );
    assert_eq!(record.denied.limit, 64);
    assert_eq!(record.denied.next, 4_294_967_296);
    assert_eq!(record.event.stream_ordinal, 4);
    assert_eq!(requests.get(), 2, "one radix chunk per census, no power");
    for (kind, paid) in [
        (LimitKind::WorkUnits, 4),
        (LimitKind::ResultUnits, 0),
        (LimitKind::DecimalDigits, 0),
    ] {
        assert_eq!(cursor.snapshot().consumed(kind), Some(paid), "{kind:?}");
    }
}

/// `2^(32 limbs - 1)`: a coefficient of exactly `limbs` limbs.
fn limbs_wide(limbs: usize) -> BigInt {
    power_of_two(limbs * 32 - 1)
}

#[test]
#[trace("FR-418-AC-2")]
fn a_wide_coefficient_denies_at_the_first_size_gate_with_no_unpaid_work() {
    // 4,000-limb coefficients at one scale under IntegerBits 64: the census
    // of each is quadratic, but it is paid work behind the first gate.
    let (left, right) = (
        big_decimal(&limbs_wide(4000), 3),
        big_decimal(&(limbs_wide(4000) + 1), 3),
    );
    let operands = OrderedOperands::Decimals(&left, &right);
    let mut limited = open_limits();
    limited.integer_bits = 64;
    let (kind, block) = order_numbers_v2_first_event(operands).expect("schedule");
    assert_eq!(
        (kind, block),
        (
            EventKind::BulkCapacity(
                filament_exact::accounting_v2::BulkPhase::IntegerDecimalCapacity
            ),
            Some(0)
        )
    );

    let requests = Cell::new(0);
    let mut account = SelectedAccount::new(limited, event(kind, 0, block)).expect("account");
    let mut cursor = account.cursor();
    let result = order_numbers_v2(
        OrderingOperator::Less,
        operands,
        &mut cursor,
        after,
        &mut Counting(&requests),
    );
    let Err(OrderNumbersV2Error::Decimal(DecimalOrderV2Error::Preflight(PreflightStop::Denied(
        record,
    )))) = result
    else {
        panic!("{result:?}");
    };
    assert_eq!(record.denied.counter, Counter::Size(LimitKind::IntegerBits));
    assert_eq!(record.denied.limit, 64);
    assert_eq!(record.event.stream_ordinal, 0);
    assert_eq!(requests.get(), 0, "no digit is counted before the gate");
    for kind in [
        LimitKind::WorkUnits,
        LimitKind::IntegerBits,
        LimitKind::DecimalDigits,
    ] {
        assert_eq!(cursor.snapshot().consumed(kind), Some(0), "{kind:?}");
    }
    assert_eq!(cursor.pending(), &event(kind, 0, block));
}

#[test]
#[trace("FR-418-AC-2")]
fn the_decimal_schedule_helpers_count_no_digit() {
    // The helpers count no digit and run no census: every count comes from
    // the bit widths. Census per 4,000-limb coefficient: bits 128,000, l =
    // 4,000, t = 32. prefix = 4,000 * 32 + 16 * 4,000 * 3,999 = 256,064,000;
    // chunk_sum = ceil(30,103 * 256,064,000 / 900,000) = 8,564,772;
    // work = 2 + 8,000 + 8,564,772 = 8,572,774 updates = 33,488 blocks;
    // digits = floor(128,000 * 30,103 / 100,000) + 1 = 38,532, 4,282 chunks =
    // 17,128 bytes = 34 capacity blocks. The comparison is 4,001 updates =
    // 16 blocks. Total 2 * (34 + 33,488) + 16.
    let (left, right) = (
        big_decimal(&limbs_wide(4000), 3),
        big_decimal(&(limbs_wide(4000) + 1), 3),
    );
    let operands = OrderedOperands::Decimals(&left, &right);
    let schedule = decimal_order_v2_schedule(&left, &right);
    let total = 2 * (34 + 33_488) + 16;
    assert_eq!(schedule.grants_unretained(), Some(total));
    assert_eq!(schedule.grants(), Some(total + 1));
    assert_eq!(
        order_numbers_unretained_v2_grants(operands).expect("grants"),
        total
    );
    assert_eq!(
        order_numbers_v2_grants(operands).expect("grants"),
        total + 1
    );
}

#[test]
#[trace("FR-418-AC-2")]
fn a_cancelled_cursor_consumes_nothing_before_a_decimal_ordering_measures() {
    let (left, right) = (decimal(150, 2), decimal(15, 1));
    let operands = OrderedOperands::Decimals(&left, &right);
    let cancel = Cancel::new();
    cancel.cancel(CancelCause::Deadline);
    let mut account =
        SelectedAccount::new(open_limits(), event(EventKind::ResultRetention, 0, None))
            .expect("account")
            .with_cancel(cancel);
    let mut cursor = account.cursor();
    let mut measured = 0;
    let result = filament_exact::order_numbers_v2_with_funding::<()>(
        OrderingOperator::Less,
        operands,
        &mut cursor,
        after,
        &mut |_| {
            measured += 1;
            Ok(())
        },
    );
    assert!(matches!(
        result,
        Err(filament_exact::V2Funded::Accounting(
            OrderNumbersV2Error::Decimal(DecimalOrderV2Error::Preflight(PreflightStop::Cancelled(
                _
            )))
        ))
    ));
    assert_eq!(measured, 0, "no size is measured for a cancelled cursor");
    for kind in [LimitKind::WorkUnits, LimitKind::IntegerBits] {
        assert_eq!(cursor.snapshot().consumed(kind), Some(0));
    }
}

/// `2^9999`: 10,000 bits (313 limbs) and 3,010 decimal digits.
fn wide() -> BigInt {
    power_of_two(9999)
}

#[test]
#[trace("FR-418-AC-2")]
fn bulk_decimal_alignment_pins_its_work_and_orders_exactly() {
    // (c, 0) against (d, 8) with c = 2^9999: the left side is shifted by
    // k = 8. Hand-derived reference envelope:
    //  - 10^8 by binary exponentiation of 8 = 0b1000: three squarings of
    //    1 x 1 limbs. Each has A = 3, X = 1 and 12 bytes, so 1 capacity, 1
    //    initialization, 1 cross-product and 1 finish block: 4 W each, 12 W.
    //  - c * 10^8: n = ceil(10000 / 32) = 313 limbs, m = 1 limb for the 27 bits
    //    of 10^8. A = 315, X = 313, capacity 1,260 bytes: 3 capacity, 2
    //    initialization, 2 cross-product and 2 finish blocks: 9 W.
    //  - comparison of 10,027 bits: 314 limbs, 315 updates: 2 blocks.
    //  - the digit census, paid first: c has 10,000 bits (l = 313, top limb
    //    16 bits, 3,011 digits bound): work 2 + 626 + ceil(30103 * (313 * 16 +
    //    16 * 313 * 312) / 900000) = 53,058 updates = 208 blocks, 1,340 bytes =
    //    3 capacity blocks: 211 W. d = c * 10^8 + 1 has 10,027 bits (l = 314,
    //    top limb 11 bits): 53,343 updates = 209 blocks, 1,344 bytes = 3
    //    capacity blocks: 212 W.
    // Total 23 + 211 + 212 = 446 W, then retention.
    let c = wide();
    let shifted = &c * ten_to(8);
    let cases = [
        (&shifted + 1, Ordering::Less),
        (shifted.clone(), Ordering::Equal),
        (&shifted - 1, Ordering::Greater),
    ];
    for (d, expected) in cases {
        let (left, right) = (big_decimal(&c, 0), big_decimal(&d, 8));
        assert_eq!(oracle_decimals(&left, &right), expected);
        let operands = OrderedOperands::Decimals(&left, &right);
        let schedule = decimal_order_v2_schedule(&left, &right);
        assert_eq!(schedule.grants(), Some(447));
        assert_eq!(
            order_numbers_v2_first_event(operands).expect("schedule"),
            (
                EventKind::BulkCapacity(
                    filament_exact::accounting_v2::BulkPhase::IntegerDecimalCapacity
                ),
                Some(0)
            )
        );
        for operator in OPERATORS {
            let (result, work, results, pending) = run_with(operator, operands, limits(446, 1));
            assert_eq!(result, Ok(holds(operator, expected)), "{operator:?}");
            assert_eq!((work, results), (446, 1), "{operator:?}");
            assert_eq!(pending, after(447));
        }
        // The shifted side on the right orders the same pair the other way.
        let operands = OrderedOperands::Decimals(&right, &left);
        let (result, work, results, _) =
            run_with(OrderingOperator::Greater, operands, limits(446, 1));
        assert_eq!(result, Ok(expected == Ordering::Less));
        assert_eq!((work, results), (446, 1));
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn bulk_decimal_one_short_work_and_result_retention() {
    let c = wide();
    let (left, right) = (big_decimal(&c, 0), big_decimal(&(&c * ten_to(8) + 1), 8));
    let operands = OrderedOperands::Decimals(&left, &right);

    // W one short denies the last comparison block, with no result.
    let (result, work, results, _) = run_with(OrderingOperator::Less, operands, limits(445, 1));
    assert!(matches!(
        result,
        Err(OrderNumbersV2Error::Decimal(
            DecimalOrderV2Error::Admission(AdmissionResult::Denied(_))
        ))
    ));
    assert_eq!((work, results), (445, 0));

    // W one short of the census denies inside it: 422 W pay the left census
    // (211) and all but the last block of the right one (211 of 212).
    let (result, work, results, _) = run_with(OrderingOperator::Less, operands, limits(422, 1));
    let Err(OrderNumbersV2Error::Decimal(DecimalOrderV2Error::Admission(AdmissionResult::Denied(
        denial,
    )))) = result
    else {
        panic!("{result:?}");
    };
    assert_eq!(
        denial.event.kind,
        EventKind::BulkCompute(filament_exact::accounting_v2::BulkPhase::IntegerDecimal)
    );
    assert_eq!(denial.event.stream_ordinal, 422);
    assert_eq!((work, results), (422, 0));

    // R = 0 is denied after all 446 W are paid; R = 1 is exact.
    let (result, work, results, pending) =
        run_with(OrderingOperator::Less, operands, limits(446, 0));
    assert!(
        matches!(
            result,
            Err(OrderNumbersV2Error::Decimal(
                DecimalOrderV2Error::Admission(AdmissionResult::Denied(_))
            ))
        ),
        "{result:?}"
    );
    assert_eq!((work, results), (446, 0));
    assert_eq!(pending.kind, EventKind::ResultRetention);
    let (result, ..) = run_with(OrderingOperator::Less, operands, limits(446, 1));
    assert_eq!(result, Ok(true));
}

#[test]
#[trace("FR-418-AC-2")]
fn ordinary_decimal_result_retention_is_one_short_denied_without_work() {
    let (left, right) = (decimal(150, 2), decimal(15, 1));
    let (result, work, results, pending) = run_with(
        OrderingOperator::Less,
        OrderedOperands::Decimals(&left, &right),
        limits(0, 0),
    );
    assert!(matches!(
        result,
        Err(OrderNumbersV2Error::Decimal(
            DecimalOrderV2Error::Admission(AdmissionResult::Denied(_))
        ))
    ));
    assert_eq!((work, results), (0, 0));
    assert_eq!(pending.kind, EventKind::ResultRetention);
}

#[test]
#[trace("FR-418-AC-2")]
fn bulk_decimal_with_equal_scales_pays_the_census_and_the_comparison_only() {
    // Two 10,000-bit coefficients at one scale: no alignment, a comparison of
    // 313 limbs + 1 = 314 updates is two blocks, after the digit census of
    // each coefficient (211 W each, as derived in the alignment test).
    let c = wide();
    let (left, right) = (big_decimal(&c, 5), big_decimal(&(&c + 1), 5));
    let operands = OrderedOperands::Decimals(&left, &right);
    assert_eq!(
        order_numbers_v2_first_event(operands).expect("schedule"),
        (
            EventKind::BulkCapacity(
                filament_exact::accounting_v2::BulkPhase::IntegerDecimalCapacity
            ),
            Some(0)
        )
    );
    let (result, work, results, pending) =
        run_with(OrderingOperator::Less, operands, limits(424, 1));
    assert_eq!(result, Ok(true));
    assert_eq!((work, results), (424, 1));
    assert_eq!(pending, after(425));
    let (result, work, ..) = run_with(OrderingOperator::Less, operands, limits(423, 1));
    assert!(result.is_err());
    assert_eq!(work, 423);
}

#[test]
#[trace("FR-418-AC-2")]
fn bulk_decimal_decided_by_length_still_pays_the_envelope() {
    // 2^9999 against 10 at scale 8: the shifted side has 3,010 + 8 digits
    // against 2, so the order is known without the power of ten. The whole
    // envelope is paid and no block is requested for the power or the
    // product. W: the census of c (211) and of 10 (4 bits, 5 updates, 4
    // bytes: 1 + 1) and the 23 of the alignment.
    let c = wide();
    let (left, right) = (big_decimal(&c, 0), decimal(10, 8));
    let requests = Cell::new(0);
    let operands = OrderedOperands::Decimals(&left, &right);
    let (kind, block) = order_numbers_v2_first_event(operands).expect("schedule");
    let mut account = SelectedAccount::new(limits(236, 1), event(kind, 0, block)).expect("account");
    let mut cursor = account.cursor();
    let result = order_numbers_v2(
        OrderingOperator::Greater,
        operands,
        &mut cursor,
        after,
        &mut Counting(&requests),
    );
    assert_eq!(result, Ok(true));
    // One radix chunk per started 9 digits: 3,010 digits of c are 335 chunks
    // and the 2 digits of 10 one chunk; nothing for the power of ten.
    assert_eq!(requests.get(), 336);
    assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(236));
}

#[test]
#[trace("FR-418-AC-2")]
fn bulk_decimal_observes_cancellation_during_the_census_and_the_alignment() {
    let c = wide();
    let (left, right) = (big_decimal(&c, 0), big_decimal(&(&c * ten_to(8) + 1), 8));
    let operands = OrderedOperands::Decimals(&left, &right);
    let (kind, block) = order_numbers_v2_first_event(operands).expect("schedule");
    // Cancelling at the first radix chunk of the census stops the count with
    // all 423 census W paid and nothing of the alignment.
    // Cancelling after every census chunk (335 for c, 336 for d: 3,010 and
    // 3,018 digits) stops the alignment at its first block request: all 446 W
    // are paid and no result.
    for (block_requests, paid) in [(1, 423), (335 + 336 + 1, 446)] {
        let cancel = Cancel::new();
        let mut account = SelectedAccount::new(open_limits(), event(kind, 0, block))
            .expect("account")
            .with_cancel(cancel.clone());
        let mut cursor = account.cursor();
        let result = order_numbers_v2(
            OrderingOperator::Less,
            operands,
            &mut cursor,
            after,
            &mut CancelOnReserve {
                cancel,
                left: block_requests,
            },
        );
        assert_eq!(
            result,
            Err(OrderNumbersV2Error::Decimal(
                DecimalOrderV2Error::CancellationObserved
            )),
            "{block_requests}"
        );
        assert_eq!(
            cursor.snapshot().consumed(LimitKind::WorkUnits),
            Some(paid),
            "{block_requests}"
        );
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn bulk_integer_and_rational_ordering_pin_their_work() {
    // 10,000-bit integers: 313 limbs + 1 updates is two blocks, then R.
    let (small, large) = (big(&wide()), big(&(wide() + 1)));
    let operands = OrderedOperands::Integers(&small, &large);
    assert_eq!(
        order_numbers_v2_first_event(operands).expect("schedule"),
        (
            EventKind::BulkCompute(filament_exact::accounting_v2::BulkPhase::IntegerComparison),
            Some(0)
        )
    );
    for operator in OPERATORS {
        let (result, work, results, pending) = run_with(operator, operands, limits(2, 1));
        assert_eq!(result, Ok(holds(operator, Ordering::Less)), "{operator:?}");
        assert_eq!((work, results), (2, 1));
        assert_eq!(pending, after(3));
    }
    let (result, work, ..) = run_with(OrderingOperator::Less, operands, limits(1, 1));
    assert!(result.is_err());
    assert_eq!(work, 1);

    // Two coprime rationals with 512-bit parts: 1 capacity, 1 initialization,
    // 3 cross-product, 1 finish and 1 comparison block, 7 W.
    let rational = |n: BigInt, d: BigInt| Rational::new(big(&n), big(&d)).expect("nonzero");
    let left = rational(power_of_two(512) + 1, power_of_two(511) + 3);
    let right = rational(power_of_two(512) + 5, power_of_two(511) + 9);
    let expected = (left.numerator().as_big() * right.denominator().as_big())
        .cmp(&(right.numerator().as_big() * left.denominator().as_big()));
    let operands = OrderedOperands::Rationals(&left, &right);
    for operator in OPERATORS {
        let (result, work, results, pending) = run_with(operator, operands, limits(7, 1));
        assert_eq!(result, Ok(holds(operator, expected)), "{operator:?}");
        assert_eq!((work, results), (7, 1));
        assert_eq!(pending, after(8));
    }
    let (result, work, results, _) = run_with(OrderingOperator::Less, operands, limits(6, 1));
    assert!(result.is_err());
    assert_eq!((work, results), (6, 0));
}

/// Order without retaining at a fresh account positioned at the unretained
/// first event, naming the slot the owner continues from. Returns the result,
/// W, R and the pending descriptor.
fn run_unretained(
    operands: OrderedOperands<'_>,
    limits: ScalarLimits,
) -> (
    Result<Ordering, OrderNumbersV2Error>,
    u64,
    u64,
    EventDescriptor,
) {
    let (kind, block) = order_numbers_unretained_v2_first_event(operands).expect("schedule");
    let grants = order_numbers_unretained_v2_grants(operands).expect("grants");
    let mut account = SelectedAccount::new(limits, event(kind, 0, block)).expect("account");
    let mut cursor = account.cursor();
    let result = order_numbers_unretained_v2(operands, &mut cursor, after(grants), &mut Permit);
    let work = cursor.snapshot().consumed(LimitKind::WorkUnits).expect("W");
    let results = cursor
        .snapshot()
        .consumed(LimitKind::ResultUnits)
        .expect("R");
    (result, work, results, cursor.pending().clone())
}

#[test]
#[trace("FR-418-AC-2")]
fn unretained_ordering_matches_the_oracle_and_consumes_no_result() {
    let wide_integers = (big(&wide()), big(&(wide() + 1)));
    let wide_decimals = (
        big_decimal(&wide(), 0),
        big_decimal(&(wide() * ten_to(8) + 1), 8),
    );
    let (small_left, small_right) = (integer(-4), integer(9));
    let (half, third) = (ratio(1, 2), ratio(1, 3));
    let (equal_left, equal_right) = (decimal(150, 2), decimal(15, 1));
    let cases: [(OrderedOperands<'_>, Ordering, u64); 7] = [
        (
            OrderedOperands::Integers(&small_left, &small_right),
            Ordering::Less,
            0,
        ),
        (
            OrderedOperands::Rationals(&half, &third),
            Ordering::Greater,
            0,
        ),
        (
            OrderedOperands::Decimals(&equal_left, &equal_right),
            Ordering::Equal,
            0,
        ),
        (
            OrderedOperands::Decimals(&equal_right, &equal_left),
            Ordering::Equal,
            0,
        ),
        // Bulk: the integer comparison is 2 blocks; the decimal ordering is
        // the alignment 23 and the digit census 211 + 212.
        (
            OrderedOperands::Integers(&wide_integers.0, &wide_integers.1),
            Ordering::Less,
            2,
        ),
        (
            OrderedOperands::Decimals(&wide_decimals.0, &wide_decimals.1),
            Ordering::Less,
            446,
        ),
        (
            OrderedOperands::Decimals(&wide_decimals.1, &wide_decimals.0),
            Ordering::Greater,
            446,
        ),
    ];
    for (operands, expected, work) in cases {
        let (result, consumed, results, pending) = run_unretained(operands, limits(work, 0));
        assert_eq!(result, Ok(expected));
        assert_eq!((consumed, results), (work, 0));
        // The last grant is the last bulk block or the one size-only grant.
        assert_eq!(pending, after(work.max(1)));
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn unretained_rational_bulk_pays_the_block_grants_only() {
    let rational = |n: BigInt, d: BigInt| Rational::new(big(&n), big(&d)).expect("nonzero");
    let left = rational(power_of_two(512) + 1, power_of_two(511) + 3);
    let right = rational(power_of_two(512) + 5, power_of_two(511) + 9);
    let operands = OrderedOperands::Rationals(&left, &right);
    let (result, work, results, pending) = run_unretained(operands, limits(6, 0));
    assert!(result.is_err());
    assert_eq!((work, results), (6, 0));
    assert_ne!(pending.kind, EventKind::ResultRetention);
    let (result, work, results, pending) = run_unretained(operands, limits(7, 0));
    assert!(result.is_ok());
    assert_eq!((work, results, pending), (7, 0, after(7)));
}

#[test]
#[trace("FR-418-AC-2")]
fn unretained_sizes_deny_at_the_size_only_grant_and_consume_nothing() {
    // (110, 2) against (11, 1) is 8 bits, 3 digits, 1 expansion, 2 occurrences.
    let (left, right) = (decimal(110, 2), decimal(11, 1));
    let operands = OrderedOperands::Decimals(&left, &right);
    assert_eq!(
        order_numbers_unretained_v2_first_event(operands).expect("schedule"),
        (EventKind::ScalarSize, None)
    );
    let mut exact = limits(0, 0);
    exact.integer_bits = 8;
    exact.decimal_digits = 3;
    exact.scale_expansion = 1;
    exact.value_occurrences = 2;
    let (result, work, results, pending) = run_unretained(operands, exact);
    assert_eq!(result, Ok(Ordering::Equal));
    assert_eq!((work, results, pending), (0, 0, after(1)));
    for kind in [
        LimitKind::IntegerBits,
        LimitKind::DecimalDigits,
        LimitKind::ScaleExpansion,
        LimitKind::ValueOccurrences,
    ] {
        let mut short = exact;
        match kind {
            LimitKind::IntegerBits => short.integer_bits -= 1,
            LimitKind::DecimalDigits => short.decimal_digits -= 1,
            LimitKind::ScaleExpansion => short.scale_expansion -= 1,
            _ => short.value_occurrences -= 1,
        }
        let (result, work, results, pending) = run_unretained(operands, short);
        assert!(
            matches!(
                result,
                Err(OrderNumbersV2Error::Decimal(
                    DecimalOrderV2Error::Preflight(PreflightStop::Denied(_))
                ))
            ),
            "{kind:?}: {result:?}"
        );
        assert_eq!((work, results), (0, 0));
        assert_eq!(pending.kind, EventKind::ScalarSize);
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn unretained_ordering_rejects_a_next_slot_with_the_wrong_ordinal() {
    let (left, right) = (integer(1), integer(2));
    let operands = OrderedOperands::Integers(&left, &right);
    let (kind, block) = order_numbers_unretained_v2_first_event(operands).expect("schedule");
    let mut account = SelectedAccount::new(limits(0, 0), event(kind, 0, block)).expect("account");
    let mut cursor = account.cursor();
    let result = order_numbers_unretained_v2(operands, &mut cursor, after(5), &mut Permit);
    assert!(matches!(
        result,
        Err(OrderNumbersV2Error::Integer(IntegerV2Error::Preflight(
            PreflightStop::Invalid(_)
        )))
    ));
    assert_eq!(cursor.pending().kind, EventKind::ScalarSize);
}

/// Retain the owner's own value once at the cursor's pending event.
fn retain_once(cursor: &mut filament_exact::accounting_v2::Cursor<'_>, next: EventDescriptor) {
    let pending = cursor.pending().clone();
    assert_eq!(pending.kind, EventKind::ResultRetention);
    let outcome = cursor.preflight(filament_exact::accounting_v2::GrantRequest {
        event: pending,
        next_pending: next,
        work: 0,
        results: 1,
        projection: 0,
        sizes: Vec::new(),
    });
    let filament_exact::accounting_v2::PreflightOutcome::Ready(token) = outcome else {
        panic!("retention preflight stopped");
    };
    assert!(matches!(cursor.commit(token), AdmissionResult::Granted(_)));
}

#[test]
#[trace("FR-418-AC-2")]
fn two_chained_unretained_predicates_retain_one_result_in_total() {
    // A bulk comparison of two equal-scale decimals (the census of 1 is 2 W
    // and of c 211 W, then 2 W of comparison: 215 W), an ordinary integer and
    // rational (no W), then a bulk alignment (446 W), then the owner's single
    // retention.
    let c = wide();
    let (low, value) = (decimal(1, 0), big_decimal(&c, 0));
    let (cap_low, cap_high) = (integer(3), integer(7));
    let (third, half) = (ratio(1, 3), ratio(1, 2));
    let (bulk_left, bulk_right) = (big_decimal(&c, 0), big_decimal(&(&c * ten_to(8) + 1), 8));
    let predicates: [OrderedOperands<'_>; 4] = [
        OrderedOperands::Decimals(&low, &value),
        OrderedOperands::Integers(&cap_low, &cap_high),
        OrderedOperands::Rationals(&third, &half),
        OrderedOperands::Decimals(&bulk_left, &bulk_right),
    ];
    let mut account = SelectedAccount::new(limits(661, 1), {
        let (kind, block) =
            order_numbers_unretained_v2_first_event(predicates[0]).expect("schedule");
        event(kind, 0, block)
    })
    .expect("account");
    let mut cursor = account.cursor();
    let mut ordinal = 0;
    for (index, operands) in predicates.iter().enumerate() {
        assert_eq!(
            cursor.pending().kind,
            order_numbers_unretained_v2_first_event(*operands)
                .expect("schedule")
                .0
        );
        ordinal += order_numbers_unretained_v2_grants(*operands).expect("grants");
        let next = match predicates.get(index + 1) {
            Some(next) => {
                let (kind, block) =
                    order_numbers_unretained_v2_first_event(*next).expect("schedule");
                event(kind, ordinal, block)
            }
            None => event(EventKind::ResultRetention, ordinal, None),
        };
        let ordering =
            order_numbers_unretained_v2(*operands, &mut cursor, next, &mut Permit).expect("order");
        assert_eq!(ordering, Ordering::Less, "{index}");
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
    }
    // 215 + 1 + 1 + 446 grants of the predicates, then the owner's retention.
    assert_eq!(ordinal, 663);
    assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(661));
    retain_once(&mut cursor, after(664));
    assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(1));
    assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(661));
}

#[test]
#[trace("FR-418-AC-2")]
fn integer_ordering_matches_the_integer_evaluator_grant_for_grant() {
    let pairs = [
        (integer(2), integer(5)),
        (integer(-9), integer(-9)),
        (big(&wide()), big(&(wide() - 1))),
        (big(&-wide()), big(&wide())),
    ];
    for (left, right) in &pairs {
        for operator in OPERATORS {
            for (work, results, bits) in [(u64::MAX, u64::MAX, u64::MAX), (1, 1, 5), (0, 0, 3)] {
                let mut limited = limits(work, results);
                limited.integer_bits = bits;
                let operands = OrderedOperands::Integers(left, right);
                let (kind, block) = order_numbers_v2_first_event(operands).expect("schedule");
                let grants = order_numbers_v2_grants(operands).expect("grants");
                let mut account =
                    SelectedAccount::new(limited, event(kind, 0, block)).expect("account");
                let mut cursor = account.cursor();
                let ours = order_numbers_v2(operator, operands, &mut cursor, after, &mut Permit);
                let mut reference_account =
                    SelectedAccount::new(limited, event(kind, 0, block)).expect("account");
                let mut reference = reference_account.cursor();
                let theirs = filament_exact::evaluate_integer_ordering_v2(
                    operator,
                    left,
                    right,
                    &mut reference,
                    after(grants),
                );
                assert_eq!(
                    ours.map_err(|error| match error {
                        OrderNumbersV2Error::Integer(error) => error,
                        other => panic!("{other:?}"),
                    }),
                    theirs
                );
                for counter in [
                    LimitKind::WorkUnits,
                    LimitKind::ResultUnits,
                    LimitKind::IntegerBits,
                ] {
                    assert_eq!(
                        cursor.snapshot().consumed(counter),
                        reference.snapshot().consumed(counter),
                        "{counter:?}"
                    );
                }
                assert_eq!(cursor.pending(), reference.pending());
            }
        }
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn both_integer_entries_check_only_the_pending_ordinal() {
    // 10,000-bit operands are bulk: two comparison blocks, then the retention.
    // From a cursor pending at a Span, both entries grant the schedule's own
    // events at the pending ordinal and agree on the answer, the paid work and
    // the pending descriptor.
    let (small, large) = (big(&wide()), big(&(wide() + 1)));
    let operands = OrderedOperands::Integers(&small, &large);
    let grants = order_numbers_v2_grants(operands).expect("grants");
    assert_eq!(grants, 3);
    for operator in OPERATORS {
        let mut ours_account =
            SelectedAccount::new(open_limits(), event(EventKind::Span, 0, None)).expect("account");
        let mut ours = ours_account.cursor();
        let result = order_numbers_v2(operator, operands, &mut ours, after, &mut Permit);
        assert_eq!(result, Ok(holds(operator, Ordering::Less)), "{operator:?}");

        let mut theirs_account =
            SelectedAccount::new(open_limits(), event(EventKind::Span, 0, None)).expect("account");
        let mut theirs = theirs_account.cursor();
        let result = filament_exact::evaluate_integer_ordering_v2(
            operator,
            &small,
            &large,
            &mut theirs,
            after(grants),
        );
        assert_eq!(result, Ok(holds(operator, Ordering::Less)), "{operator:?}");
        for counter in [LimitKind::WorkUnits, LimitKind::ResultUnits] {
            assert_eq!(
                ours.snapshot().consumed(counter),
                theirs.snapshot().consumed(counter),
                "{counter:?}"
            );
        }
        assert_eq!(ours.snapshot().consumed(LimitKind::WorkUnits), Some(2));
        assert_eq!(ours.pending(), theirs.pending());
        assert_eq!(theirs.pending(), &after(3));
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn integer_ordering_is_ordinary_at_exactly_256_updates_and_bulk_at_257() {
    // The comparison pass is `limbs + 1` updates. 2^8159 has 8160 bits, 255
    // limbs: 256 updates, ordinary. 2^8191 has 8192 bits, 256 limbs: 257
    // updates, two compute blocks, 2 W and a retention after them.
    let (small, large) = (big(&power_of_two(8_159)), big(&(power_of_two(8_159) + 1)));
    assert_ordinary(OrderedOperands::Integers(&small, &large), Ordering::Less);

    let (small, large) = (big(&power_of_two(8_191)), big(&(power_of_two(8_191) + 1)));
    let operands = OrderedOperands::Integers(&small, &large);
    assert_eq!(order_numbers_v2_grants(operands), Ok(3));
    for operator in OPERATORS {
        let (result, work, results, pending) = run(operator, operands);
        assert_eq!(result, Ok(holds(operator, Ordering::Less)), "{operator:?}");
        assert_eq!((work, results), (2, 1), "{operator:?}");
        assert_eq!(pending, after(3));
    }
}

/// The grants of one ordering started from a cursor pending at `start`, which
/// need not be the schedule's first event, with the paid counters and the
/// pending descriptor after it.
#[allow(clippy::type_complexity)]
fn run_from(
    operands: OrderedOperands<'_>,
    retain: bool,
    start: (EventKind, Option<u64>),
    limits: ScalarLimits,
) -> (
    Result<Ordering, OrderNumbersV2Error>,
    Vec<Option<u64>>,
    EventDescriptor,
) {
    let mut account = SelectedAccount::new(limits, event(start.0, 0, start.1)).expect("account");
    let mut cursor = account.cursor();
    let result = if retain {
        let grants = order_numbers_v2_grants(operands).expect("grants");
        order_numbers_v2(
            OrderingOperator::Less,
            operands,
            &mut cursor,
            |ordinal| {
                assert_eq!(ordinal, grants);
                after(ordinal)
            },
            &mut Permit,
        )
        .map(|less| {
            if less {
                Ordering::Less
            } else {
                Ordering::Equal
            }
        })
    } else {
        let grants = order_numbers_unretained_v2_grants(operands).expect("grants");
        order_numbers_unretained_v2(operands, &mut cursor, after(grants), &mut Permit)
    };
    let paid = [
        LimitKind::WorkUnits,
        LimitKind::ResultUnits,
        LimitKind::IntegerBits,
        LimitKind::DecimalDigits,
        LimitKind::ScaleExpansion,
        LimitKind::ValueOccurrences,
    ]
    .map(|kind| cursor.snapshot().consumed(kind))
    .to_vec();
    (result, paid, cursor.pending().clone())
}

#[test]
#[trace("FR-418-AC-2")]
fn grants_do_not_depend_on_the_kind_the_cursor_is_pending_at() {
    let c = wide();
    let (small_left, small_right) = (integer(2), integer(5));
    let (wide_left, wide_right) = (big(&c), big(&(&c + 1)));
    let (half, third) = (ratio(1, 2), ratio(1, 3));
    let (decimal_left, decimal_right) = (decimal(110, 2), decimal(11, 1));
    let (aligned_left, aligned_right) = (big_decimal(&c, 0), big_decimal(&(&c * ten_to(8) + 1), 8));
    let pairs = [
        OrderedOperands::Integers(&small_left, &small_right),
        OrderedOperands::Integers(&wide_left, &wide_right),
        OrderedOperands::Rationals(&half, &third),
        OrderedOperands::Decimals(&decimal_left, &decimal_right),
        OrderedOperands::Decimals(&aligned_left, &aligned_right),
    ];
    // Other kinds with a well-formed phase block, none of them the schedule's
    // first event for these pairs.
    let starts = [
        (EventKind::Span, None),
        (EventKind::ScalarSize, None),
        (EventKind::ResultRetention, None),
        (
            EventKind::BulkCompute(filament_exact::accounting_v2::BulkPhase::MultiplyFinish),
            Some(3),
        ),
        (
            EventKind::BulkCapacity(filament_exact::accounting_v2::BulkPhase::TextCapacity),
            Some(9),
        ),
    ];
    for operands in pairs {
        for retain in [true, false] {
            let first = if retain {
                order_numbers_v2_first_event(operands)
            } else {
                order_numbers_unretained_v2_first_event(operands)
            }
            .expect("schedule");
            // Open limits, exact work, one work unit short and one size short.
            let mut short_bits = open_limits();
            short_bits.integer_bits = 2;
            for limited in [
                open_limits(),
                limits(23, 1),
                limits(1, 1),
                limits(0, 0),
                short_bits,
            ] {
                let baseline = run_from(operands, retain, first, limited);
                for start in starts {
                    let from = run_from(operands, retain, start, limited);
                    let context = format!("{operands:?} retain {retain} from {start:?}");
                    // The stop and the paid counters match. After a stop the
                    // cursor still holds the descriptor it started with.
                    assert_eq!(from.0, baseline.0, "{context}");
                    assert_eq!(from.1, baseline.1, "{context}");
                    if baseline.0.is_ok() {
                        assert_eq!(from.2, baseline.2, "{context}");
                    }
                }
            }
            // The ordering itself came out.
            let (result, paid, _) = run_from(operands, retain, starts[0], open_limits());
            assert!(result.is_ok());
            assert_eq!(paid[1], Some(u64::from(retain)));
        }
    }
}
