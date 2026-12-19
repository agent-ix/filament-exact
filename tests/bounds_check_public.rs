// SPDX-License-Identifier: AGPL-3.0-or-later
//! Exercise `Bounds::check` through the public crate API only.

use filament_exact::{Bounds, Cancel, LimitKind, Needed, Stop, ValueLimits};
use ix_trace_rs::trace;

fn bounds() -> Bounds {
    Bounds::new(
        ValueLimits {
            integer_bits: 64,
            decimal_digits: 32,
            scale_expansion: 32,
            text_input_bytes: 128,
            text_scalars: 128,
            normalized_scalars: 128,
            unit_edges: 16,
            value_occurrences: 16,
        },
        Cancel::new(),
    )
}

#[test]
#[trace("FR-359-AC-1", "FR-359-AC-2")]
fn exact_fit_is_admitted_and_one_over_is_a_value_limit_stop() {
    let bounds = bounds();
    assert_eq!(bounds.check(LimitKind::IntegerBits, 64), Ok(()));
    assert_eq!(bounds.check(LimitKind::IntegerBits, 64), Ok(()));
    assert_eq!(
        bounds.check(LimitKind::IntegerBits, 65),
        Err(Stop::ValueLimit {
            limit: LimitKind::IntegerBits,
            bound: 64,
            needed: Needed::Exact(65),
        })
    );
    assert_eq!(bounds.check(LimitKind::UnitEdges, 16), Ok(()));
    assert_eq!(
        bounds.check(LimitKind::UnitEdges, 17),
        Err(Stop::ValueLimit {
            limit: LimitKind::UnitEdges,
            bound: 16,
            needed: Needed::Exact(17),
        })
    );
}

#[test]
#[trace("FR-359-AC-1")]
fn session_limit_kind_is_refused_without_panicking() {
    assert_eq!(
        bounds().check(LimitKind::LiveOccurrences, 1),
        Err(Stop::ValueLimit {
            limit: LimitKind::LiveOccurrences,
            bound: 0,
            needed: Needed::Exact(1),
        })
    );
}
