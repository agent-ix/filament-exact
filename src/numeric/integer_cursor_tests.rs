//! Integer arithmetic, ordering and division on the accounting cursor:
//! extremal signed values, promotion boundaries, zero divisors, one-short
//! size grants, the no-routine-W rule and one result grant per stored value. Expected values
//! and W/R/S counts are counted by hand from the schedules, not read back
//! from the planner under test.

use ix_trace_rs::trace;
use num_bigint::BigInt;

use super::*;
use crate::accounting::ScalarLimits;
use crate::accounting_v2::SelectedAccount;
use crate::location::{Origin, Role};
use crate::node::{NodeKey, PathSegment};

fn location() -> Location {
    Location::new(
        NodeKey::new("cursor", vec![PathSegment::Text("expression".into())], 1)
            .expect("valid node key"),
        Origin::new(Role::from("expression"), 0),
    )
}

fn limits(work: u64, results: u64, integer_bits: u64) -> ScalarLimits {
    ScalarLimits {
        integer_bits,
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

fn descriptor(kind: EventKind, ordinal: u64, block: Option<u64>) -> EventDescriptor {
    EventDescriptor {
        kind,
        stream_ordinal: ordinal,
        phase_block: block,
        locus: EventLocus::Checked(location()),
    }
}

fn open_account(kind: EventKind, block: Option<u64>, limits: ScalarLimits) -> SelectedAccount {
    SelectedAccount::new(limits, descriptor(kind, 0, block)).expect("valid first descriptor")
}

fn next() -> EventDescriptor {
    descriptor(EventKind::Span, 1, None)
}

fn big(value: i128) -> BigInt {
    BigInt::from(value)
}

fn paid(cursor: &Cursor<'_>, kind: LimitKind) -> Option<u64> {
    cursor.snapshot().consumed(kind)
}

fn pow2(bits: usize) -> BigInt {
    BigInt::from(1_u8) << bits
}

fn limb_sized(limbs: usize) -> Integer {
    Integer::from_big(pow2(limbs * 32) - 1)
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn dispatcher_keeps_in_range_extremes_native_with_no_work() {
    // i128::MAX + 0 and i128::MIN + 0 fit: 127 and 128 magnitude bits, so the
    // add size is max(bits)+1 = 128 / 129 and the result is one stored R.
    for (operand, bits) in [(i128::MAX, 128_u64), (i128::MIN, 129)] {
        let value = Integer::from(operand);
        let zero = Integer::zero();
        let mut account = open_account(EventKind::ResultRetention, None, limits(0, 1, u64::MAX));
        let mut cursor = account.cursor();
        let result = evaluate_integer_arithmetic_v2(
            IntegerArithmetic::Add(&value, &zero),
            None,
            &mut cursor,
            next(),
        )
        .expect("native extreme add");
        assert_eq!(result, Integer::from_big(big(operand)));
        assert_eq!(paid(&cursor, LimitKind::WorkUnits), Some(0));
        assert_eq!(paid(&cursor, LimitKind::ResultUnits), Some(1));
        assert_eq!(paid(&cursor, LimitKind::IntegerBits), Some(bits));
    }
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn dispatcher_promotes_past_the_native_boundary_without_routine_work() {
    // MAX+1 = 2^127 (128 bits), MIN-1 = -(2^127)-1 (size max(128,1)+1 = 129),
    // -MIN = 2^127 (size 128). Four limbs: envelope 5*4+6 = 26 W-updates and 20
    // capacity bytes are ordinary, so no bulk W and one stored R.
    let max = Integer::from(i128::MAX);
    let min = Integer::from(i128::MIN);
    let one = Integer::from(1_i64);
    let two_127 = pow2(127);
    let cases = [
        (IntegerArithmetic::Add(&max, &one), two_127.clone(), 128_u64),
        (
            IntegerArithmetic::Subtract(&min, &one),
            -two_127.clone() - 1,
            129,
        ),
        (IntegerArithmetic::Negate(&min), two_127.clone(), 128),
    ];
    for (operation, expected, bits) in cases {
        let mut account = open_account(EventKind::ResultRetention, None, limits(0, 1, u64::MAX));
        let mut cursor = account.cursor();
        let result = evaluate_integer_arithmetic_v2(operation, None, &mut cursor, next())
            .expect("promoted result admitted");
        assert_eq!(result, Integer::from_big(expected));
        assert_eq!(paid(&cursor, LimitKind::WorkUnits), Some(0));
        assert_eq!(paid(&cursor, LimitKind::ResultUnits), Some(1));
        assert_eq!(paid(&cursor, LimitKind::IntegerBits), Some(bits));
        assert_eq!(cursor.pending().stream_ordinal, 1);
    }
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn multiply_has_one_cursor_contract_for_native_and_promoted_operands() {
    // Same pending kind (result retention) for 2 * -1 (native) and
    // i128::MIN * -1 (n=4, m=1 digits: A=6, cross=4, envelope 16 and 24 bytes
    // are ordinary). Neither pays W; each issues one R and ends at next().
    let two = Integer::from(2_i64);
    let min = Integer::from(i128::MIN);
    let minus_one = Integer::from(-1_i64);
    // (left, expected product, hand-counted S): native size is
    // max(bits)+... = bits(a)+bits(b) = 2 + 1 = 3; promoted is 128 + 1 = 129.
    let cases = [
        (&two, Integer::from(-2_i64), 3_u64),
        (&min, Integer::from_big(pow2(127)), 129),
    ];
    for (left, expected, bits) in cases {
        let mut account = open_account(EventKind::ResultRetention, None, limits(0, 1, u64::MAX));
        let mut cursor = account.cursor();
        let product = evaluate_integer_arithmetic_v2(
            IntegerArithmetic::Multiply(left, &minus_one),
            None,
            &mut cursor,
            next(),
        )
        .expect("ordinary multiply under the enclosing span");
        assert_eq!(product, expected);
        assert_eq!(paid(&cursor, LimitKind::WorkUnits), Some(0));
        assert_eq!(paid(&cursor, LimitKind::ResultUnits), Some(1));
        assert_eq!(paid(&cursor, LimitKind::IntegerBits), Some(bits));
        assert_eq!(cursor.pending(), &next());
    }
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn multiply_size_gate_precedes_work_and_exact_limit_passes() {
    // 2^200 * 2^200: 201 bits each, so S = 402; 7 digits each, A=15,
    // envelope 30 + 49 = 79 is ordinary: W=0.
    let operand = Integer::from_big(pow2(200));
    let product = Integer::from_big(pow2(400));
    let mut account = open_account(EventKind::ResultRetention, None, limits(0, 1, 401));
    let mut cursor = account.cursor();
    assert!(matches!(
        evaluate_integer_arithmetic_v2(
            IntegerArithmetic::Multiply(&operand, &operand),
            None,
            &mut cursor,
            next(),
        ),
        Err(IntegerV2Error::Preflight(PreflightStop::Denied(_)))
    ));
    assert_eq!(paid(&cursor, LimitKind::IntegerBits), Some(0));
    assert_eq!(paid(&cursor, LimitKind::ResultUnits), Some(0));
    assert_eq!(cursor.pending().stream_ordinal, 0);

    let mut account = open_account(EventKind::ResultRetention, None, limits(0, 1, 402));
    let mut cursor = account.cursor();
    assert_eq!(
        evaluate_integer_arithmetic_v2(
            IntegerArithmetic::Multiply(&operand, &operand),
            None,
            &mut cursor,
            next(),
        ),
        Ok(product)
    );
    assert_eq!(paid(&cursor, LimitKind::WorkUnits), Some(0));
    assert_eq!(paid(&cursor, LimitKind::ResultUnits), Some(1));
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn ordinary_multiply_denies_the_result_grant_after_no_work() {
    let min = Integer::from(i128::MIN);
    let minus_one = Integer::from(-1_i64);
    let mut account = open_account(EventKind::ResultRetention, None, limits(0, 0, u64::MAX));
    let mut cursor = account.cursor();
    assert!(matches!(
        evaluate_integer_arithmetic_v2(
            IntegerArithmetic::Multiply(&min, &minus_one),
            None,
            &mut cursor,
            next(),
        ),
        Err(IntegerV2Error::Admission(AdmissionResult::Denied(_)))
    ));
    assert_eq!(paid(&cursor, LimitKind::ResultUnits), Some(0));
    assert_eq!(cursor.pending().stream_ordinal, 0);
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn bulk_multiply_pays_the_phase_blocks_then_one_result() {
    // 13 x 16 digits: A=30, cross=208, envelope 60 + 208 = 268 (bulk) and 120
    // bytes. One capacity, one initialization, one cross-product and one
    // finish block: W=4 with no span grant. S = 416 + 512 = 928, carried by
    // the first grant. Then one R event ends at next().
    let (left, right) = (limb_sized(13), limb_sized(16));
    let expected = Integer::from_big(
        (pow2(13 * 32) - BigInt::from(1_u8)) * (pow2(16 * 32) - BigInt::from(1_u8)),
    );
    let first = || {
        (
            EventKind::BulkCapacity(BulkPhase::MultiplyCapacity),
            Some(0),
        )
    };
    let run = |work: u64, results: u64, bits: u64| {
        let (kind, block) = first();
        let mut account = open_account(kind, block, limits(work, results, bits));
        let mut cursor = account.cursor();
        let outcome = evaluate_integer_arithmetic_v2(
            IntegerArithmetic::Multiply(&left, &right),
            None,
            &mut cursor,
            descriptor(EventKind::Span, 5, None),
        );
        (
            outcome,
            paid(&cursor, LimitKind::WorkUnits),
            paid(&cursor, LimitKind::ResultUnits),
            cursor.pending().clone(),
        )
    };
    let (outcome, work, results, pending) = run(4, 1, 928);
    assert_eq!(outcome, Ok(expected));
    assert_eq!((work, results), (Some(4), Some(1)));
    assert_eq!(pending, descriptor(EventKind::Span, 5, None));

    // One short of W denies the finish block; the value is not returned.
    let (outcome, work, results, _) = run(3, 1, 928);
    assert!(matches!(
        outcome,
        Err(IntegerV2Error::Admission(AdmissionResult::Denied(_)))
    ));
    assert_eq!((work, results), (Some(3), Some(0)));

    // R denied after all four W blocks were paid.
    let (outcome, work, results, pending) = run(4, 0, 928);
    assert!(matches!(
        outcome,
        Err(IntegerV2Error::Admission(AdmissionResult::Denied(_)))
    ));
    assert_eq!((work, results), (Some(4), Some(0)));
    assert_eq!(pending.kind, EventKind::ResultRetention);

    // One-short S denies the first grant before any W.
    let (outcome, work, _, _) = run(4, 1, 927);
    assert!(matches!(
        outcome,
        Err(IntegerV2Error::Preflight(PreflightStop::Denied(_)))
    ));
    assert_eq!(work, Some(0));
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn dispatcher_native_multiply_pays_no_work() {
    let left = Integer::from(i64::MAX);
    let right = Integer::from(2_i64);
    let mut account = open_account(EventKind::Span, None, limits(0, 1, u64::MAX));
    let mut cursor = account.cursor();
    let product = evaluate_integer_arithmetic_v2(
        IntegerArithmetic::Multiply(&left, &right),
        None,
        &mut cursor,
        next(),
    )
    .expect("native product");
    assert_eq!(product, Integer::from_big(big(i128::from(i64::MAX) * 2)));
    assert_eq!(paid(&cursor, LimitKind::WorkUnits), Some(0));
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-4")]
fn dispatcher_denies_result_outside_bound_before_any_grant() {
    let bound = IntegerInterval::new(Integer::from(0_i64), Integer::from(10_i64))
        .expect("non-empty interval");
    let eight = Integer::from(8_i64);
    let mut account = open_account(EventKind::ResultRetention, None, limits(0, 1, u64::MAX));
    let mut cursor = account.cursor();
    assert_eq!(
        evaluate_integer_arithmetic_v2(
            IntegerArithmetic::Add(&eight, &eight),
            Some(&bound),
            &mut cursor,
            next(),
        ),
        Err(IntegerV2Error::DomainRefused)
    );
    assert_eq!(paid(&cursor, LimitKind::ResultUnits), Some(0));
    assert_eq!(cursor.pending().stream_ordinal, 0);

    // The same bound refuses a promoted (non-native) negation.
    let min = Integer::from(i128::MIN);
    let mut account = account_for_result();
    let mut cursor = account.cursor();
    assert_eq!(
        evaluate_integer_arithmetic_v2(
            IntegerArithmetic::Negate(&min),
            Some(&bound),
            &mut cursor,
            next(),
        ),
        Err(IntegerV2Error::DomainRefused)
    );
    assert_eq!(paid(&cursor, LimitKind::ResultUnits), Some(0));
}

fn account_for_result() -> SelectedAccount {
    open_account(EventKind::ResultRetention, None, limits(0, 1, u64::MAX))
}

#[test]
#[trace("FR-418-AC-2")]
fn large_negate_has_ordinary_and_bulk_boundaries_with_one_short_grants() {
    // 50 limbs: envelope 5*50+6 = 256 and 204 bytes are ordinary: W=0.
    let ordinary = limb_sized(50);
    let mut account = account_for_result();
    let mut cursor = account.cursor();
    let negated = evaluate_integer_negate_v2(&ordinary, None, &mut cursor, next())
        .expect("last ordinary size");
    assert_eq!(
        negated,
        Integer::from_big(-(pow2(50 * 32) - BigInt::from(1_u8)))
    );
    assert_eq!(paid(&cursor, LimitKind::WorkUnits), Some(0));
    assert_eq!(paid(&cursor, LimitKind::ResultUnits), Some(1));
    assert_eq!(paid(&cursor, LimitKind::IntegerBits), Some(1600));

    // 51 limbs: envelope 261 > 256 is bulk. Capacity (52*4 = 208 bytes) is one
    // block and compute (ceil(261/256)) is two: W=3.
    let bulk = limb_sized(51);
    let expected = Integer::from_big(-(pow2(51 * 32) - BigInt::from(1_u8)));
    let bulk_limits = |work| limits(work, 1, u64::MAX);
    let mut exact = open_account(
        EventKind::BulkCapacity(BulkPhase::IntegerArithmeticCapacity),
        Some(0),
        bulk_limits(3),
    );
    let mut cursor = exact.cursor();
    let result = evaluate_integer_negate_v2(
        &bulk,
        None,
        &mut cursor,
        descriptor(EventKind::Span, 4, None),
    )
    .expect("three bulk blocks");
    assert_eq!(result, expected);
    assert_eq!(paid(&cursor, LimitKind::WorkUnits), Some(3));
    assert_eq!(paid(&cursor, LimitKind::ResultUnits), Some(1));
    assert_eq!(paid(&cursor, LimitKind::IntegerBits), Some(1632));

    let mut short = open_account(
        EventKind::BulkCapacity(BulkPhase::IntegerArithmeticCapacity),
        Some(0),
        bulk_limits(2),
    );
    let mut cursor = short.cursor();
    assert!(matches!(
        evaluate_integer_negate_v2(
            &bulk,
            None,
            &mut cursor,
            descriptor(EventKind::Span, 4, None),
        ),
        Err(IntegerV2Error::Admission(AdmissionResult::Denied(_)))
    ));
    assert_eq!(paid(&cursor, LimitKind::WorkUnits), Some(2));
    assert_eq!(paid(&cursor, LimitKind::ResultUnits), Some(0));
    assert_eq!(cursor.pending().phase_block, Some(1));
}

#[test]
#[trace("FR-418-AC-2")]
fn one_short_integer_bits_denies_native_and_promoted_before_commit() {
    // Negating i128::MIN is a 128-bit size; 127 is one short and 128 is exact.
    let min = Integer::from(i128::MIN);
    for (limit, admitted) in [(127_u64, false), (128, true)] {
        let mut account = open_account(EventKind::ResultRetention, None, limits(0, 1, limit));
        let mut cursor = account.cursor();
        let outcome = evaluate_integer_arithmetic_v2(
            IntegerArithmetic::Negate(&min),
            None,
            &mut cursor,
            next(),
        );
        if admitted {
            assert_eq!(outcome, Ok(Integer::from_big(pow2(127))));
            assert_eq!(paid(&cursor, LimitKind::ResultUnits), Some(1));
        } else {
            assert!(matches!(
                outcome,
                Err(IntegerV2Error::Preflight(PreflightStop::Denied(_)))
            ));
            assert_eq!(paid(&cursor, LimitKind::IntegerBits), Some(0));
            assert_eq!(paid(&cursor, LimitKind::ResultUnits), Some(0));
            assert_eq!(cursor.pending().stream_ordinal, 0);
        }
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn comparisons_match_reference_values_and_retain_one_result() {
    use OrderingOperator::{Greater, GreaterOrEqual, Less, LessOrEqual};

    let min = Integer::from(i128::MIN);
    let max = Integer::from(i128::MAX);
    let beyond = Integer::from_big(pow2(127));
    let zero = Integer::zero();
    // (left, operator, right, hand-decided truth)
    let cases = [
        (&min, Less, &max, true),
        (&max, Less, &min, false),
        (&min, LessOrEqual, &min, true),
        (&max, Greater, &max, false),
        (&max, GreaterOrEqual, &max, true),
        (&zero, Greater, &min, true),
        (&max, Less, &beyond, true),
        (&beyond, Greater, &max, true),
        (&min, Greater, &beyond, false),
        (&beyond, GreaterOrEqual, &beyond, true),
    ];
    for (left, operator, right, expected) in cases {
        let mut account = account_for_result();
        let mut cursor = account.cursor();
        let got = evaluate_integer_ordering_v2(operator, left, right, &mut cursor, next())
            .expect("ordinary comparison");
        assert_eq!(got, expected, "{left:?} {operator:?} {right:?}");
        assert_eq!(paid(&cursor, LimitKind::WorkUnits), Some(0));
        assert_eq!(paid(&cursor, LimitKind::ResultUnits), Some(1));

        // The native entry covers only operands within i128; beyond-range ones
        // are handed to the size-derived path.
        let mut account = account_for_result();
        let mut cursor = account.cursor();
        match evaluate_integer_ordering_native_v2(operator, left, right, &mut cursor, next()) {
            Ok(native) => {
                assert_eq!(native, expected);
                assert_eq!(paid(&cursor, LimitKind::WorkUnits), Some(0));
                assert_eq!(paid(&cursor, LimitKind::ResultUnits), Some(1));
            }
            Err(error) => {
                assert_eq!(error, IntegerV2Error::NativeFallbackRequired);
                assert!(left.native().is_none() || right.native().is_none());
            }
        }
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn ordering_one_short_integer_bits_denies_before_any_grant() {
    let min = Integer::from(i128::MIN);
    let max = Integer::from(i128::MAX);
    // Comparison size is the larger operand's 128 magnitude bits.
    let mut account = open_account(EventKind::ResultRetention, None, limits(0, 1, 127));
    let mut cursor = account.cursor();
    assert!(matches!(
        evaluate_integer_ordering_v2(OrderingOperator::Less, &min, &max, &mut cursor, next()),
        Err(IntegerV2Error::Preflight(PreflightStop::Denied(_)))
    ));
    assert_eq!(cursor.pending().stream_ordinal, 0);
    let mut account = open_account(EventKind::ResultRetention, None, limits(0, 1, 128));
    let mut cursor = account.cursor();
    assert_eq!(
        evaluate_integer_ordering_v2(OrderingOperator::Less, &min, &max, &mut cursor, next()),
        Ok(true)
    );
}

fn division_account() -> SelectedAccount {
    let mut limits = limits(0, 1, u64::MAX);
    limits.value_occurrences = 3;
    open_account(EventKind::ScalarSize, None, limits)
}

fn division_next(ordinal: u64) -> EventDescriptor {
    let kind = match ordinal {
        1 => EventKind::ScalarSize,
        2 => EventKind::ResultRetention,
        _ => EventKind::Span,
    };
    descriptor(kind, ordinal, None)
}

#[test]
#[trace("FR-396-AC-11", "FR-418-AC-2")]
fn division_by_zero_is_undefined_before_any_grant() {
    let domain = IntegerDomain::Mathematical;
    let seven = Integer::from(7_i64);
    let zero = Integer::zero();
    let mut account = division_account();
    let mut cursor = account.cursor();
    assert_eq!(
        evaluate_integer_division_v2(
            DivisionProfile::Truncating,
            DivisionMember::Quotient,
            &seven,
            &zero,
            &domain,
            &mut cursor,
            division_next,
        ),
        Err(DivisionV2Error::Undefined(Undefined::DivisionByZero))
    );
    assert_eq!(paid(&cursor, LimitKind::WorkUnits), Some(0));
    assert_eq!(paid(&cursor, LimitKind::ResultUnits), Some(0));
    assert_eq!(cursor.pending().stream_ordinal, 0);

    let mut account = division_account();
    let mut cursor = account.cursor();
    assert_eq!(
        evaluate_integer_modulo_v2(&seven, &zero, &domain, &mut cursor, division_next),
        Err(DivisionV2Error::Undefined(Undefined::DivisionByZero))
    );
    assert_eq!(cursor.pending().stream_ordinal, 0);
    // Zero modulo a nonzero divisor is zero.
    let mut account = division_account();
    let mut cursor = account.cursor();
    assert_eq!(
        evaluate_integer_modulo_v2(&zero, &seven, &domain, &mut cursor, division_next),
        Ok(Integer::zero())
    );
}

#[test]
#[trace("FR-396-AC-11", "FR-418-AC-2")]
fn division_of_the_minimum_by_minus_one_promotes_exactly() {
    let domain = IntegerDomain::Mathematical;
    let min = Integer::from(i128::MIN);
    let minus_one = Integer::from(-1_i64);
    let mut account = division_account();
    let mut cursor = account.cursor();
    assert_eq!(
        evaluate_integer_division_v2(
            DivisionProfile::Truncating,
            DivisionMember::Quotient,
            &min,
            &minus_one,
            &domain,
            &mut cursor,
            division_next,
        ),
        Ok(Integer::from_big(pow2(127)))
    );
    assert_eq!(paid(&cursor, LimitKind::WorkUnits), Some(0));

    let mut account = division_account();
    let mut cursor = account.cursor();
    assert_eq!(
        evaluate_integer_modulo_v2(&min, &minus_one, &domain, &mut cursor, division_next),
        Ok(Integer::zero())
    );
}

#[test]
#[trace("FR-418-AC-2")]
fn boolean_connectives_retain_one_result_and_match_truth_tables() {
    use BooleanConnective::{And, Implies, Not, Or};
    let cases = [
        (And(true, false), false),
        (And(true, true), true),
        (Or(false, false), false),
        (Or(false, true), true),
        (Implies(false, false), true),
        (Implies(true, false), false),
        (Not(false), true),
    ];
    for (connective, expected) in cases {
        let mut account = open_account(EventKind::ResultRetention, None, limits(0, 1, u64::MAX));
        let mut cursor = account.cursor();
        assert_eq!(
            evaluate_boolean_v2(connective, &mut cursor, next()),
            Ok(expected)
        );
        assert_eq!(paid(&cursor, LimitKind::ResultUnits), Some(1));
        assert_eq!(paid(&cursor, LimitKind::WorkUnits), Some(0));
        assert_eq!(cursor.pending().stream_ordinal, 1);
    }
}
