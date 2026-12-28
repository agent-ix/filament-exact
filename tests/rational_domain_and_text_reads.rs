// SPDX-License-Identifier: AGPL-3.0-or-later
//! Exercise the bounded rational-domain, text-length and normalized-decimal
//! reads through the public crate API only.

use filament_exact::{
    text_from_str, ArithmeticOperator, Bounds, Cancel, Decimal, Integer, IntegerInterval,
    InvalidUtf8, LimitKind, Needed, RationalDomain, Stop, StorageBudget, StorageClass,
    TextInputError, TextPayload, TextProfile, TextProvenance, TextType, ValueLimits,
};
use ix_trace_rs::trace;

fn bounds(integer_bits: u64, text_input_bytes: u64) -> Bounds {
    bounds_with_normalized(integer_bits, text_input_bytes, 64)
}

fn bounds_with_normalized(
    integer_bits: u64,
    text_input_bytes: u64,
    normalized_scalars: u64,
) -> Bounds {
    Bounds::new(
        ValueLimits {
            integer_bits,
            decimal_digits: 64,
            scale_expansion: 64,
            text_input_bytes,
            text_scalars: 64,
            normalized_scalars,
            unit_edges: 8,
            value_occurrences: 8,
        },
        Cancel::new(),
    )
}

fn storage(bytes: u64) -> StorageBudget {
    StorageBudget::new(StorageClass::Builder, bytes)
}

const ROOMY: u64 = 1 << 20;

#[test]
fn public_text_byte_input_validates_before_reserving_storage() {
    let bounds = bounds(64, 8);
    let refused = storage(0);
    assert!(matches!(
        TextPayload::from_utf8(&[b'e', 0xff], &bounds, &refused),
        Err(TextInputError::InvalidUtf8(InvalidUtf8 { valid_up_to: 1 }))
    ));
    assert_eq!(refused.live(), 0);
    assert!(matches!(
        TextPayload::from_utf8(b"e", &bounds, &refused),
        Err(TextInputError::Stopped(Stop::Physical(_)))
    ));
    assert_eq!(refused.live(), 0);
    let admitted = storage(ROOMY);
    let payload = TextPayload::from_utf8("e\u{301}".as_bytes(), &bounds, &admitted).unwrap();
    assert!(matches!(payload.provenance(), TextProvenance::Runtime));
    assert!(admitted.live() > 0);
    drop(payload);
    assert_eq!(admitted.live(), 0);
}

#[test]
fn public_text_byte_input_keeps_utf8_scalars_across_poll_boundaries() {
    let mut limits = *bounds(64, 1024).limits();
    limits.text_scalars = 512;
    let bounds = Bounds::new(limits, Cancel::new());
    let storage = storage(ROOMY);
    let mut input = "e".repeat(255).into_bytes();
    input.extend_from_slice("😀é".as_bytes());
    let payload = TextPayload::from_utf8(&input, &bounds, &storage).unwrap();
    assert_eq!(payload.as_str().as_bytes(), input);
    drop(payload);
    input.push(0xff);
    assert!(matches!(
        TextPayload::from_utf8(&input, &bounds, &storage),
        Err(TextInputError::InvalidUtf8(InvalidUtf8 {
            valid_up_to: 261
        }))
    ));
    assert_eq!(storage.live(), 0);
}

fn domain(lower: i64, upper: i64) -> RationalDomain {
    domain_over(lower, upper, 1, 1)
}

fn domain_over(
    numerator_lower: i64,
    numerator_upper: i64,
    denominator_lower: i64,
    denominator_upper: i64,
) -> RationalDomain {
    let big = bounds(64, 64);
    let roomy = storage(ROOMY);
    let interval = |lower: i64, upper: i64| {
        IntegerInterval::construct(Integer::from(lower), Integer::from(upper), &big, &roomy)
            .unwrap()
    };
    RationalDomain::construct(
        interval(numerator_lower, numerator_upper),
        interval(denominator_lower, denominator_upper),
        &big,
        &roomy,
    )
    .unwrap()
}

fn integer_bits_stop(bound: u64, needed: u64) -> Stop {
    Stop::ValueLimit {
        limit: LimitKind::IntegerBits,
        bound,
        needed: Needed::Exact(needed),
    }
}

/// The smallest storage bound under which `operation` completes, found by
/// search, so the test pins the exact-fit and one-byte-under behaviour.
fn smallest_storage<T>(operation: impl Fn(&StorageBudget) -> Result<T, Stop>) -> u64 {
    (0..=ROOMY)
        .find(|bytes| operation(&storage(*bytes)).is_ok())
        .expect("completes under a roomy budget")
}

#[test]
#[trace("FR-418-AC-27")]
fn negated_admits_exact_fit_and_refuses_one_over() {
    let source = domain(-200, 7);
    let result = source
        .negated(&bounds(8, 64), &storage(ROOMY))
        .expect("200 fits eight bits");
    assert_eq!(result.numerator(), domain(-7, 200).numerator());
    assert_eq!(
        source.negated(&bounds(7, 64), &storage(ROOMY)),
        Err(integer_bits_stop(7, 8))
    );
    let fit = smallest_storage(|budget| source.negated(&bounds(8, 64), budget));
    assert!(fit > 0);
    assert!(matches!(
        source.negated(&bounds(8, 64), &storage(fit - 1)),
        Err(Stop::Physical(_))
    ));
}

#[test]
#[trace("FR-418-AC-27")]
fn result_of_admits_the_exact_product_width_and_refuses_one_over() {
    let operand = domain(1, 200);
    let product = operand
        .result_of(
            ArithmeticOperator::Multiply,
            &operand,
            &bounds(16, 64),
            &storage(ROOMY),
        )
        .expect("40000 fits sixteen bits");
    assert_eq!(
        product.numerator(),
        &IntegerInterval::construct(
            Integer::from(1_i64),
            Integer::from(40_000_i64),
            &bounds(64, 64),
            &storage(ROOMY)
        )
        .unwrap()
    );
    assert_eq!(
        operand.result_of(
            ArithmeticOperator::Multiply,
            &operand,
            &bounds(15, 64),
            &storage(ROOMY)
        ),
        Err(integer_bits_stop(15, 16))
    );
    let fit = smallest_storage(|budget| {
        operand.result_of(
            ArithmeticOperator::Multiply,
            &operand,
            &bounds(16, 64),
            budget,
        )
    });
    assert!(matches!(
        operand.result_of(
            ArithmeticOperator::Multiply,
            &operand,
            &bounds(16, 64),
            &storage(fit - 1)
        ),
        Err(Stop::Physical(_))
    ));
}

#[test]
#[trace("FR-418-AC-27")]
fn contains_domain_answers_and_admits_endpoints() {
    let outer = domain(-200, 200);
    let inner = domain(-5, 7);
    assert_eq!(
        outer.contains_domain(&inner, &bounds(8, 64), &storage(ROOMY)),
        Ok(true)
    );
    assert_eq!(
        inner.contains_domain(&outer, &bounds(8, 64), &storage(ROOMY)),
        Ok(false)
    );
    assert_eq!(
        outer.contains_domain(&inner, &bounds(7, 64), &storage(ROOMY)),
        Err(integer_bits_stop(7, 8))
    );
}

/// `left op right` completes with `expected` at `fit_bits` of integer width,
/// and one bit fewer is refused with the width the refusing integer needs.
fn assert_fits_exactly(
    operator: ArithmeticOperator,
    left: &RationalDomain,
    right: &RationalDomain,
    expected: [i64; 4],
    fit_bits: u64,
    refused_needs: u64,
) {
    let [nl, nu, dl, du] = expected;
    assert_eq!(
        left.result_of(operator, right, &bounds(fit_bits, 64), &storage(ROOMY)),
        Ok(domain_over(nl, nu, dl, du))
    );
    assert_eq!(
        left.result_of(operator, right, &bounds(fit_bits - 1, 64), &storage(ROOMY)),
        Err(integer_bits_stop(fit_bits - 1, refused_needs))
    );
}

#[test]
#[trace("FR-418-AC-27")]
fn result_of_add_admits_the_exact_sum_width() {
    let operand = domain(1, 200);
    assert_fits_exactly(
        ArithmeticOperator::Add,
        &operand,
        &operand,
        [1, 400, 1, 1],
        9,
        9,
    );
}

#[test]
#[trace("FR-418-AC-27")]
fn result_of_subtract_negates_the_subtrahend_numerator() {
    let minuend = domain(1, 200);
    let subtrahend = domain(-200, -1);
    assert_fits_exactly(
        ArithmeticOperator::Subtract,
        &minuend,
        &subtrahend,
        [1, 400, 1, 1],
        9,
        9,
    );
}

#[test]
#[trace("FR-418-AC-27")]
fn result_of_divide_by_a_negative_divisor_flips_the_numerator_sign() {
    let dividend = domain(1, 200);
    let divisor = domain(-200, -1);
    assert_fits_exactly(
        ArithmeticOperator::Divide,
        &dividend,
        &divisor,
        [-200, -1, 1, 200],
        8,
        8,
    );
}

#[test]
#[trace("FR-418-AC-27")]
fn result_of_divide_by_a_zero_straddling_divisor_spans_the_magnitude() {
    let dividend = domain(1, 200);
    let divisor = domain(-3, 200);
    assert_fits_exactly(
        ArithmeticOperator::Divide,
        &dividend,
        &divisor,
        [-200, 200, 1, 200],
        8,
        8,
    );
    let touching_zero = domain(0, 5);
    assert_fits_exactly(
        ArithmeticOperator::Divide,
        &domain(1, 10),
        &touching_zero,
        [-10, 10, 1, 5],
        4,
        4,
    );
}

#[test]
#[trace("FR-418-AC-27")]
fn result_of_divide_of_a_zero_straddling_dividend_keeps_its_bounds() {
    let dividend = domain(-200, 100);
    let divisor = domain_over(1, 3, 1, 1);
    assert_fits_exactly(
        ArithmeticOperator::Divide,
        &dividend,
        &divisor,
        [-200, 100, 1, 3],
        8,
        8,
    );
}

#[test]
#[trace("FR-418-AC-28")]
fn text_length_counts_per_profile_and_admits_the_exact_byte_bound() {
    let text = "h\u{e9}llo";
    assert_eq!(text.len(), 6);
    assert_eq!(
        TextProfile::UnicodeScalars.length(text, &bounds(64, 6), &storage(ROOMY)),
        Ok(5)
    );
    assert_eq!(
        TextProfile::BinaryUtf8.length(text, &bounds(64, 6), &storage(ROOMY)),
        Ok(6)
    );
    assert_eq!(
        TextProfile::UnicodeScalars.length(text, &bounds(64, 5), &storage(ROOMY)),
        Err(Stop::ValueLimit {
            limit: LimitKind::TextInputBytes,
            bound: 5,
            needed: Needed::Exact(6),
        })
    );
}

#[test]
#[trace("FR-418-AC-28")]
fn normalizing_length_is_bounded_by_normalized_scalars_not_input_bytes() {
    let roomy = bounds(64, 4096);
    let text_type = TextType::new(0, 64, TextProfile::Nfkd).unwrap();
    let text = text_from_str("\u{FDFA}", &text_type, &roomy, &storage(ROOMY))
        .completed()
        .expect("U+FDFA decomposes within the roomy bounds");
    let retained = text.retained();
    let scalars = u64::try_from(retained.chars().count()).unwrap();
    assert!(retained.len() > 3 && scalars > 1);
    assert_eq!(
        TextProfile::Nfkd.length(
            retained,
            &bounds_with_normalized(64, 3, scalars),
            &storage(ROOMY)
        ),
        Ok(scalars)
    );
    assert_eq!(
        TextProfile::Nfkd.length(
            retained,
            &bounds_with_normalized(64, 3, scalars - 1),
            &storage(ROOMY)
        ),
        Err(Stop::ValueLimit {
            limit: LimitKind::NormalizedScalars,
            bound: scalars - 1,
            needed: Needed::Exact(scalars),
        })
    );
}

#[test]
#[trace("FR-418-AC-29")]
fn decimal_normalized_borrows_the_trailing_zero_free_pair() {
    let decimal =
        Decimal::from_coefficient(Integer::from(1500_i64), 2, &bounds(64, 64), &storage(ROOMY))
            .unwrap();
    assert_eq!(decimal.representation().scale(), 2);
    assert_eq!(decimal.normalized().scale(), 0);
    assert_eq!(decimal.normalized().coefficient(), &Integer::from(15_i64));
}
