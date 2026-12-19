// SPDX-License-Identifier: AGPL-3.0-or-later
//! Exercise bounded decimal placement of an exact rational through the public
//! crate API only.

use filament_exact::{
    Bounds, Cancel, DecimalType, Integer, LimitKind, Needed, Rational, Refusal, RoundingMode,
    SemanticStop, Stop, StorageBudget, StorageClass, ValueLimits,
};
use ix_trace_rs::trace;

const ROOMY: u64 = 1 << 20;

fn bounds(integer_bits: u64, scale_expansion: u64) -> Bounds {
    Bounds::new(
        ValueLimits {
            integer_bits,
            decimal_digits: 64,
            scale_expansion,
            text_input_bytes: 64,
            text_scalars: 64,
            normalized_scalars: 64,
            unit_edges: 8,
            value_occurrences: 8,
        },
        Cancel::new(),
    )
}

fn roomy() -> Bounds {
    bounds(512, 64)
}

fn storage(bytes: u64) -> StorageBudget {
    StorageBudget::new(StorageClass::Builder, bytes)
}

fn decimal_type(
    lower: Integer,
    upper: Integer,
    max_scale: u64,
    rounding: RoundingMode,
) -> DecimalType {
    DecimalType::from_bounds(
        lower,
        upper,
        0,
        max_scale,
        rounding,
        &roomy(),
        &storage(ROOMY),
    )
    .expect("roomy bounds admit the type")
    .expect("the type is well formed")
}

fn small_type(lower: i64, upper: i64, max_scale: u64, rounding: RoundingMode) -> DecimalType {
    decimal_type(
        Integer::from(lower),
        Integer::from(upper),
        max_scale,
        rounding,
    )
}

fn ratio(numerator: &Integer, denominator: i64) -> Rational {
    Rational::from_parts(
        numerator,
        &Integer::from(denominator),
        &roomy(),
        &storage(ROOMY),
    )
    .expect("roomy bounds admit the rational")
}

fn small_ratio(numerator: i64, denominator: i64) -> Rational {
    ratio(&Integer::from(numerator), denominator)
}

fn limit_stop(limit: LimitKind, bound: u64, needed: u64) -> Stop {
    Stop::ValueLimit {
        limit,
        bound,
        needed: Needed::Exact(needed),
    }
}

#[test]
#[trace("FR-418-AC-30")]
fn a_terminating_rational_places_exactly_without_a_loss_record() {
    let target = small_type(-1_000, 1_000, 3, RoundingMode::Exact);
    let result = target
        .place(&small_ratio(1, 8), &roomy(), &storage(ROOMY))
        .expect("1/8 is 0.125 at scale three");
    let representation = result.value().representation();
    assert_eq!(representation.coefficient(), &Integer::from(125_i64));
    assert_eq!(representation.scale(), 3);
    assert!(result.loss().is_none());
}

#[test]
#[trace("FR-418-AC-30")]
fn a_non_terminating_rational_rounds_with_a_loss_record() {
    let target = small_type(0, 100, 2, RoundingMode::NearestEven);
    let result = target
        .place(&small_ratio(2, 3), &roomy(), &storage(ROOMY))
        .expect("2/3 rounds to 0.67");
    let representation = result.value().representation();
    assert_eq!(representation.coefficient(), &Integer::from(67_i64));
    assert_eq!(representation.scale(), 2);
    let loss = result.loss().expect("rounding records its loss");
    assert_eq!(loss.rounded_coefficient(), &Integer::from(67_i64));
    assert_eq!(loss.rounded_scale(), 2);
    assert_eq!(loss.mode(), RoundingMode::NearestEven);
}

#[test]
#[trace("FR-418-AC-30")]
fn strict_exact_refuses_a_discarded_nonzero_digit() {
    let target = small_type(0, 100, 2, RoundingMode::Exact);
    let refused = target.place(&small_ratio(1, 3), &roomy(), &storage(ROOMY));
    assert!(matches!(
        refused,
        Err(Stop::Semantic(SemanticStop::Refused(
            Refusal::InexactDecimal { .. }
        )))
    ));
}

#[test]
#[trace("FR-418-AC-30")]
fn a_placed_value_outside_the_type_is_refused_out_of_domain() {
    let target = small_type(0, 100, 2, RoundingMode::Exact);
    let refused = target.place(&small_ratio(7, 4), &roomy(), &storage(ROOMY));
    assert!(matches!(
        refused,
        Err(Stop::Semantic(SemanticStop::Refused(
            Refusal::DecimalOutOfDomain { .. }
        )))
    ));
    let inside = target
        .place(&small_ratio(1, 4), &roomy(), &storage(ROOMY))
        .expect("0.25 is inside [0, 1.00]");
    assert_eq!(
        inside.value().representation().coefficient(),
        &Integer::from(25_i64)
    );
}

#[test]
#[trace("FR-418-AC-30")]
fn integer_bits_admit_the_exact_part_width_and_refuse_one_over() {
    let target = small_type(0, 1_000, 0, RoundingMode::Exact);
    let value = small_ratio(255, 1);
    let placed = target
        .place(&value, &bounds(8, 64), &storage(ROOMY))
        .expect("255 fits eight bits");
    assert_eq!(
        placed.value().representation().coefficient(),
        &Integer::from(255_i64)
    );
    assert_eq!(
        target.place(&value, &bounds(7, 64), &storage(ROOMY)),
        Err(limit_stop(LimitKind::IntegerBits, 7, 8))
    );
}

#[test]
#[trace("FR-418-AC-30")]
fn a_wide_denominator_is_admitted_before_placement() {
    let target = small_type(0, 1_000, 0, RoundingMode::NearestEven);
    let value = small_ratio(1, 256);
    let placed = target
        .place(&value, &bounds(9, 64), &storage(ROOMY))
        .expect("256 fits nine bits");
    assert_eq!(
        placed.value().representation().coefficient(),
        &Integer::zero()
    );
    assert_eq!(
        target.place(&value, &bounds(8, 64), &storage(ROOMY)),
        Err(limit_stop(LimitKind::IntegerBits, 8, 9))
    );
}

#[test]
#[trace("FR-418-AC-30")]
fn scale_expansion_admits_the_maximum_scale_and_refuses_one_under() {
    let target = small_type(-1_000, 1_000, 3, RoundingMode::Exact);
    let value = small_ratio(1, 8);
    assert!(target
        .place(&value, &bounds(64, 3), &storage(ROOMY))
        .is_ok());
    assert_eq!(
        target.place(&value, &bounds(64, 2), &storage(ROOMY)),
        Err(limit_stop(LimitKind::ScaleExpansion, 2, 3))
    );
}

#[test]
#[trace("FR-418-AC-30")]
fn a_storage_budget_one_byte_too_small_is_a_physical_stop() {
    let wide = Integer::from(2_i64)
        .pow(&Integer::from(200_i64), &roomy(), &storage(ROOMY))
        .expect("2^200 fits the roomy bounds");
    let target = decimal_type(Integer::zero(), wide, 2, RoundingMode::NearestEven);
    let huge = Integer::from(3_i64)
        .pow(&Integer::from(100_i64), &roomy(), &storage(ROOMY))
        .expect("3^100 fits the roomy bounds");
    let value = ratio(&huge, 7);
    let place = |budget: &StorageBudget| target.place(&value, &roomy(), budget);
    let fit = (0..=ROOMY)
        .find(|bytes| place(&storage(*bytes)).is_ok())
        .expect("completes under a roomy budget");
    assert!(fit > 0, "placing a multi-limb value reserves storage");
    assert!(matches!(place(&storage(fit - 1)), Err(Stop::Physical(_))));
}
