// SPDX-License-Identifier: AGPL-3.0-or-later
//! IEEE-to-rational conversion on the caller's cursor.
//!
//! The sizes are derived by hand. A finite value is `odd * 2^e` with `odd`
//! odd: for `e >= 0` the parts are `(odd << e, 1)` and for `e < 0` they are
//! `(odd, 1 << -e)`, so a part of `b` bits has `ceil(b / 32)` limbs and the
//! size gate is the larger of the operand width and the larger part's bits.
//! `binary64` `2^-1074` (the smallest subnormal, bits `1`) has a 1075-bit
//! denominator of 34 limbs, 136 bytes, and a one-limb numerator; its 35
//! updates and 136 bytes are under 256 and 512, so every value of either
//! supported width is ordinary: one `ScalarSize` grant, no work.

use std::cell::RefCell;

use filament_exact::accounting_v2::{
    AdmissionResult, Counter, Cursor, EventDescriptor, EventKind, EventLocus, InvalidRequest,
    PreflightStop, SelectedAccount,
};
use filament_exact::{
    ieee_to_rational_unretained_v2, ieee_to_rational_unretained_v2_grants,
    ieee_to_rational_unretained_v2_with_funding, ieee_to_rational_v2, ieee_to_rational_v2_grants,
    ieee_to_rational_v2_with_funding, Cancel, CancelCause, ExactScalar, IeeeOperand,
    IeeeRationalV2Error, IeeeRationalV2Schedule, IeeeValue, IeeeWidth, IllTyped, IllTypedCause,
    Integer, IntegerInterval, IntegerReserveError, LimitKind, Outcome, Rational, RationalDomain,
    Refusal, Reservation, ReservationDenied, ScalarLimits, Undefined, V2Funded,
    ValueFundingRequest,
};
use ix_trace_rs::trace;
use num_bigint::BigInt;

struct Permit;

impl Reservation for Permit {
    fn reserve(&mut self, _bytes: usize) -> Result<(), ReservationDenied> {
        Ok(())
    }
}

fn start() -> EventDescriptor {
    EventDescriptor {
        kind: EventKind::ScalarSize,
        stream_ordinal: 0,
        phase_block: None,
        locus: EventLocus::RoutePosition {
            route: 9,
            ordinal: 0,
        },
    }
}

/// The owner's next event: of a kind the entries never compare.
fn owner(ordinal: u64) -> EventDescriptor {
    EventDescriptor {
        kind: EventKind::Span,
        stream_ordinal: ordinal,
        ..start()
    }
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

fn account(limits: ScalarLimits) -> SelectedAccount {
    SelectedAccount::new(limits, start()).expect("a size event opens an account")
}

fn consumed(cursor: &Cursor<'_>, kind: LimitKind) -> u64 {
    cursor.snapshot().consumed(kind).expect("counter")
}

/// What a run paid: IntegerBits, ValueOccurrences, W, R and the pending ordinal.
fn paid(cursor: &Cursor<'_>) -> [u64; 5] {
    [
        consumed(cursor, LimitKind::IntegerBits),
        consumed(cursor, LimitKind::ValueOccurrences),
        consumed(cursor, LimitKind::WorkUnits),
        consumed(cursor, LimitKind::ResultUnits),
        cursor.pending().stream_ordinal,
    ]
}

fn f64v(value: f64) -> IeeeValue {
    IeeeValue::binary64(value.to_bits())
}

fn f32v(value: f32) -> IeeeValue {
    IeeeValue::binary32(value.to_bits())
}

fn ratio(numerator: &BigInt, denominator: &BigInt) -> Rational {
    Rational::new(
        Integer::from_big(numerator.clone()),
        Integer::from_big(denominator.clone()),
    )
    .expect("nonzero denominator")
}

fn power_of_two(exponent: u32) -> BigInt {
    BigInt::from(1) << exponent
}

/// The value through the unretained entry on a fresh unlimited account.
fn convert(value: IeeeValue) -> Outcome<Rational> {
    let mut account = account(limits());
    let mut cursor = account.cursor();
    ieee_to_rational_unretained_v2(value, None, &mut cursor, owner(1), &mut Permit)
        .expect("grants")
        .expect("typed")
}

/// Independently decode the IEEE fields and form the exact binary rational.
fn native_exact_ratio(value: IeeeValue) -> Rational {
    let (fraction_bits, exponent_bits, bias) = match value.width() {
        IeeeWidth::Binary32 => (23_u32, 8_u32, 127_i32),
        IeeeWidth::Binary64 => (52_u32, 11_u32, 1023_i32),
    };
    let bits = value.bits();
    let fraction_mask = (1_u64 << fraction_bits) - 1;
    let exponent_mask = (1_u64 << exponent_bits) - 1;
    let fraction = bits & fraction_mask;
    let exponent = (bits >> fraction_bits) & exponent_mask;
    assert_ne!(exponent, exponent_mask, "oracle accepts finite values only");
    if exponent == 0 && fraction == 0 {
        return Rational::new(Integer::zero(), Integer::one()).unwrap();
    }

    let significand = if exponent == 0 {
        fraction
    } else {
        (1_u64 << fraction_bits) | fraction
    };
    let binary_exponent = if exponent == 0 {
        1 - bias - fraction_bits as i32
    } else {
        exponent as i32 - bias - fraction_bits as i32
    };
    let mut numerator = BigInt::from(significand);
    let negative = bits & (1_u64 << (fraction_bits + exponent_bits)) != 0;
    if negative {
        numerator = -numerator;
    }
    let mut denominator = BigInt::from(1_u8);
    if binary_exponent >= 0 {
        numerator <<= binary_exponent as usize;
    } else {
        denominator <<= (-binary_exponent) as usize;
    }
    ratio(&numerator, &denominator)
}

/// Values of both widths: signed zeros, subnormals, the boundaries between
/// subnormal and normal, ordinary values and the extremes.
fn finite_table() -> Vec<IeeeValue> {
    let mut table = vec![
        f64v(0.0),
        f64v(-0.0),
        IeeeValue::binary64(1),
        IeeeValue::binary64(0x8000_0000_0000_0001),
        IeeeValue::binary64(0x000f_ffff_ffff_ffff),
        IeeeValue::binary64(0x0010_0000_0000_0000),
        f64v(f64::MIN_POSITIVE),
        f64v(1.0),
        f64v(-1.0),
        f64v(0.1),
        f64v(-2.5),
        f64v(3.0),
        f64v(0.75),
        f64v(6.02214076e23),
        f64v(f64::EPSILON),
        f64v(f64::MAX),
        f64v(f64::MIN),
        f32v(0.0),
        f32v(-0.0),
        IeeeValue::binary32(1),
        IeeeValue::binary32(0x007f_ffff),
        IeeeValue::binary32(0x0080_0000),
        f32v(1.0),
        f32v(0.1),
        f32v(-16777216.0),
        f32v(f32::MAX),
        f32v(f32::MIN),
    ];
    // Every binary32 exponent with an odd and an even fraction.
    for biased in [1_u32, 2, 23, 24, 126, 127, 128, 150, 151, 253, 254] {
        for fraction in [0_u32, 1, 0x40_0000, 0x7f_ffff] {
            table.push(IeeeValue::binary32((biased << 23) | fraction));
            table.push(IeeeValue::binary32(0x8000_0000 | (biased << 23) | fraction));
        }
    }
    table
}

#[test]
#[trace("FR-418-AC-2")]
fn finite_values_match_the_independent_binary_rational_oracle() {
    for value in finite_table() {
        let converted = convert(value).completed().expect("finite converts");
        assert_eq!(
            converted,
            native_exact_ratio(value),
            "bits {:#x}",
            value.bits()
        );
        assert!(
            !converted.denominator().is_negative(),
            "bits {:#x}",
            value.bits()
        );
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn hand_pinned_parts_are_in_lowest_terms() {
    let cases = [
        (f64v(0.5), BigInt::from(1), BigInt::from(2)),
        (f64v(0.75), BigInt::from(3), BigInt::from(4)),
        (f64v(-2.5), BigInt::from(-5), BigInt::from(2)),
        (f64v(6.0), BigInt::from(6), BigInt::from(1)),
        (f64v(-0.0), BigInt::from(0), BigInt::from(1)),
        (IeeeValue::binary64(1), BigInt::from(1), power_of_two(1074)),
        (
            IeeeValue::binary64(0x8000_0000_0000_0001),
            BigInt::from(-1),
            power_of_two(1074),
        ),
        (
            f64v(f64::MAX),
            ((BigInt::from(1) << 53_u32) - 1) << 971_u32,
            BigInt::from(1),
        ),
        (IeeeValue::binary32(1), BigInt::from(1), power_of_two(149)),
        (
            f32v(f32::MAX),
            ((BigInt::from(1) << 24_u32) - 1) << 104_u32,
            BigInt::from(1),
        ),
        // 0.1f32 = 13421773 / 2^27.
        (f32v(0.1), BigInt::from(13_421_773), power_of_two(27)),
    ];
    for (value, numerator, denominator) in cases {
        let converted = convert(value).completed().expect("finite converts");
        assert_eq!(
            converted,
            ratio(&numerator, &denominator),
            "bits {:#x}",
            value.bits()
        );
        assert_eq!(converted.numerator(), &Integer::from_big(numerator));
        assert_eq!(converted.denominator(), &Integer::from_big(denominator));
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn non_finite_classes_are_undefined() {
    let class_table = [
        f64v(f64::INFINITY),
        f64v(f64::NEG_INFINITY),
        f64v(f64::NAN),
        IeeeValue::binary64(0x7ff0_0000_0000_0001),
        IeeeValue::binary64(0xfff8_0000_0000_0001),
        f32v(f32::INFINITY),
        f32v(f32::NEG_INFINITY),
        f32v(f32::NAN),
        IeeeValue::binary32(0x7f80_0001),
    ];
    for value in class_table {
        let outcome = convert(value);
        assert_eq!(
            outcome,
            Outcome::Undefined(Undefined::IeeeNotFinite),
            "bits {:#x}",
            value.bits()
        );
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn an_exact_operand_is_ill_typed_before_anything_is_consumed() {
    let integer = Integer::from(7_i64);
    let operand = IeeeOperand::Exact(ExactScalar::from(&integer));
    let mut account = account(limits());
    let mut cursor = account.cursor();
    let mut requests = 0_u32;
    let result = ieee_to_rational_unretained_v2_with_funding(
        operand,
        None,
        &mut cursor,
        owner(1),
        &mut |_: ValueFundingRequest| {
            requests += 1;
            Ok::<(), ()>(())
        },
    )
    .expect("typed");
    assert_eq!(
        result,
        Err(IllTyped {
            cause: IllTypedCause::IeeeWithExactOperand
        })
    );
    assert_eq!(requests, 0);
    assert_eq!(paid(&cursor), [0; 5]);
    assert_eq!(ieee_to_rational_unretained_v2_grants(operand), Ok(0));
    assert_eq!(ieee_to_rational_v2_grants(operand), Ok(0));
}

#[test]
#[trace("FR-418-AC-2")]
fn an_ordinary_conversion_is_one_size_grant_with_no_work_and_no_result() {
    // (value, IntegerBits, pending ordinal after)
    let cases = [
        // 1.0 is 1/1: the width, 64, is the larger.
        (f64v(1.0), 64),
        (f64v(-0.0), 64),
        (f32v(1.0), 32),
        // 2^-1074 has a 1075-bit denominator, 2^-149 a 150-bit one.
        (IeeeValue::binary64(1), 1075),
        (IeeeValue::binary32(1), 150),
        // (2^53 - 1) * 2^971 has a 1024-bit numerator.
        (f64v(f64::MAX), 1024),
        // (2^24 - 1) * 2^104 has a 128-bit numerator.
        (f32v(f32::MAX), 128),
    ];
    for (value, bits) in cases {
        assert_eq!(ieee_to_rational_unretained_v2_grants(value), Ok(1));
        let mut account = account(limits());
        let mut cursor = account.cursor();
        ieee_to_rational_unretained_v2(value, None, &mut cursor, owner(1), &mut Permit)
            .expect("grants")
            .expect("typed")
            .completed()
            .expect("completed");
        assert_eq!(
            paid(&cursor),
            [bits, 1, 0, 0, 1],
            "bits {:#x}",
            value.bits()
        );
        assert_eq!(cursor.pending(), &owner(1));
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn the_size_gate_is_exact_and_one_short_denies_before_any_write() {
    // 2^-1074: IntegerBits 1075 passes, 1074 denies on the one grant.
    let value = IeeeValue::binary64(1);
    for (limit, passes) in [(1075_u64, true), (1074, false), (64, false)] {
        let mut account = account(ScalarLimits {
            integer_bits: limit,
            ..limits()
        });
        let mut cursor = account.cursor();
        let requests = RefCell::new(Vec::new());
        let result = ieee_to_rational_unretained_v2_with_funding(
            value,
            None,
            &mut cursor,
            owner(1),
            &mut |request| {
                requests.borrow_mut().push(request);
                Ok::<(), ()>(())
            },
        );
        if passes {
            assert!(result.is_ok());
            assert_eq!(paid(&cursor), [1075, 1, 0, 0, 1]);
        } else {
            let Err(V2Funded::Accounting(IeeeRationalV2Error::Preflight(PreflightStop::Denied(
                denial,
            )))) = result
            else {
                panic!("a size denial, got {result:?}");
            };
            assert_eq!(denial.denied.counter, Counter::Size(LimitKind::IntegerBits));
            assert_eq!(denial.denied.limit, limit);
            assert_eq!(denial.denied.next, 1075);
            assert!(requests.borrow().is_empty(), "no write before the denial");
            assert_eq!(paid(&cursor), [0; 5]);
        }
    }
    // One occurrence: a limit of zero denies, one passes.
    for (limit, passes) in [(1_u64, true), (0, false)] {
        let mut account = account(ScalarLimits {
            value_occurrences: limit,
            ..limits()
        });
        let mut cursor = account.cursor();
        let result =
            ieee_to_rational_unretained_v2(f64v(1.0), None, &mut cursor, owner(1), &mut Permit);
        assert_eq!(result.is_ok(), passes);
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn work_is_never_paid_by_an_ordinary_conversion() {
    let mut account = account(ScalarLimits {
        work_units: 0,
        ..limits()
    });
    let mut cursor = account.cursor();
    ieee_to_rational_unretained_v2(
        IeeeValue::binary64(1),
        None,
        &mut cursor,
        owner(1),
        &mut Permit,
    )
    .expect("W 0 suffices")
    .expect("typed")
    .completed()
    .expect("completed");
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 0);
}

#[test]
#[trace("FR-418-AC-2")]
fn the_schedule_thresholds_are_inclusive_and_bulk_is_sized_from_the_parts() {
    // A part of at most 127 bits is inline and a heap part is 4 * limbs bytes.
    // Updates are limbs of both parts: numerator 1 + 4 (128 bits) is 5.
    let schedule = IeeeRationalV2Schedule::of_dyadic(64, 1, 127).expect("schedule");
    assert_eq!(
        (
            schedule.integer_bits,
            schedule.heap_bytes,
            schedule.updates,
            schedule.is_bulk(),
            schedule.grants()
        ),
        (128, 16, 5, false, 1)
    );
    // 2^-4093 has a 4094-bit denominator: 128 limbs, 512 bytes, 129 updates,
    // the inclusive byte bound: ordinary.
    let at_bytes = IeeeRationalV2Schedule::of_dyadic(64, 1, -4093).expect("schedule");
    assert_eq!(
        (at_bytes.heap_bytes, at_bytes.updates, at_bytes.is_bulk()),
        (512, 129, false)
    );
    // 2^-4096 has a 4097-bit denominator: 129 limbs, 516 bytes and 130
    // updates, over the byte bound: bulk with ceil(516 / 512) = 2 capacity and
    // ceil(130 / 256) = 1 compute blocks.
    let over_bytes = IeeeRationalV2Schedule::of_dyadic(64, 1, -4096).expect("schedule");
    assert_eq!(
        (
            over_bytes.heap_bytes,
            over_bytes.updates,
            over_bytes.capacity_blocks,
            over_bytes.compute_blocks,
            over_bytes.grants()
        ),
        (516, 130, 2, 1, 3)
    );
    // A binary128 value 2^16383 is 16384 bits, 512 limbs, 2048 bytes and 513
    // updates: 4 capacity and 3 compute blocks.
    let wide = IeeeRationalV2Schedule::of_dyadic(128, 1, 16383).expect("schedule");
    assert_eq!(
        (wide.capacity_blocks, wide.compute_blocks, wide.grants()),
        (4, 3, 7)
    );
    // Both public widths are ordinary at every finite value.
    for value in [
        IeeeValue::binary64(1),
        f64v(f64::MAX),
        IeeeValue::binary32(1),
        f32v(f32::MAX),
    ] {
        assert!(!IeeeRationalV2Schedule::of_value(value)
            .expect("schedule")
            .is_bulk());
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn a_non_finite_operand_pays_the_width_gate_before_it_is_undefined() {
    // The caller cursor grants the width gate before classifying the value.
    for (limit, denied) in [(64_u64, false), (63, true)] {
        let mut account = account(ScalarLimits {
            integer_bits: limit,
            ..limits()
        });
        let mut cursor = account.cursor();
        let result = ieee_to_rational_unretained_v2(
            f64v(f64::NAN),
            None,
            &mut cursor,
            owner(1),
            &mut Permit,
        );
        if denied {
            assert!(matches!(
                result,
                Err(IeeeRationalV2Error::Preflight(PreflightStop::Denied(_)))
            ));
            assert_eq!(paid(&cursor), [0; 5]);
        } else {
            assert_eq!(
                result.expect("grant").expect("typed"),
                Outcome::Undefined(Undefined::IeeeNotFinite)
            );
            assert_eq!(paid(&cursor), [64, 1, 0, 0, 1]);
        }
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn the_domain_refuses_after_every_grant() {
    let domain = RationalDomain::new(
        IntegerInterval::new(Integer::from(-1_i64), Integer::from(1_i64)).unwrap(),
        IntegerInterval::new(Integer::one(), Integer::from(8_i64)).unwrap(),
    )
    .unwrap();
    // 0.5 is inside; 3.0 and 2^-20 are outside.
    for (value, inside) in [
        (f64v(0.5), true),
        (f64v(-0.0), true),
        (f64v(3.0), false),
        (f64v(1.0 / 1_048_576.0), false),
    ] {
        let mut account = account(limits());
        let mut cursor = account.cursor();
        let outcome = ieee_to_rational_unretained_v2(
            value,
            Some(&domain),
            &mut cursor,
            owner(1),
            &mut Permit,
        )
        .expect("grants")
        .expect("typed");
        match (inside, outcome) {
            (true, Outcome::Completed(_)) => {}
            (false, Outcome::Refused(refusal)) => {
                assert_eq!(refusal.code(), Some("ieee_rational_out_of_domain"));
                let Refusal::IeeeRationalOutOfDomain { target } = refusal else {
                    panic!("the IEEE refusal variant");
                };
                assert_eq!(*target, domain);
            }
            (_, other) => panic!("unexpected {other:?}"),
        }
        // Every grant was made either way.
        assert_eq!(consumed(&cursor, LimitKind::ValueOccurrences), 1);
        assert_eq!(cursor.pending(), &owner(1));
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn a_misplaced_next_event_is_an_invalid_request_and_consumes_nothing() {
    let mut account = account(limits());
    let mut cursor = account.cursor();
    let result =
        ieee_to_rational_unretained_v2(f64v(1.0), None, &mut cursor, owner(2), &mut Permit);
    assert!(matches!(
        result,
        Err(IeeeRationalV2Error::Preflight(PreflightStop::Invalid(
            InvalidRequest::NextOrdinal { .. }
        )))
    ));
    assert_eq!(paid(&cursor), [0; 5]);
}

/// 2^-1074: the numerator is inline (one limb), the denominator is 34 limbs
/// on the heap.
fn smallest_subnormal_requests() -> Vec<ValueFundingRequest> {
    vec![
        ValueFundingRequest::Work { units: 1 },
        ValueFundingRequest::Work { units: 1 },
        ValueFundingRequest::InitializeInteger {
            previous_limbs32: 0,
            initialized_limbs32: 1,
        },
        ValueFundingRequest::Reserve { bytes: 136 },
        ValueFundingRequest::Work { units: 34 },
        ValueFundingRequest::InitializeInteger {
            previous_limbs32: 0,
            initialized_limbs32: 34,
        },
    ]
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn the_native_requests_are_shown_once_in_order_with_the_exact_block() {
    let mut account = account(limits());
    let mut cursor = account.cursor();
    let mut seen = Vec::new();
    ieee_to_rational_unretained_v2_with_funding(
        IeeeValue::binary64(1),
        None,
        &mut cursor,
        owner(1),
        &mut |request| {
            seen.push(request);
            Ok::<(), ()>(())
        },
    )
    .expect("grants")
    .expect("typed")
    .completed()
    .expect("completed");
    assert_eq!(seen, smallest_subnormal_requests());

    // 1.0 is 1/1: the operand, then both inline parts.
    let mut account = self::account(limits());
    let mut cursor = account.cursor();
    let mut seen = Vec::new();
    ieee_to_rational_unretained_v2_with_funding(
        f64v(1.0),
        None,
        &mut cursor,
        owner(1),
        &mut |request| {
            seen.push(request);
            Ok::<(), ()>(())
        },
    )
    .expect("grants")
    .expect("typed")
    .completed();
    let initialized = ValueFundingRequest::InitializeInteger {
        previous_limbs32: 0,
        initialized_limbs32: 1,
    };
    assert_eq!(
        seen,
        [
            ValueFundingRequest::Work { units: 1 },
            ValueFundingRequest::Work { units: 1 },
            initialized,
            ValueFundingRequest::Work { units: 1 },
            initialized,
        ]
    );

    // A NaN is shown the operand request alone.
    let mut account = self::account(limits());
    let mut cursor = account.cursor();
    let mut seen = Vec::new();
    ieee_to_rational_unretained_v2_with_funding(
        f64v(f64::NAN),
        None,
        &mut cursor,
        owner(1),
        &mut |request| {
            seen.push(request);
            Ok::<(), ()>(())
        },
    )
    .expect("grants")
    .expect("typed")
    .completed();
    assert_eq!(seen, [ValueFundingRequest::Work { units: 1 }]);
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn a_callback_refusal_at_every_request_returns_the_callers_error_and_pays_nothing() {
    let total = smallest_subnormal_requests().len();
    for refuse_at in 0..total {
        let mut account = account(limits());
        let mut cursor = account.cursor();
        let mut index = 0_usize;
        let result = ieee_to_rational_unretained_v2_with_funding(
            IeeeValue::binary64(1),
            None,
            &mut cursor,
            owner(1),
            &mut |_| {
                let current = index;
                index += 1;
                if current == refuse_at {
                    Err(format!("refused {current}"))
                } else {
                    Ok(())
                }
            },
        );
        assert_eq!(
            result,
            Err(V2Funded::Funding(format!("refused {refuse_at}"))),
            "request {refuse_at}"
        );
        assert_eq!(index, refuse_at + 1, "no request after the refusal");
        // The ordinary grant is committed after the writes, so nothing is paid.
        assert_eq!(paid(&cursor), [0; 5]);
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn the_reservation_denial_is_a_kernel_stop() {
    struct DenyReserve;
    impl Reservation for DenyReserve {
        fn reserve(&mut self, _bytes: usize) -> Result<(), ReservationDenied> {
            Err(ReservationDenied)
        }
    }
    let mut account = account(limits());
    let mut cursor = account.cursor();
    let result = ieee_to_rational_unretained_v2(
        IeeeValue::binary64(1),
        None,
        &mut cursor,
        owner(1),
        &mut DenyReserve,
    );
    assert_eq!(
        result,
        Err(IeeeRationalV2Error::Kernel(IntegerReserveError::Denied))
    );
    assert_eq!(paid(&cursor), [0; 5]);
    // 1.0 is inline and never reserves.
    let mut account = self::account(limits());
    let mut cursor = account.cursor();
    assert!(ieee_to_rational_unretained_v2(
        f64v(1.0),
        None,
        &mut cursor,
        owner(1),
        &mut DenyReserve
    )
    .is_ok());
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn a_cancelled_cursor_consumes_nothing_and_asks_nothing() {
    let cancel = Cancel::new();
    cancel.cancel(CancelCause::Deadline);
    let mut account = account(limits()).with_cancel(cancel);
    let mut cursor = account.cursor();
    let mut requests = 0_u32;
    let result = ieee_to_rational_unretained_v2_with_funding(
        IeeeValue::binary64(1),
        None,
        &mut cursor,
        owner(1),
        &mut |_| {
            requests += 1;
            Ok::<(), ()>(())
        },
    );
    assert!(matches!(
        result,
        Err(V2Funded::Accounting(IeeeRationalV2Error::Preflight(
            PreflightStop::Cancelled(_)
        )))
    ));
    assert_eq!(requests, 0);
    assert_eq!(paid(&cursor), [0; 5]);
    assert_eq!(cursor.pending(), &start());
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn cancellation_is_observed_before_the_next_native_request() {
    let total = smallest_subnormal_requests().len();
    for cancel_after in 0..total {
        let cancel = Cancel::new();
        let mut account = account(limits()).with_cancel(cancel.clone());
        let mut cursor = account.cursor();
        let mut index = 0_usize;
        let result = ieee_to_rational_unretained_v2_with_funding(
            IeeeValue::binary64(1),
            None,
            &mut cursor,
            owner(1),
            &mut |_| {
                if index == cancel_after {
                    cancel.cancel(CancelCause::Deadline);
                }
                index += 1;
                Ok::<(), ()>(())
            },
        );
        if cancel_after + 1 == total {
            // Cancelled during the last request: seen after the kernel.
            assert_eq!(
                result,
                Err(V2Funded::Accounting(
                    IeeeRationalV2Error::CancellationObserved
                ))
            );
            assert_eq!(index, total);
        } else {
            assert_eq!(
                result,
                Err(V2Funded::Accounting(
                    IeeeRationalV2Error::CancellationObserved
                ))
            );
            assert_eq!(index, cancel_after + 1, "the next request is not shown");
        }
        assert_eq!(paid(&cursor), [0; 5]);
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn the_retaining_form_adds_one_result_after_the_value() {
    let value = f64v(-2.5);
    assert_eq!(ieee_to_rational_v2_grants(value), Ok(2));
    let mut account = account(limits());
    let mut cursor = account.cursor();
    let outcome = ieee_to_rational_v2(value, None, &mut cursor, owner(2), &mut Permit)
        .expect("grants")
        .expect("typed");
    assert_eq!(
        outcome.completed(),
        Some(ratio(&BigInt::from(-5), &BigInt::from(2)))
    );
    assert_eq!(paid(&cursor), [64, 1, 0, 1, 2]);
    assert_eq!(cursor.pending(), &owner(2));
}

#[test]
#[trace("FR-418-AC-2")]
fn the_retaining_form_retains_nothing_for_a_stop_and_one_short_r_denies() {
    // NaN: no result.
    let mut account = account(limits());
    let mut cursor = account.cursor();
    let outcome = ieee_to_rational_v2(f64v(f64::NAN), None, &mut cursor, owner(2), &mut Permit)
        .expect("grants")
        .expect("typed");
    assert_eq!(outcome, Outcome::Undefined(Undefined::IeeeNotFinite));
    assert_eq!(paid(&cursor), [64, 1, 0, 0, 1]);

    // Domain refusal: no result.
    let domain = RationalDomain::new(
        IntegerInterval::new(Integer::from(-1_i64), Integer::from(1_i64)).unwrap(),
        IntegerInterval::new(Integer::one(), Integer::one()).unwrap(),
    )
    .unwrap();
    let mut account = self::account(limits());
    let mut cursor = account.cursor();
    let outcome = ieee_to_rational_v2(f64v(3.0), Some(&domain), &mut cursor, owner(2), &mut Permit)
        .expect("grants")
        .expect("typed");
    assert!(matches!(outcome, Outcome::Refused(_)));
    assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);

    // R of exactly one passes; zero denies at the retention, after the size
    // grant.
    for (limit, passes) in [(1_u64, true), (0, false)] {
        let mut account = self::account(ScalarLimits {
            result_units: limit,
            ..limits()
        });
        let mut cursor = account.cursor();
        let result = ieee_to_rational_v2(f64v(1.0), None, &mut cursor, owner(2), &mut Permit);
        if passes {
            assert!(result.is_ok());
            assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 1);
        } else {
            let Err(IeeeRationalV2Error::Admission(AdmissionResult::Denied(denial))) = result
            else {
                panic!("an R denial, got {result:?}");
            };
            assert_eq!(denial.denied.counter, Counter::Results);
            assert_eq!(paid(&cursor), [64, 1, 0, 0, 1]);
        }
    }

    // The funded retaining form shows the same requests as the unretained.
    let mut account = self::account(limits());
    let mut cursor = account.cursor();
    let mut seen = Vec::new();
    ieee_to_rational_v2_with_funding(
        IeeeValue::binary64(1),
        None,
        &mut cursor,
        owner(2),
        &mut |request| {
            seen.push(request);
            Ok::<(), ()>(())
        },
    )
    .expect("grants")
    .expect("typed")
    .completed()
    .expect("completed");
    assert_eq!(seen, smallest_subnormal_requests());
    assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 1);
}

fn ieee_domain() -> RationalDomain {
    RationalDomain::new(
        IntegerInterval::new(Integer::from(-1_i64), Integer::from(1_i64)).unwrap(),
        IntegerInterval::new(Integer::one(), Integer::from(8_i64)).unwrap(),
    )
    .unwrap()
}

/// The requests of the kernel for 3.0 (`3/1`): the operand, then each inline
/// part's work and initialization.
fn three_kernel() -> Vec<ValueFundingRequest> {
    let work = ValueFundingRequest::Work { units: 1 };
    let initialized = ValueFundingRequest::InitializeInteger {
        previous_limbs32: 0,
        initialized_limbs32: 1,
    };
    vec![work, work, initialized, work, initialized]
}

/// The domain check of 3.0 against numerator `[-1, 1]`, denominator `[1, 8]`.
/// Membership: `-1` against `3` differs in sign (one `Work`), `3` against `1`
/// is a `Work` and one limb comparison; the numerator fails, so the
/// denominator is not tested. The target copy is the domain's `Work`, each
/// interval's `Work` and, per bound, a `Work` and `InitializeInteger { 0, 1 }`,
/// then the box's `Work` and a `Reserve` of the domain's size.
fn three_domain_phase() -> Vec<ValueFundingRequest> {
    let work = ValueFundingRequest::Work { units: 1 };
    let initialized = ValueFundingRequest::InitializeInteger {
        previous_limbs32: 0,
        initialized_limbs32: 1,
    };
    vec![
        work,
        work,
        work,
        work,
        work,
        work,
        initialized,
        work,
        initialized,
        work,
        work,
        initialized,
        work,
        initialized,
        work,
        ValueFundingRequest::Reserve {
            bytes: core::mem::size_of::<RationalDomain>(),
        },
    ]
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn a_domain_refusal_shows_the_membership_and_target_copy_requests() {
    let domain = ieee_domain();
    let mut account = account(limits());
    let mut cursor = account.cursor();
    let mut seen = Vec::new();
    let outcome = ieee_to_rational_unretained_v2_with_funding(
        f64v(3.0),
        Some(&domain),
        &mut cursor,
        owner(1),
        &mut |request| {
            seen.push(request);
            Ok::<(), ()>(())
        },
    )
    .expect("grants")
    .expect("typed");
    let mut expected = three_kernel();
    expected.extend(three_domain_phase());
    assert_eq!(seen, expected);
    assert!(matches!(
        outcome,
        Outcome::Refused(Refusal::IeeeRationalOutOfDomain { .. })
    ));
    // The ordinary grant is committed before the domain check.
    assert_eq!(paid(&cursor), [64, 1, 0, 0, 1]);

    // A member of the domain shows only the comparisons: 0.5 is 1/2, whose
    // numerator takes three `Work`s and denominator two bounds of two each.
    let mut account = self::account(limits());
    let mut cursor = account.cursor();
    let mut seen = Vec::new();
    ieee_to_rational_unretained_v2_with_funding(
        f64v(0.5),
        Some(&domain),
        &mut cursor,
        owner(1),
        &mut |request| {
            seen.push(request);
            Ok::<(), ()>(())
        },
    )
    .expect("grants")
    .expect("typed")
    .completed()
    .expect("a member");
    assert_eq!(seen.len(), 5 + 7);
    assert!(seen[5..]
        .iter()
        .all(|request| *request == ValueFundingRequest::Work { units: 1 }));
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn a_refusal_at_each_domain_request_returns_the_callers_error_with_the_grant_paid() {
    let domain = ieee_domain();
    let base = three_kernel().len();
    for offset in 0..three_domain_phase().len() {
        let mut account = account(limits());
        let mut cursor = account.cursor();
        let mut index = 0_usize;
        let result = ieee_to_rational_unretained_v2_with_funding(
            f64v(3.0),
            Some(&domain),
            &mut cursor,
            owner(1),
            &mut |_| {
                let current = index;
                index += 1;
                if current == base + offset {
                    Err("caller refused")
                } else {
                    Ok(())
                }
            },
        );
        assert_eq!(
            result,
            Err(V2Funded::Funding("caller refused")),
            "request {offset}"
        );
        assert_eq!(index, base + offset + 1, "no request after the refusal");
        assert_eq!(paid(&cursor), [64, 1, 0, 0, 1], "request {offset}");
    }
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn cancellation_between_membership_and_copy_stops_before_the_copy() {
    let domain = ieee_domain();
    let base = three_kernel().len();
    // Cancelled while the last membership request (index 2) or a copy request
    // is shown: the next request is not.
    for offset in [2_usize, 5, 14] {
        let cancel = Cancel::new();
        let mut account = account(limits()).with_cancel(cancel.clone());
        let mut cursor = account.cursor();
        let mut index = 0_usize;
        let result = ieee_to_rational_unretained_v2_with_funding(
            f64v(3.0),
            Some(&domain),
            &mut cursor,
            owner(1),
            &mut |_| {
                if index == base + offset {
                    cancel.cancel(CancelCause::Deadline);
                }
                index += 1;
                Ok::<(), ()>(())
            },
        );
        assert_eq!(
            result,
            Err(V2Funded::Accounting(
                IeeeRationalV2Error::CancellationObserved
            )),
            "offset {offset}"
        );
        assert_eq!(index, base + offset + 1, "offset {offset}");
        assert_eq!(paid(&cursor), [64, 1, 0, 0, 1], "offset {offset}");
    }
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn a_storage_refusal_stops_the_target_copy_before_it_is_made() {
    // A domain whose upper bound is 2000 bits: a caller that refuses every
    // `Reserve` is shown the bound's block request and stops the copy there.
    let domain = RationalDomain::new(
        IntegerInterval::new(Integer::from(-1_i64), Integer::from(1_i64)).unwrap(),
        IntegerInterval::new(Integer::one(), Integer::from_big(power_of_two(2000))).unwrap(),
    )
    .unwrap();
    let mut account = account(limits());
    let mut cursor = account.cursor();
    let mut reserves = Vec::new();
    let result = ieee_to_rational_unretained_v2_with_funding(
        f64v(3.0),
        Some(&domain),
        &mut cursor,
        owner(1),
        &mut |request| match request {
            ValueFundingRequest::Reserve { bytes } => {
                reserves.push(bytes);
                Err("no storage")
            }
            _ => Ok(()),
        },
    );
    assert_eq!(result, Err(V2Funded::Funding("no storage")));
    // The first block the copy asks for is the 2000-bit bound's: 63 limbs.
    assert_eq!(reserves, [252]);
}
