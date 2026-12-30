// SPDX-License-Identifier: AGPL-3.0-or-later
//! Small clock-place values do not reserve workspace or poll at entry.
#![cfg(feature = "json-object")]

use filament_exact::{
    Bounds, Cancel, ClockPlaceReference, NodeKey, PathSegment, StorageBudget, StorageClass,
    UniverseId, ValueLimits,
};
use ix_trace_rs::trace;
use std::prelude::v1::*;

const A: &str = "place/v2/5b22736f75726365222c2261222c2269222c2269783a2f2f692f63616c6c73225d/22632f6422/5b22736f75726365222c2261222c2269222c2269783a2f2f692f43225d/5b5b226669656c64222c5b22736f75726365222c2261222c2269222c2269783a2f2f692f43225d2c2269783a2f2f692f432f78222c5b22636c6f636b225d5d5d/5b5d";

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

fn universe() -> UniverseId {
    UniverseId::new(
        NodeKey::new("test", vec![PathSegment::Text("A".into())], 0).expect("valid identity"),
    )
}

#[test]
#[trace("FR-415-AC-7")]
fn small_place_copy_succeeds_with_cancelled_bounds_and_zero_workspace() {
    let cancel = Cancel::new();
    cancel.cancel(filament_exact::CancelCause::Requested);
    let bounds = Bounds::new(limits(), cancel);
    let storage = StorageBudget::new(StorageClass::Workspace, 0);
    let reference = ClockPlaceReference::new(universe(), A, &bounds, &storage)
        .expect("small canonical place id needs no workspace reservation or entry poll");
    assert_eq!(reference.text(), A);
    assert_eq!(storage.live(), 0);
}
