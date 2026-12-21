// SPDX-License-Identifier: AGPL-3.0-or-later
//! Exercise diagnostic and hash traits against the production library build.

use filament_exact::{
    Bounds, Cancel, Integer, StorageBudget, StorageClass, Value, ValueLimits, ValueType,
};
use ix_trace_rs::trace;
use std::{
    collections::hash_map::DefaultHasher,
    fmt::{self, Write},
    hash::{Hash, Hasher},
};

struct Sink(usize);
impl fmt::Write for Sink {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.0 += text.len();
        Ok(())
    }
}

fn bounds() -> Bounds {
    Bounds::new(
        ValueLimits {
            integer_bits: 4096,
            decimal_digits: 1024,
            scale_expansion: 1024,
            text_input_bytes: 4096,
            text_scalars: 4096,
            normalized_scalars: 4096,
            unit_edges: 4096,
            value_occurrences: 4096,
        },
        Cancel::new(),
    )
}

fn hash(value: &Integer) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

#[test]
#[trace("FR-371-AC-2", "FR-418-AC-2")]
fn production_host_diagnostics_and_integer_hash_do_not_allocate() {
    let bounds = bounds();
    let owner = StorageBudget::new(StorageClass::Workspace, 1 << 22);
    let small64 = Integer::from(-42_i64);
    let small128 = Integer::from(-42_i128);
    let parsed = Integer::parse_canonical("-42", &bounds, &owner).unwrap();
    let large = Integer::parse_canonical(&("9".repeat(120)), &bounds, &owner).unwrap();
    let large_copy = large.checked_copy(&bounds, &owner).unwrap();
    let mut ty = ValueType::Integer;
    for _ in 0..1024 {
        ty = ValueType::option(ty, &bounds, &owner).unwrap();
    }
    let value = Value::bytes(&[0; 4096], &bounds, &owner).unwrap();
    let mut sink = Sink(0);
    let counts = allocation_counter::measure(|| {
        assert_eq!(hash(&small64), hash(&small128));
        assert_eq!(hash(&small128), hash(&parsed));
        assert_eq!(hash(&large), hash(&large_copy));
        write!(&mut sink, "{small64:?}{large:?}{ty:#?}{value:#?}").unwrap();
    });
    assert_eq!(counts.count_total, 0);
    assert!(sink.0 < 256);
}

#[test]
#[trace("FR-418-AC-1", "FR-389-AC-7")]
fn downstream_bounded_entry_exports_are_importable_from_production() {
    use core::cmp::Ordering;
    use filament_exact::{compare_shifted, is_identifier};
    let bounds = bounds();
    let owner = StorageBudget::new(StorageClass::Workspace, 1 << 20);
    assert_eq!(
        compare_shifted(
            &Integer::from(2_i64),
            2,
            &Integer::from(300_i64),
            &bounds,
            &owner
        )
        .unwrap(),
        Ordering::Less
    );
    assert!(is_identifier("valid_name", &bounds, &owner).unwrap());
    assert!(!is_identifier("1invalid", &bounds, &owner).unwrap());
    assert!(ValueType::Integer
        .admits(&Value::Integer(Integer::one()), &bounds, &owner)
        .unwrap());
    assert_eq!(owner.live(), 0);
}

#[test]
#[trace("FR-389-AC-8", "FR-389-AC-13", "FR-371-AC-2")]
fn host_structural_identity_traits_are_allocation_free() {
    use filament_exact::{NodeKey, PathSegment, UnitId};
    let bounds = bounds();
    let owner = StorageBudget::new(StorageClass::Workspace, 1 << 22);
    let make = || {
        let mut key = NodeKey::construct(
            "package".into(),
            vec![PathSegment::Text("component".repeat(64))],
            0,
            &bounds,
            &owner,
        )
        .unwrap();
        for ordinal in 0..128 {
            key = NodeKey::construct(
                "package".into(),
                vec![PathSegment::Node(key)],
                ordinal,
                &bounds,
                &owner,
            )
            .unwrap();
        }
        key
    };
    let (left, right) = (make(), make());
    let (left, right) = (
        UnitId::from_compound_terms(vec![(left, Integer::from(42_i64))], &bounds, &owner).unwrap(),
        UnitId::from_compound_terms(vec![(right, Integer::from(42_i128))], &bounds, &owner)
            .unwrap(),
    );
    let (mut left_type, mut right_type) = (
        ValueType::Quantity(left.clone()),
        ValueType::Quantity(right.clone()),
    );
    for _ in 0..128 {
        left_type = ValueType::option(left_type, &bounds, &owner).unwrap();
        right_type = ValueType::option(right_type, &bounds, &owner).unwrap();
    }
    let counts = allocation_counter::measure(|| {
        assert_eq!(left, right);
        assert_eq!(left.cmp(&right), core::cmp::Ordering::Equal);
        assert_eq!(left_type, right_type);
        let mut a = DefaultHasher::new();
        let mut b = DefaultHasher::new();
        left_type.hash(&mut a);
        right_type.hash(&mut b);
        assert_eq!(a.finish(), b.finish());
    });
    assert_eq!(counts.count_total, 0);
}
