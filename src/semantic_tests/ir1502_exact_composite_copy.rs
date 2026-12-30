// SPDX-License-Identifier: AGPL-3.0-or-later
//! Focused small-copy regressions for exact composite values.

use filament_exact::{
    Bounds, Cancel, Decimal, DecimalRepresentation, Integer, NodeKey, PathSegment, Quantity,
    Rational, StorageBudget, StorageClass, UnitId, ValueLimits,
};
use ix_trace_rs::trace;
use std::prelude::v1::*;

fn bounds() -> Bounds {
    Bounds::new(
        ValueLimits {
            integer_bits: 128,
            decimal_digits: 128,
            scale_expansion: 128,
            text_input_bytes: 128,
            text_scalars: 128,
            normalized_scalars: 128,
            unit_edges: 128,
            value_occurrences: 128,
        },
        Cancel::new(),
    )
}

#[test]
#[trace("FR-390-AC-10")]
fn small_exact_copies_need_no_workspace_reservation() {
    let bounds = bounds();
    let no_workspace = StorageBudget::new(StorageClass::Workspace, 0);

    let rational =
        Rational::new(Integer::from(-7_i64), Integer::from(12_i64)).expect("nonzero denominator");
    assert_eq!(rational.checked_copy(&bounds, &no_workspace), Ok(rational));

    let decimal =
        Decimal::from_representation(DecimalRepresentation::new(Integer::from(-125_i64), 2));
    let decimal_copy = decimal
        .checked_copy(&bounds, &no_workspace)
        .expect("small decimal copy needs no workspace");
    assert!(decimal_copy.numerically_equal(&decimal));

    let quantity = Quantity::new(
        Rational::new(Integer::from(3_i64), Integer::from(5_i64)).expect("nonzero denominator"),
        UnitId::Declared(
            NodeKey::new("copy-test", vec![PathSegment::Text("unit".into())], 0)
                .expect("valid key"),
        ),
    );
    assert_eq!(quantity.checked_copy(&bounds, &no_workspace), Ok(quantity));
    assert_eq!(no_workspace.live(), 0);
}
