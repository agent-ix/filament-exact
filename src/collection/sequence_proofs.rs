// SPDX-License-Identifier: AGPL-3.0-or-later
//! Kani inputs for operation proofs over already admitted integer sequences.
use super::*;
use core::mem::ManuallyDrop;

impl CollectionValue {
    /// Build only the active prefix. Every integer contributes one occurrence.
    #[doc(hidden)]
    pub fn kani_integer_sequence<const N: usize>(raw: &[i64; N], len: usize) -> Self {
        assert!(len <= N);
        let mut elements = Vec::with_capacity(N);
        for item in &raw[..len] {
            elements.push(Value::Integer(Integer::from(*item)));
        }
        Self {
            collection_type: CollectionType::new(
                CollectionKind::Sequence,
                ValueType::Integer,
                Some(CardinalityBound::at_most(length_amount(N))),
            ),
            elements,
            occ: Integer::from(len + 1),
            measure: crate::value::Measure::default(),
            _storage: None,
            drop_frame: Some(Box::new(crate::drop_queue::DropFrame {
                pending: ValueChildren::Empty,
                next: None,
                storage: None,
            })),
        }
    }
}

pub(super) fn meter() -> crate::Bounds {
    crate::Bounds::new(
        crate::ValueLimits {
            integer_bits: u64::MAX,
            decimal_digits: u64::MAX,
            scale_expansion: u64::MAX,
            text_input_bytes: u64::MAX,
            text_scalars: u64::MAX,
            normalized_scalars: u64::MAX,
            unit_edges: u64::MAX,
            value_occurrences: u64::MAX,
        },
        crate::Cancel::new(),
    )
}

fn check<const N: usize>() {
    let raw: [i64; N] = kani::any();
    let len: usize = kani::any();
    kani::assume(len <= N);
    // Split only on length so each path gets a concrete allocation size.
    // All active and inactive integers remain unconstrained.
    match len {
        0 => prefix(&raw, 0),
        1 => prefix(&raw, 1),
        2 => prefix(&raw, 2),
        3 => prefix(&raw, 3),
        4 => prefix(&raw, 4),
        5 => prefix(&raw, 5),
        6 => prefix(&raw, 6),
        7 => prefix(&raw, 7),
        8 => prefix(&raw, 8),
        _ => unreachable!(),
    }
    kani::cover!(len == 0);
    kani::cover!(len == N);
    kani::cover!(len >= 2 && raw[0] == raw[1]);
}

fn prefix<const N: usize>(raw: &[i64; N], len: usize) {
    let ty = CollectionType::new(
        CollectionKind::Sequence,
        ValueType::Integer,
        Some(CardinalityBound::new(0, length_amount(N)).unwrap()),
    );
    let mut funding = meter();
    // Retain both owners through the assertions. Recursive cleanup is outside
    // the constructor agreement claim.
    let public = ManuallyDrop::new(from_admitted_small_ints(
        ty,
        &raw[..len],
        &mut funding,
        &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 20),
    ));
    let input = ManuallyDrop::new(CollectionValue::kani_integer_sequence(raw, len));
    let Ok(Outcome::Completed(Value::Collection(actual))) = &*public else {
        panic!("the public constructor must complete")
    };
    // Compare both to the input position by position. This preserves order
    // and multiplicity without invoking general recursive Value equality.
    check_value(actual, raw, len);
    check_value(&input, raw, len);
}

fn check_value<const N: usize>(value: &CollectionValue, raw: &[i64; N], len: usize) {
    let ty = value.collection_type();
    assert!(ty.kind() == CollectionKind::Sequence);
    assert!(matches!(ty.element(), ValueType::Integer));
    assert!(ty.bound() == Some(CardinalityBound::at_most(length_amount(N))));
    assert!(value.occ().native() == Some((len + 1) as i128));
    assert!(value.elements().len() == len);
    for index in 0..len {
        let Value::Integer(integer) = &value.elements()[index] else {
            panic!("expected integer")
        };
        assert!(
            integer.native() == Some(i128::from(raw[index])),
            "same integer at each position"
        );
    }
}

#[kani::proof]
fn sequence_2() {
    check::<2>();
}

#[kani::proof]
fn sequence_4() {
    check::<4>();
}

#[kani::proof]
fn sequence_8() {
    check::<8>();
}
