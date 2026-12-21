// SPDX-License-Identifier: AGPL-3.0-or-later
//! Retained decimal ordering evidence for FR-363.

use ix_trace_rs::trace;
use std::prelude::v1::*;

use filament_exact::{
    order_numbers, Bounds, Decimal, Integer, LimitKind, OrderedOperands, OrderingOperator, Outcome,
    ValueLimits,
};

fn limits() -> ValueLimits {
    ValueLimits {
        integer_bits: u64::MAX,
        decimal_digits: u64::MAX,
        scale_expansion: u64::MAX,
        text_input_bytes: u64::MAX,
        text_scalars: u64::MAX,
        normalized_scalars: u64::MAX,
        unit_edges: u64::MAX,
        value_occurrences: u64::MAX,
    }
}

fn decimal(coefficient: i64, scale: u32) -> Decimal {
    Decimal::new(Integer::from(coefficient), scale)
}

fn compare(
    operator: OrderingOperator,
    left: &Decimal,
    right: &Decimal,
    meter: &mut Bounds,
) -> Outcome<bool> {
    order_numbers(
        operator,
        OrderedOperands::Decimals(left, right),
        meter,
        &filament_exact::StorageBudget::new(filament_exact::StorageClass::Workspace, 1 << 30),
    )
}

#[trace("FR-363-AC-1", "FR-363-AC-3", "TC-911")]
#[test]
fn decimal_ordering_matches_independent_scaled_integer_oracle() {
    let cases = [
        ((100, 2), (1, 0)),
        ((0, 5), (0, 0)),
        ((120, 2), (2, 0)),
        ((-120, 2), (-2, 0)),
        ((-1, 3), (0, 0)),
        ((1, 3), (0, 0)),
        ((-100, 2), (-2, 1)),
    ];
    for ((a, sa), (b, sb)) in cases {
        let (left, right) = (decimal(a, sa), decimal(b, sb));
        let before = (
            left.representation().clone(),
            right.representation().clone(),
        );
        let common = sa.max(sb);
        let reference = (i128::from(a) * 10_i128.pow(common - sa))
            .cmp(&(i128::from(b) * 10_i128.pow(common - sb)));
        for operator in [
            OrderingOperator::Less,
            OrderingOperator::LessOrEqual,
            OrderingOperator::Greater,
            OrderingOperator::GreaterOrEqual,
        ] {
            assert_eq!(
                compare(
                    operator,
                    &left,
                    &right,
                    &mut Bounds::new(limits(), filament_exact::Cancel::new())
                )
                .completed(),
                Some(operator.holds(reference)),
                "{a}/{sa} against {b}/{sb}"
            );
            assert_eq!(left.representation(), &before.0);
            assert_eq!(right.representation(), &before.1);
        }
    }
}

#[trace("FR-363-AC-4", "TC-911")]
#[test]
fn huge_retained_scale_refuses_analytically_before_comparison() {
    let (left, right) = (decimal(1, 0), decimal(1, u32::MAX));
    let mut configured = limits();
    configured.scale_expansion = 64;
    let mut meter = Bounds::new(configured, filament_exact::Cancel::new());
    let mut outcome = None;
    let allocations = allocation_counter::measure(|| {
        outcome = Some(compare(OrderingOperator::Less, &left, &right, &mut meter));
    });
    let denial = match outcome.expect("the measured call returned") {
        Outcome::Stopped(record) => record,
        _ => panic!("large alignment must refuse at arithmetic"),
    };
    assert!(matches!(
        denial,
        crate::Stop::ValueLimit {
            limit: LimitKind::ScaleExpansion,
            ..
        }
    ));
    // Total requested bytes bound every individual request in this thread.
    assert!(
        allocations.bytes_total < 4096,
        "{} requested bytes",
        allocations.bytes_total
    );
}
