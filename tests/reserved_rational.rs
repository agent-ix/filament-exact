// SPDX-License-Identifier: AGPL-3.0-or-later
//! Reserved Rational construction (FR-416), with independent BigInt arithmetic
//! and allocator measurements outside fixture and oracle construction.

use filament_exact::accounting_v2::{
    AdmissionResult, BulkPhase, EventDescriptor, EventKind, EventLocus, SelectedAccount,
};
use filament_exact::{
    evaluate_rational_arithmetic_v2, rational_arithmetic_bits, Cancel, CancelCause, Integer,
    IntegerInterval, IntegerReserveError, LimitKind, Outcome, Rational, RationalArithmetic,
    RationalArithmeticV2Error, RationalDomain, RationalReserveError, RationalV2Error, Refusal,
    Reservation, ReservationDenied, ScalarLimits, Undefined, ZeroDenominator,
};
use ix_trace_rs::trace;
use num_bigint::BigInt;
use num_integer::Integer as _;
use num_traits::{One, Signed};

#[derive(Debug, PartialEq)]
enum Cause {
    Cancelled,
    Storage,
}

struct Provision {
    remaining: usize,
    fail_at: Option<usize>,
    cause: Option<Cause>,
    attempts: usize,
    blocks: [usize; 16],
    admitted: usize,
}

impl Provision {
    fn new(remaining: usize) -> Self {
        Self {
            remaining,
            fail_at: None,
            cause: None,
            attempts: 0,
            blocks: [0; 16],
            admitted: 0,
        }
    }
}

impl Reservation for Provision {
    fn reserve(&mut self, bytes: usize) -> Result<(), ReservationDenied> {
        let index = self.attempts;
        self.attempts += 1;
        if self.fail_at == Some(index) {
            self.cause = Some(Cause::Cancelled);
            return Err(ReservationDenied);
        }
        if bytes > self.remaining {
            self.cause = Some(Cause::Storage);
            return Err(ReservationDenied);
        }
        if let Some(slot) = self.blocks.get_mut(index) {
            *slot = bytes;
        }
        self.remaining -= bytes;
        self.admitted += bytes;
        Ok(())
    }
}

fn measure<T>(call: impl FnOnce() -> T) -> (T, allocation_counter::AllocationInfo) {
    let mut result = None;
    let info = allocation_counter::measure(|| result = Some(call()));
    (result.expect("measurement completed"), info)
}

fn integer(value: &BigInt) -> Integer {
    value.to_string().parse().expect("canonical fixture")
}

fn check_oracle(numerator: &BigInt, denominator: &BigInt) {
    let (n, d) = (integer(numerator), integer(denominator));
    let value = Rational::new_reserved(&n, &d, &mut Provision::new(usize::MAX))
        .expect("admitted nonzero denominator");
    let divisor = numerator.gcd(denominator);
    let signed_divisor = if denominator.is_negative() {
        -divisor
    } else {
        divisor
    };
    let expected_n = numerator / &signed_divisor;
    let expected_d = denominator / &signed_divisor;
    assert_eq!(value.numerator().as_big(), &expected_n);
    assert_eq!(value.denominator().as_big(), &expected_d);
    assert!(value.denominator().as_big().is_positive());
    assert_eq!(
        value.numerator().as_big().gcd(value.denominator().as_big()),
        BigInt::one()
    );
    assert_eq!(
        value.numerator().as_big() * denominator,
        numerator * value.denominator().as_big()
    );
    assert_eq!(Rational::new(n, d).expect("legacy constructor"), value);
}

#[test]
#[trace("FR-416-AC-1")]
fn zero_denominator_precedes_reservation_and_zero_numerator_is_canonical() {
    let large: Integer = "340282366920938463463374607431768211456".parse().unwrap();
    for numerator in [Integer::zero(), Integer::one(), large] {
        let mut denied = Provision::new(0);
        let (result, info) =
            measure(|| Rational::new_reserved(&numerator, &Integer::zero(), &mut denied));
        assert_eq!(
            result,
            Err(RationalReserveError::ZeroDenominator(ZeroDenominator))
        );
        assert_eq!(denied.attempts, 0);
        assert_eq!(info.count_total, 0);
    }
    for denominator in [
        Integer::one(),
        Integer::from(-1_i64),
        Integer::from(i128::MIN),
        "-340282366920938463463374607431768211456".parse().unwrap(),
    ] {
        let mut denied = Provision::new(0);
        let (result, info) =
            measure(|| Rational::new_reserved(&Integer::zero(), &denominator, &mut denied));
        let value = result.expect("zero numerator requests nothing");
        assert_eq!(value.numerator(), &Integer::zero());
        assert_eq!(value.denominator(), &Integer::one());
        assert_eq!(denied.attempts, 0);
        assert_eq!(info.count_total, 0);
    }
}

#[test]
#[trace("FR-416-AC-2")]
fn small_signs_and_inline_boundaries_match_independent_arithmetic() {
    for numerator in -24_i64..=24 {
        for denominator in -24_i64..=24 {
            if denominator != 0 {
                check_oracle(&numerator.into(), &denominator.into());
            }
        }
    }
    let min = BigInt::from(i128::MIN);
    let max = BigInt::from(i128::MAX);
    let values = [
        min.clone() - 1,
        min.clone(),
        min + 1,
        max.clone(),
        max.clone() + 1,
        max + 2,
        BigInt::from(-1),
        BigInt::from(1),
        BigInt::from(2),
    ];
    for numerator in &values {
        for denominator in &values {
            check_oracle(numerator, denominator);
        }
    }
}

#[test]
#[trace("FR-416-AC-2")]
fn large_reduced_unreduced_and_coprime_parts_match_independent_arithmetic() {
    // A fixed generator gives reproducible, varied multi-limb values without
    // introducing a second normalization algorithm or a property-test dependency.
    let mut state = 0x7218_9afe_2301_875d_u64;
    for bits in [129_usize, 191, 256, 513, 1024] {
        for _ in 0..8 {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            let factor = (BigInt::one() << bits) + BigInt::from(state | 1);
            let cases = [
                (factor.clone(), &factor + 1),
                (&factor * 35_u32, &factor * 77_u32),
                (factor.clone(), BigInt::from(3)),
                (BigInt::from(3), factor),
            ];
            for (n, d) in cases {
                for negative_n in [false, true] {
                    for negative_d in [false, true] {
                        check_oracle(
                            &if negative_n { -&n } else { n.clone() },
                            &if negative_d { -&d } else { d.clone() },
                        );
                    }
                }
            }
        }
    }
}

#[test]
#[trace("FR-416-AC-3")]
fn every_real_allocation_is_reserved_and_each_denial_releases_temporaries() {
    let factor = (BigInt::one() << 256_usize) + BigInt::from(17);
    // Expected block counts name the actual owner paths: gcd (2), sign
    // multiplication (1 when large), short division (1), long division (3).
    let cases = [
        (BigInt::from(12), BigInt::from(18), 0),
        (factor.clone(), &factor + 1, 4),
        (BigInt::one(), factor.clone(), 3),
        (&factor * 35_u32, &factor * 77_u32, 8),
        (&factor * 35_u32, -(&factor * 77_u32), 9),
        (BigInt::from(i128::MIN), BigInt::from(-1), 1),
        (BigInt::from(i128::MIN), BigInt::from(i128::MIN), 3),
    ];
    for (numerator, denominator, blocks) in cases {
        let (n, d) = (integer(&numerator), integer(&denominator));
        let mut recording = Provision::new(usize::MAX);
        // Exercise the ?Sized reservation interface as well as concrete callers.
        let reservation: &mut dyn Reservation = &mut recording;
        let (result, info) = measure(|| Rational::new_reserved(&n, &d, reservation));
        let expected = result.expect("recording provision");
        assert_eq!(recording.attempts, blocks);
        assert_eq!(info.count_total, blocks as u64);
        assert_eq!(info.bytes_total, recording.admitted as u64);

        let mut exact = Provision::new(recording.admitted);
        assert_eq!(Rational::new_reserved(&n, &d, &mut exact), Ok(expected));
        assert_eq!(exact.remaining, 0);

        for index in 0..blocks {
            let mut cancelled = Provision::new(usize::MAX);
            cancelled.fail_at = Some(index);
            let (result, info) = measure(|| Rational::new_reserved(&n, &d, &mut cancelled));
            assert_eq!(
                result,
                Err(RationalReserveError::Reserve(IntegerReserveError::Denied))
            );
            assert_eq!(cancelled.attempts, index + 1);
            assert_eq!(cancelled.cause, Some(Cause::Cancelled));
            assert_eq!(info.bytes_total, cancelled.admitted as u64);
            assert_eq!(info.count_total, index as u64);
            assert_eq!(info.bytes_current, 0, "temporary storage released");

            let prefix: usize = recording.blocks[..=index].iter().sum();
            let mut short = Provision::new(prefix - 1);
            let (result, info) = measure(|| Rational::new_reserved(&n, &d, &mut short));
            assert_eq!(
                result,
                Err(RationalReserveError::Reserve(IntegerReserveError::Denied))
            );
            assert_eq!(short.attempts, index + 1);
            assert_eq!(short.cause, Some(Cause::Storage));
            assert_eq!(info.bytes_total, short.admitted as u64);
            assert_eq!(info.count_total, index as u64);
            assert_eq!(info.bytes_current, 0);
            assert_eq!(n.as_big(), &numerator, "borrowed numerator retained");
            assert_eq!(d.as_big(), &denominator, "borrowed denominator retained");
        }
    }
}

#[test]
#[trace("FR-416-AC-2", "FR-416-AC-4")]
fn v2_euclidean_kernel_returns_reduced_canonical_values() {
    let factor = (BigInt::one() << 384_usize) + BigInt::from(29);
    let cases = [
        (
            BigInt::from(0),
            BigInt::from(-21),
            BigInt::from(0),
            BigInt::from(1),
        ),
        (factor.clone(), &factor + 1, factor.clone(), &factor + 1),
        (
            &factor * 35_u32,
            &factor * 77_u32,
            BigInt::from(5),
            BigInt::from(11),
        ),
        (
            -(&factor * 35_u32),
            -(&factor * 77_u32),
            BigInt::from(5),
            BigInt::from(11),
        ),
    ];

    for (numerator, denominator, expected_numerator, expected_denominator) in cases {
        let (n, d) = (integer(&numerator), integer(&denominator));
        let v2 = Rational::new_v2_reserved(&n, &d, &mut Provision::new(usize::MAX))
            .expect("reference Euclidean kernel value");
        assert_eq!(v2.numerator(), &integer(&expected_numerator));
        assert_eq!(v2.denominator(), &integer(&expected_denominator));
    }

    let zero = Integer::zero();
    let huge = integer(&factor);
    let mut reservation = Provision::new(usize::MAX);
    assert_eq!(
        Rational::new_v2_reserved(&huge, &zero, &mut reservation),
        Err(RationalReserveError::ZeroDenominator(ZeroDenominator))
    );
    assert_eq!(reservation.attempts, 0, "zero denominator precedes scratch");
}

#[test]
#[trace("FR-416-AC-2", "FR-416-AC-4")]
fn v2_rational_gcd_envelope_uses_checked_256_slot_blocks() {
    assert_eq!(Rational::v2_gcd_work_units(0), Some(2));
    assert_eq!(Rational::v2_gcd_work_units(1), Some(2));
    assert_eq!(Rational::v2_gcd_capacity_bytes(1), Some(152));
    let b = 1_000_u64;
    let slots = 64_u64 * (b + 1) * (b + 1) * (b + 1);
    assert_eq!(Rational::v2_gcd_work_units(b), Some(slots.div_ceil(256)));
    assert_eq!(Rational::v2_gcd_work_units(u64::MAX), None);
    assert_eq!(Rational::v2_gcd_capacity_bytes(u64::MAX), None);
}

fn rational_gcd_event(block: u64) -> EventDescriptor {
    EventDescriptor {
        kind: EventKind::BulkCapacity(BulkPhase::RationalGcd),
        stream_ordinal: block,
        phase_block: Some(block),
        locus: EventLocus::RoutePosition {
            route: 9,
            ordinal: block,
        },
    }
}

fn rational_capacity_event(block: u64) -> EventDescriptor {
    EventDescriptor {
        kind: EventKind::BulkCapacity(BulkPhase::RationalCapacity),
        stream_ordinal: block,
        phase_block: Some(block),
        locus: EventLocus::RoutePosition {
            route: 9,
            ordinal: block,
        },
    }
}

fn rational_limits(work: u64, results: u64) -> ScalarLimits {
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

#[test]
#[trace("FR-416-AC-2", "FR-416-AC-4", "FR-418-AC-2")]
fn v2_rational_cursor_admits_capacity_compute_and_result_in_order() {
    let one = Integer::one();
    let expected_next = EventDescriptor {
        kind: EventKind::Span,
        stream_ordinal: 4,
        phase_block: None,
        locus: EventLocus::RoutePosition {
            route: 9,
            ordinal: 4,
        },
    };
    let mut account = SelectedAccount::new(rational_limits(3, 1), rational_gcd_event(0))
        .expect("valid GCD cursor");
    let mut cursor = account.cursor();
    let value = Rational::new_v2(
        &one,
        &one,
        &mut cursor,
        expected_next.clone(),
        &mut Provision::new(usize::MAX),
    )
    .expect("exact capacity, compute, and result grants");
    assert_eq!(value.numerator(), &one);
    assert_eq!(value.denominator(), &one);
    assert_eq!(cursor.snapshot().consumed(LimitKind::IntegerBits), Some(1));
    assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(3));
    assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(1));
    assert_eq!(cursor.pending(), &expected_next);

    let mut account = SelectedAccount::new(rational_limits(2, 1), rational_gcd_event(0))
        .expect("valid GCD cursor");
    let mut cursor = account.cursor();
    assert!(matches!(
        Rational::new_v2(
            &one,
            &one,
            &mut cursor,
            expected_next.clone(),
            &mut Provision::new(usize::MAX),
        ),
        Err(RationalV2Error::Admission(AdmissionResult::Denied(_)))
    ));
    assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(2));
    assert_eq!(cursor.pending().phase_block, Some(1));

    let mut account = SelectedAccount::new(rational_limits(3, 0), rational_gcd_event(0))
        .expect("valid GCD cursor");
    let mut cursor = account.cursor();
    assert!(matches!(
        Rational::new_v2(
            &one,
            &one,
            &mut cursor,
            expected_next,
            &mut Provision::new(usize::MAX),
        ),
        Err(RationalV2Error::Admission(AdmissionResult::Denied(_)))
    ));
    assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(3));
    assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
}

#[test]
#[trace("FR-416-AC-4")]
fn v2_rational_zero_denominator_stops_before_cursor_or_storage() {
    let huge = integer(&((BigInt::one() << 384_usize) + BigInt::from(29)));
    let zero = Integer::zero();
    let mut account = SelectedAccount::new(rational_limits(3, 1), rational_gcd_event(0))
        .expect("valid GCD cursor");
    let mut cursor = account.cursor();
    let mut reservation = Provision::new(usize::MAX);
    assert!(matches!(
        Rational::new_v2(
            &huge,
            &zero,
            &mut cursor,
            EventDescriptor {
                kind: EventKind::Span,
                stream_ordinal: 4,
                phase_block: None,
                locus: EventLocus::RoutePosition {
                    route: 9,
                    ordinal: 4,
                },
            },
            &mut reservation,
        ),
        Err(RationalV2Error::ZeroDenominator(_))
    ));
    assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));
    assert_eq!(reservation.attempts, 0);
}

#[test]
#[trace("FR-416-AC-4")]
fn v2_rational_euclidean_kernel_preserves_typed_scratch_denial() {
    let numerator = integer(&((BigInt::one() << 512_usize) + BigInt::from(31)));
    let denominator = integer(&((BigInt::one() << 511_usize) + BigInt::from(17)));
    let mut canceled = Provision::new(usize::MAX);
    canceled.fail_at = Some(0);

    assert_eq!(
        Rational::new_v2_reserved(&numerator, &denominator, &mut canceled),
        Err(RationalReserveError::Reserve(IntegerReserveError::Denied))
    );
    assert_eq!(canceled.attempts, 1);
    assert_eq!(canceled.cause, Some(Cause::Cancelled));
}

#[test]
#[trace("FR-416-AC-4")]
fn owner_failure_conversion_preserves_typed_allocation_details() {
    for requested in [1, 16, usize::MAX] {
        let owner = IntegerReserveError::Allocation { requested };
        assert_eq!(
            RationalReserveError::from(owner),
            RationalReserveError::Reserve(IntegerReserveError::Allocation { requested })
        );
    }
    assert_eq!(
        RationalReserveError::from(IntegerReserveError::Denied),
        RationalReserveError::Reserve(IntegerReserveError::Denied)
    );
    assert_eq!(
        RationalReserveError::from(ZeroDenominator),
        RationalReserveError::ZeroDenominator(ZeroDenominator)
    );
}

struct CancelOnReserve(Cancel);

impl Reservation for CancelOnReserve {
    fn reserve(&mut self, _bytes: usize) -> Result<(), ReservationDenied> {
        self.0.cancel(CancelCause::Deadline);
        Ok(())
    }
}

/// The continuation after the result event, which follows `grants` bulk grants.
fn arithmetic_next(operation: RationalArithmetic<'_>) -> EventDescriptor {
    let (bits, products, add_limbs, copy_limbs) = match operation {
        RationalArithmetic::Add(left, right) | RationalArithmetic::Subtract(left, right) => (
            left.max_part_bits().max(right.max_part_bits()),
            3_u64,
            left.max_part_bits()
                .max(right.max_part_bits())
                .checked_mul(2)
                .unwrap()
                .div_ceil(32)
                .max(1),
            0,
        ),
        RationalArithmetic::Multiply(left, right) | RationalArithmetic::Divide(left, right) => {
            (left.max_part_bits().max(right.max_part_bits()), 2, 0, 0)
        }
        RationalArithmetic::Negate(value) => (
            value.max_part_bits(),
            0,
            value.max_part_bits().div_ceil(32).max(1),
            value.max_part_bits().div_ceil(32).max(1),
        ),
    };
    let b = bits.max(1);
    let n = b.div_ceil(32).max(1);
    let a = 2 * n + 1;
    let scratch = if n < 64 { 0 } else { 4 * (8 * n + 512) };
    let multiply_capacity = 4 * a + scratch;
    let add_capacity = if matches!(
        operation,
        RationalArithmetic::Add(..) | RationalArithmetic::Subtract(..)
    ) {
        4 * (add_limbs + 1)
    } else {
        0
    };
    let gcd_bits = match operation {
        RationalArithmetic::Add(..) | RationalArithmetic::Subtract(..) => 2 * b + 1,
        RationalArithmetic::Multiply(..) | RationalArithmetic::Divide(..) => 2 * b,
        RationalArithmetic::Negate(..) => b,
    };
    let capacity = products * multiply_capacity
        + add_capacity
        + if matches!(operation, RationalArithmetic::Negate(..)) {
            4 * (n + 1) + operation_denominator_copy_capacity(operation)
        } else {
            0
        }
        + Rational::v2_gcd_capacity_bytes(gcd_bits).expect("bounded");
    let capacity_grants = capacity.div_ceil(512);
    let product_grants = products * ((a + 255) / 256 + (n * n + 255) / 256 + (a + 255) / 256);
    let add_work = if add_limbs == 0 { 0 } else { 5 * add_limbs + 6 };
    let copy_work = copy_limbs;
    let grants = capacity_grants
        + product_grants
        + (add_work + 255) / 256
        + (copy_work + 255) / 256
        + Rational::v2_gcd_work_units(gcd_bits).expect("bounded");
    EventDescriptor {
        kind: EventKind::Span,
        stream_ordinal: grants + 1,
        phase_block: None,
        locus: EventLocus::RoutePosition {
            route: 9,
            ordinal: grants + 1,
        },
    }
}

fn operation_denominator_copy_capacity(operation: RationalArithmetic<'_>) -> u64 {
    match operation {
        RationalArithmetic::Negate(value) => {
            let bits = value.max_part_bits();
            if bits <= 127 {
                0
            } else {
                4 * bits.div_ceil(32).max(1)
            }
        }
        _ => 0,
    }
}

fn rational(numerator: &BigInt, denominator: &BigInt) -> Rational {
    Rational::new(integer(numerator), integer(denominator)).expect("nonzero denominator")
}

/// Bulk grants for a product of two coprime 33-bit-part rationals.
fn product_fixture() -> (Rational, Rational, BigInt, BigInt, u64) {
    let a = (BigInt::one() << 33_usize) + BigInt::from(1);
    let b = (BigInt::one() << 33_usize) + BigInt::from(3);
    let c = (BigInt::one() << 33_usize) + BigInt::from(5);
    let d = (BigInt::one() << 33_usize) + BigInt::from(9);
    let left = rational(&a, &b);
    let right = rational(&c, &d);
    let operation = RationalArithmetic::Multiply(&left, &right);
    let grants = arithmetic_next(operation).stream_ordinal - 1;
    (left, right, &a * &c, &b * &d, grants)
}

#[test]
#[trace("FR-416-AC-2", "FR-418-AC-2")]
fn v2_rational_arithmetic_bulk_grants_exact_and_one_short() {
    let (left, right, numerator, denominator, grants) = product_fixture();
    let operation = RationalArithmetic::Multiply(&left, &right);

    let mut account = SelectedAccount::new(rational_limits(grants, 1), rational_capacity_event(0))
        .expect("valid rational arithmetic cursor");
    let mut cursor = account.cursor();
    let outcome = evaluate_rational_arithmetic_v2(
        operation,
        None,
        &mut cursor,
        arithmetic_next(operation),
        &mut Provision::new(usize::MAX),
    )
    .expect("exact grants");
    let Outcome::Completed(value) = outcome else {
        panic!("expected a completed rational");
    };
    assert_eq!(value, rational(&numerator, &denominator));
    assert_eq!(
        cursor.snapshot().consumed(LimitKind::WorkUnits),
        Some(grants)
    );
    assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(1));
    assert_eq!(
        cursor.snapshot().consumed(LimitKind::ValueOccurrences),
        Some(2)
    );

    let mut account =
        SelectedAccount::new(rational_limits(grants - 1, 1), rational_capacity_event(0))
            .expect("valid rational arithmetic cursor");
    let mut cursor = account.cursor();
    assert!(matches!(
        evaluate_rational_arithmetic_v2(
            operation,
            None,
            &mut cursor,
            arithmetic_next(operation),
            &mut Provision::new(usize::MAX),
        ),
        Err(RationalArithmeticV2Error::Normalization(
            RationalV2Error::Admission(AdmissionResult::Denied(_))
        ))
    ));
    // Spend already granted stays; the denied grant and the result do not land.
    assert_eq!(
        cursor.snapshot().consumed(LimitKind::WorkUnits),
        Some(grants - 1)
    );
    assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
}

#[test]
#[trace("FR-418-AC-4")]
fn v2_rational_arithmetic_zero_divisor_is_undefined_before_any_grant() {
    let one = rational(&BigInt::from(1), &BigInt::from(2));
    let zero = Rational::from_integer(Integer::zero());
    let mut account = SelectedAccount::new(rational_limits(0, 0), rational_capacity_event(0))
        .expect("valid GCD cursor");
    let mut cursor = account.cursor();
    let mut reservation = Provision::new(usize::MAX);
    let outcome = evaluate_rational_arithmetic_v2(
        RationalArithmetic::Divide(&one, &zero),
        None,
        &mut cursor,
        arithmetic_next(RationalArithmetic::Divide(&one, &zero)),
        &mut reservation,
    )
    .expect("undefined is an outcome");
    assert!(matches!(
        outcome,
        Outcome::Undefined(Undefined::DivisionByZero)
    ));
    assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));
    assert_eq!(cursor.pending(), &rational_capacity_event(0));
    assert_eq!(reservation.attempts, 0);
}

#[test]
#[trace("FR-418-AC-2")]
fn v2_rational_arithmetic_equivalent_fractions_give_equal_values() {
    let half = rational(&BigInt::from(1), &BigInt::from(2));
    let third = rational(&BigInt::from(1), &BigInt::from(3));
    let five = rational(&BigInt::from(5), &BigInt::from(1));
    let six = rational(&BigInt::from(6), &BigInt::from(1));
    let run = |operation: RationalArithmetic<'_>| {
        let mut account = SelectedAccount::new(
            rational_limits(u64::MAX, u64::MAX),
            rational_capacity_event(0),
        )
        .expect("valid GCD cursor");
        let mut cursor = account.cursor();
        match evaluate_rational_arithmetic_v2(
            operation,
            None,
            &mut cursor,
            arithmetic_next(operation),
            &mut Provision::new(usize::MAX),
        )
        .expect("admitted")
        {
            Outcome::Completed(value) => value,
            other => panic!("expected completion, got {other:?}"),
        }
    };
    let sum = run(RationalArithmetic::Add(&half, &third));
    let quotient = run(RationalArithmetic::Divide(&five, &six));
    assert_eq!(sum, quotient);
    assert_eq!(sum, rational(&BigInt::from(10), &BigInt::from(12)));
    let negated = run(RationalArithmetic::Negate(&sum));
    assert_eq!(negated, rational(&BigInt::from(-5), &BigInt::from(6)));
    let difference = run(RationalArithmetic::Subtract(&half, &half));
    assert_eq!(difference, Rational::from_integer(Integer::zero()));
}

#[test]
#[trace("FR-416-AC-2", "FR-418-AC-2")]
fn v2_rational_arithmetic_variants_pregrant_the_aggregate_schedule() {
    let half = rational(&BigInt::from(1), &BigInt::from(2));
    let third = rational(&BigInt::from(1), &BigInt::from(3));
    let operations = [
        RationalArithmetic::Add(&half, &third),
        RationalArithmetic::Subtract(&half, &third),
        RationalArithmetic::Multiply(&half, &third),
        RationalArithmetic::Divide(&half, &third),
        RationalArithmetic::Negate(&half),
    ];
    for operation in operations {
        let grants = arithmetic_next(operation).stream_ordinal - 1;
        let mut account =
            SelectedAccount::new(rational_limits(grants, 1), rational_capacity_event(0))
                .expect("valid exact schedule cursor");
        let mut cursor = account.cursor();
        assert!(matches!(
            evaluate_rational_arithmetic_v2(
                operation,
                None,
                &mut cursor,
                arithmetic_next(operation),
                &mut Provision::new(usize::MAX),
            ),
            Ok(Outcome::Completed(_))
        ));
        assert_eq!(
            cursor.snapshot().consumed(LimitKind::WorkUnits),
            Some(grants)
        );
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(1));

        let mut account =
            SelectedAccount::new(rational_limits(grants - 1, 1), rational_capacity_event(0))
                .expect("valid one-short schedule cursor");
        let mut cursor = account.cursor();
        assert!(matches!(
            evaluate_rational_arithmetic_v2(
                operation,
                None,
                &mut cursor,
                arithmetic_next(operation),
                &mut Provision::new(usize::MAX),
            ),
            Err(RationalArithmeticV2Error::Normalization(
                RationalV2Error::Admission(AdmissionResult::Denied(_))
            ))
        ));
        assert_eq!(
            cursor.snapshot().consumed(LimitKind::WorkUnits),
            Some(grants - 1)
        );
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
    }
}

#[test]
#[trace("FR-416-AC-4")]
fn v2_rational_arithmetic_observes_cancellation_during_normalization() {
    // 65-bit parts make the unreduced product exceed the native range, so the
    // kernel requests storage and polls cancellation.
    let part = |offset: u32| (BigInt::one() << 65_usize) + BigInt::from(offset);
    let left = rational(&part(1), &part(3));
    let right = rational(&part(5), &part(9));
    let operation = RationalArithmetic::Multiply(&left, &right);
    let grants = arithmetic_next(operation).stream_ordinal - 1;
    let cancel = Cancel::new();
    let mut account = SelectedAccount::new(rational_limits(grants, 1), rational_capacity_event(0))
        .expect("valid GCD cursor")
        .with_cancel(cancel.clone());
    let mut cursor = account.cursor();
    assert!(matches!(
        evaluate_rational_arithmetic_v2(
            operation,
            None,
            &mut cursor,
            arithmetic_next(operation),
            &mut CancelOnReserve(cancel),
        ),
        Err(RationalArithmeticV2Error::Normalization(
            RationalV2Error::CancellationObserved
        ))
    ));
    assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn v2_rational_arithmetic_domain_refusal_precedes_result_retention() {
    let half = rational(&BigInt::from(1), &BigInt::from(2));
    let domain = RationalDomain::new(
        IntegerInterval::new(Integer::from(0_u64), Integer::from(0_u64)).expect("interval"),
        IntegerInterval::new(Integer::from(1_u64), Integer::from(1_u64)).expect("interval"),
    )
    .expect("domain");
    let mut account = SelectedAccount::new(
        rational_limits(u64::MAX, u64::MAX),
        rational_capacity_event(0),
    )
    .expect("valid GCD cursor");
    let mut cursor = account.cursor();
    let outcome = evaluate_rational_arithmetic_v2(
        RationalArithmetic::Add(&half, &half),
        Some(&domain),
        &mut cursor,
        arithmetic_next(RationalArithmetic::Add(&half, &half)),
        &mut Provision::new(usize::MAX),
    )
    .expect("refusal is an outcome");
    assert!(matches!(
        outcome,
        Outcome::Refused(Refusal::RationalOutOfDomain { .. })
    ));
    assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
    assert_eq!(cursor.pending().kind, EventKind::ResultRetention);
}

/// Cancels the shared handle on its `at`-th storage request.
struct CancelAtRequest {
    cancel: Cancel,
    at: usize,
    seen: usize,
}

impl Reservation for CancelAtRequest {
    fn reserve(&mut self, _bytes: usize) -> Result<(), ReservationDenied> {
        if self.seen == self.at {
            self.cancel.cancel(CancelCause::Deadline);
        }
        self.seen += 1;
        Ok(())
    }
}

fn large_multiply_fixture() -> (Rational, Rational, BigInt, BigInt) {
    let part = |bits: usize, offset: u32| (BigInt::one() << bits) + BigInt::from(offset);
    let (a, b) = (part(200, 1), part(201, 3));
    let (c, d) = (part(202, 5), part(199, 9));
    (rational(&a, &b), rational(&c, &d), &a * &c, &b * &d)
}

fn gcd_grants(operation: RationalArithmetic<'_>) -> u64 {
    arithmetic_next(operation).stream_ordinal - 1
}

#[test]
#[trace("FR-416-AC-2", "FR-418-AC-2")]
fn v2_rational_arithmetic_large_parts_grant_exact_and_one_short() {
    let (left, right, numerator, denominator) = large_multiply_fixture();
    let operation = RationalArithmetic::Multiply(&left, &right);
    let grants = gcd_grants(operation);
    let bits = rational_arithmetic_bits(operation)
        .to_u64()
        .expect("bounded");
    assert!(bits > 128);

    let mut account = SelectedAccount::new(rational_limits(grants, 1), rational_capacity_event(0))
        .expect("valid GCD cursor");
    let mut cursor = account.cursor();
    let mut reservation = Provision::new(usize::MAX);
    let outcome = evaluate_rational_arithmetic_v2(
        operation,
        None,
        &mut cursor,
        arithmetic_next(operation),
        &mut reservation,
    )
    .expect("exact grants and shared scratch capacity");
    let Outcome::Completed(value) = outcome else {
        panic!("expected a completed rational");
    };
    let divisor = numerator.gcd(&denominator);
    assert_eq!(
        (
            BigInt::from(value.numerator().as_big().clone()),
            BigInt::from(value.denominator().as_big().clone())
        ),
        (&numerator / &divisor, &denominator / &divisor)
    );
    assert!(reservation.admitted > 16);
    let n = bits.div_ceil(32).max(1);
    let total_capacity = 2 * (4 * (2 * n + 1) + 4 * (8 * n + 512))
        + Rational::v2_gcd_capacity_bytes(bits).expect("bounded");
    assert!(reservation.admitted as u64 <= total_capacity);

    let mut account =
        SelectedAccount::new(rational_limits(grants - 1, 1), rational_capacity_event(0))
            .expect("valid GCD cursor");
    let mut cursor = account.cursor();
    assert!(matches!(
        evaluate_rational_arithmetic_v2(
            operation,
            None,
            &mut cursor,
            arithmetic_next(operation),
            &mut Provision::new(usize::MAX),
        ),
        Err(RationalArithmeticV2Error::Normalization(
            RationalV2Error::Admission(AdmissionResult::Denied(_))
        ))
    ));
    assert_eq!(
        cursor.snapshot().consumed(LimitKind::WorkUnits),
        Some(grants - 1)
    );
    assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
}

#[test]
#[trace("FR-416-AC-4", "FR-418-AC-2")]
fn v2_rational_arithmetic_cancellation_inside_the_gcd_loop_is_observed() {
    let (left, right, _, _) = large_multiply_fixture();
    let operation = RationalArithmetic::Multiply(&left, &right);
    let grants = gcd_grants(operation);

    // Count the storage requests of an uncancelled run, then cancel halfway:
    // far past the cross products, inside the Euclidean loop.
    let mut account = SelectedAccount::new(rational_limits(grants, 1), rational_capacity_event(0))
        .expect("cursor");
    let mut cursor = account.cursor();
    let mut counting = Provision::new(usize::MAX);
    let _ = evaluate_rational_arithmetic_v2(
        operation,
        None,
        &mut cursor,
        arithmetic_next(operation),
        &mut counting,
    )
    .expect("uncancelled run");
    assert!(counting.attempts > 20, "attempts {}", counting.attempts);

    let cancel = Cancel::new();
    let mut account = SelectedAccount::new(rational_limits(grants, 1), rational_capacity_event(0))
        .expect("cursor")
        .with_cancel(cancel.clone());
    let mut cursor = account.cursor();
    let mut reservation = CancelAtRequest {
        cancel,
        at: counting.attempts / 2,
        seen: 0,
    };
    assert!(matches!(
        evaluate_rational_arithmetic_v2(
            operation,
            None,
            &mut cursor,
            arithmetic_next(operation),
            &mut reservation,
        ),
        Err(RationalArithmeticV2Error::Normalization(
            RationalV2Error::CancellationObserved
        ))
    ));
    assert!(reservation.seen > reservation.at);
    assert_eq!(
        cursor.snapshot().consumed(LimitKind::WorkUnits),
        Some(grants)
    );
    assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
    assert_eq!(cursor.pending().kind, EventKind::ResultRetention);
}
