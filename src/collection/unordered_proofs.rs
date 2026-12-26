// SPDX-License-Identifier: AGPL-3.0-or-later
//! Agreement inputs for unordered integer collections.
use super::*;
use core::mem::ManuallyDrop;

impl CollectionValue {
    #[doc(hidden)]
    pub fn kani_integer_set(raw: &[i64; 2], len: usize) -> Self {
        unordered(raw, len, CollectionKind::Set)
    }

    #[doc(hidden)]
    pub fn kani_integer_bag(raw: &[i64; 2], len: usize) -> Self {
        unordered(raw, len, CollectionKind::Bag)
    }
}

fn unordered(raw: &[i64; 2], len: usize, kind: CollectionKind) -> CollectionValue {
    assert!(len <= 2);
    let mut sorted = [0i64; 2];
    let mut used = 0;
    for &candidate in &raw[..len] {
        if kind == CollectionKind::Set && sorted[..used].contains(&candidate) {
            continue;
        }
        let mut at = used;
        while at > 0 && sorted[at - 1] > candidate {
            sorted[at] = sorted[at - 1];
            at -= 1;
        }
        sorted[at] = candidate;
        used += 1;
    }
    let mut elements = Vec::with_capacity(2);
    for &item in &sorted[..used] {
        elements.push(Value::Integer(Integer::from(item)));
    }
    CollectionValue {
        collection_type: CollectionType::new(
            kind,
            ValueType::Integer,
            Some(CardinalityBound::at_most(length_amount(2))),
        ),
        elements,
        occ: Integer::from(used + 1),
        measure: crate::value::Measure::default(),
        _storage: None,
        drop_frame: Some(Box::new(crate::drop_queue::DropFrame {
            pending: ValueChildren::Empty,
            next: None,
            storage: None,
        })),
    }
}

fn prefix(raw: &[i64; 2], len: usize, kind: CollectionKind) {
    let ty = CollectionType::new(
        kind,
        ValueType::Integer,
        Some(CardinalityBound::new(0, length_amount(2)).unwrap()),
    );
    let bounds = sequence_proofs::meter();
    let storage = crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 20);
    let public = ManuallyDrop::new(from_admitted_small_ints(ty, &raw[..len], &bounds, &storage));
    let input = ManuallyDrop::new(match kind {
        CollectionKind::Set => CollectionValue::kani_integer_set(raw, len),
        CollectionKind::Bag => CollectionValue::kani_integer_bag(raw, len),
        _ => unreachable!(),
    });
    let Outcome::Completed(Value::Collection(actual)) = &*public else {
        panic!("the public constructor must complete")
    };
    assert!(actual.collection_type().kind() == kind);
    assert!(input.collection_type().kind() == kind);
    assert!(matches!(
        actual.collection_type().element(),
        ValueType::Integer
    ));
    assert!(matches!(
        input.collection_type().element(),
        ValueType::Integer
    ));
    let bound = Some(CardinalityBound::at_most(length_amount(2)));
    assert!(actual.collection_type().bound() == bound);
    assert!(input.collection_type().bound() == bound);
    let count = actual.elements().len();
    assert!(actual.elements_capacity() == count);
    assert!(count == input.elements().len());
    assert!(actual.occ().native() == Some(count as i128 + 1));
    assert!(input.occ().native() == Some(count as i128 + 1));
    assert!(count <= len);
    if kind == CollectionKind::Bag {
        assert!(count == len);
    }
    // One arbitrary probe establishes every multiplicity, including absence.
    let probe: i64 = kani::any();
    let mut before = 0usize;
    for item in &raw[..len] {
        before += usize::from(*item == probe);
    }
    let mut after = 0usize;
    let mut previous = None;
    for index in 0..count {
        let (Value::Integer(a), Value::Integer(b)) =
            (&actual.elements()[index], &input.elements()[index])
        else {
            panic!("expected two integers")
        };
        assert!(a.native().is_some() && a.native() == b.native());
        let current = a.native().unwrap();
        if let Some(last) = previous {
            assert!(last < current || (kind == CollectionKind::Bag && last == current));
        }
        previous = Some(current);
        after += usize::from(current == i128::from(probe));
    }
    let expected = if kind == CollectionKind::Set {
        before.min(1)
    } else {
        before
    };
    assert!(after == expected);
}

fn check(kind: CollectionKind) {
    let raw: [i64; 2] = kani::any();
    let len: usize = kani::any();
    kani::assume(len <= 2);
    match len {
        0 => prefix(&raw, 0, kind),
        1 => prefix(&raw, 1, kind),
        2 => prefix(&raw, 2, kind),
        _ => unreachable!(),
    }
    kani::cover!(len == 0);
    kani::cover!(len == 2 && raw[0] > raw[1]);
    kani::cover!(len == 2 && raw[0] == raw[1]);
}

#[kani::proof]
fn set_2() {
    check(CollectionKind::Set);
}

#[kani::proof]
fn bag_2() {
    check(CollectionKind::Bag);
}
