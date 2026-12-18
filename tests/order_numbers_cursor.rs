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
    decimal_order_v2_schedule, order_numbers_v2, order_numbers_v2_first_event, Cancel, CancelCause,
    Decimal, DecimalOrderV2Error, Integer, IntegerV2Error, LimitKind, OrderNumbersV2Error,
    OrderedOperands, OrderingOperator, Rational, RationalV2Error, Reservation, ReservationDenied,
    ScalarLimits,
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
    // 1 + u32::MAX = 4,294,967,296, denied at the first grant.
    let (left, right) = (decimal(1, 0), decimal(1, u32::MAX));
    let operands = OrderedOperands::Decimals(&left, &right);
    let (kind, block) = order_numbers_v2_first_event(operands).expect("schedule");
    assert_eq!(block, Some(0));
    assert!(matches!(kind, EventKind::BulkCapacity(_)));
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
    assert_eq!(requests.get(), 0);
    for kind in [
        LimitKind::WorkUnits,
        LimitKind::ResultUnits,
        LimitKind::DecimalDigits,
        LimitKind::IntegerBits,
    ] {
        assert_eq!(cursor.snapshot().consumed(kind), Some(0), "{kind:?}");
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
    // Total 23 W, then retention.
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
        assert_eq!(schedule.grants(), Some(24));
        assert_eq!(
            order_numbers_v2_first_event(operands).expect("schedule"),
            (
                EventKind::BulkCapacity(filament_exact::accounting_v2::BulkPhase::MultiplyCapacity),
                Some(0)
            )
        );
        for operator in OPERATORS {
            let (result, work, results, pending) = run_with(operator, operands, limits(23, 1));
            assert_eq!(result, Ok(holds(operator, expected)), "{operator:?}");
            assert_eq!((work, results), (23, 1), "{operator:?}");
            assert_eq!(pending, after(24));
        }
        // The shifted side on the right orders the same pair the other way.
        let operands = OrderedOperands::Decimals(&right, &left);
        let (result, work, results, _) =
            run_with(OrderingOperator::Greater, operands, limits(23, 1));
        assert_eq!(result, Ok(expected == Ordering::Less));
        assert_eq!((work, results), (23, 1));
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn bulk_decimal_one_short_work_and_result_retention() {
    let c = wide();
    let (left, right) = (big_decimal(&c, 0), big_decimal(&(&c * ten_to(8) + 1), 8));
    let operands = OrderedOperands::Decimals(&left, &right);

    // W one short denies the last comparison block, with no result.
    let (result, work, results, _) = run_with(OrderingOperator::Less, operands, limits(22, 1));
    assert!(matches!(
        result,
        Err(OrderNumbersV2Error::Decimal(
            DecimalOrderV2Error::Admission(AdmissionResult::Denied(_))
        ))
    ));
    assert_eq!((work, results), (22, 0));

    // R = 0 is denied after all 23 W are paid; R = 1 is exact.
    let (result, work, results, pending) =
        run_with(OrderingOperator::Less, operands, limits(23, 0));
    assert!(
        matches!(
            result,
            Err(OrderNumbersV2Error::Decimal(
                DecimalOrderV2Error::Admission(AdmissionResult::Denied(_))
            ))
        ),
        "{result:?}"
    );
    assert_eq!((work, results), (23, 0));
    assert_eq!(pending.kind, EventKind::ResultRetention);
    let (result, ..) = run_with(OrderingOperator::Less, operands, limits(23, 1));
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
fn bulk_decimal_with_equal_scales_pays_only_the_comparison() {
    // Two 10,000-bit coefficients at one scale: no alignment, a comparison of
    // 313 limbs + 1 = 314 updates is two blocks.
    let c = wide();
    let (left, right) = (big_decimal(&c, 5), big_decimal(&(&c + 1), 5));
    let operands = OrderedOperands::Decimals(&left, &right);
    assert_eq!(
        order_numbers_v2_first_event(operands).expect("schedule"),
        (
            EventKind::BulkCompute(filament_exact::accounting_v2::BulkPhase::IntegerComparison),
            Some(0)
        )
    );
    let (result, work, results, pending) = run_with(OrderingOperator::Less, operands, limits(2, 1));
    assert_eq!(result, Ok(true));
    assert_eq!((work, results), (2, 1));
    assert_eq!(pending, after(3));
    let (result, work, ..) = run_with(OrderingOperator::Less, operands, limits(1, 1));
    assert!(result.is_err());
    assert_eq!(work, 1);
}

#[test]
#[trace("FR-418-AC-2")]
fn bulk_decimal_decided_by_length_still_pays_the_envelope() {
    // 2^9999 against 10 at scale 8: the shifted side has 3,010 + 8 digits
    // against 2, so the order is known without the power of ten. The whole
    // envelope is paid and no block is requested.
    let c = wide();
    let (left, right) = (big_decimal(&c, 0), decimal(10, 8));
    let requests = Cell::new(0);
    let operands = OrderedOperands::Decimals(&left, &right);
    let (kind, block) = order_numbers_v2_first_event(operands).expect("schedule");
    let mut account = SelectedAccount::new(limits(23, 1), event(kind, 0, block)).expect("account");
    let mut cursor = account.cursor();
    let result = order_numbers_v2(
        OrderingOperator::Greater,
        operands,
        &mut cursor,
        after,
        &mut Counting(&requests),
    );
    assert_eq!(result, Ok(true));
    assert_eq!(requests.get(), 0);
    assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(23));
}

#[test]
#[trace("FR-418-AC-2")]
fn bulk_decimal_observes_cancellation_during_the_alignment() {
    let c = wide();
    let (left, right) = (big_decimal(&c, 0), big_decimal(&(&c * ten_to(8) + 1), 8));
    let operands = OrderedOperands::Decimals(&left, &right);
    let (kind, block) = order_numbers_v2_first_event(operands).expect("schedule");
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
        &mut CancelOnReserve(cancel),
    );
    assert_eq!(
        result,
        Err(OrderNumbersV2Error::Decimal(
            DecimalOrderV2Error::CancellationObserved
        ))
    );
    assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(23));
    assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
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
