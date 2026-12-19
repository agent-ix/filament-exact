// SPDX-License-Identifier: AGPL-3.0-or-later
//! Exercise the bounded rational-domain, text-length and normalized-decimal
//! reads through the public crate API only.

use filament_exact::{
    ArithmeticOperator, Bounds, Cancel, Decimal, Integer, IntegerInterval, LimitKind, Needed,
    RationalDomain, Stop, StorageBudget, StorageClass, TextProfile, ValueLimits,
};
use ix_trace_rs::trace;

fn bounds(integer_bits: u64, text_input_bytes: u64) -> Bounds {
    Bounds::new(
        ValueLimits {
            integer_bits,
            decimal_digits: 64,
            scale_expansion: 64,
            text_input_bytes,
            text_scalars: 64,
            normalized_scalars: 64,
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

fn domain(lower: i64, upper: i64) -> RationalDomain {
    let big = bounds(64, 64);
    let roomy = storage(ROOMY);
    RationalDomain::construct(
        IntegerInterval::construct(Integer::from(lower), Integer::from(upper), &big, &roomy)
            .unwrap(),
        IntegerInterval::construct(Integer::from(1_i64), Integer::from(1_i64), &big, &roomy)
            .unwrap(),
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

#[test]
#[trace("FR-418-AC-27")]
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
#[trace("FR-418-AC-27")]
fn decimal_normalized_borrows_the_trailing_zero_free_pair() {
    let decimal =
        Decimal::from_coefficient(Integer::from(1500_i64), 2, &bounds(64, 64), &storage(ROOMY))
            .unwrap();
    assert_eq!(decimal.representation().scale(), 2);
    assert_eq!(decimal.normalized().scale(), 0);
    assert_eq!(decimal.normalized().coefficient(), &Integer::from(15_i64));
}
