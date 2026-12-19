// SPDX-License-Identifier: AGPL-3.0-or-later
//! Public owned values and descriptors retain their own storage across constructors.

use filament_exact::{
    form_collection, from_admitted_slots, Bounds, Cancel, CancelCause, CardinalityBound,
    CollectionKind, CollectionType, FieldValue, Integer, IntegerInterval, LimitKind, MapType,
    Needed, NodeKey, Outcome, PathSegment, PhysicalStop, Refusal, SemanticStop, Stop,
    StorageBudget, StorageClass, Value, ValueLimits, ValueType,
};
use ix_trace_rs::trace;

fn limits() -> ValueLimits {
    ValueLimits {
        integer_bits: 1024,
        decimal_digits: 1024,
        scale_expansion: 1024,
        text_input_bytes: 1024,
        text_scalars: 1024,
        normalized_scalars: 1024,
        unit_edges: 128,
        value_occurrences: 128,
    }
}

fn bounds(limits: ValueLimits) -> Bounds {
    Bounds::new(limits, Cancel::new())
}

fn owner() -> StorageBudget {
    StorageBudget::new(StorageClass::Retained, 1 << 20)
}

#[test]
#[trace("TC-909", "FR-418-AC-9", "FR-418-AC-15", "FR-418-AC-23")]
fn owned_leaves_move_into_collection_and_composite() {
    let bounds = bounds(limits());
    let source_owner = owner();
    let copies = owner();
    let container = owner();
    let text = Value::string("e\u{301}", &bounds, &source_owner).unwrap();
    let bytes = Value::bytes(&[0, 0xff, 0x80], &bounds, &source_owner).unwrap();
    let integer =
        Value::Integer(Integer::parse_canonical(&"9".repeat(100), &bounds, &source_owner).unwrap());
    let source_bytes = source_owner.live();

    let text_copy = text.checked_copy(&bounds, &copies).unwrap();
    assert_eq!(copies.live(), 3);
    let collection = form_collection(
        &CollectionType::new(CollectionKind::Sequence, ValueType::String, None),
        vec![text_copy],
        &bounds,
        &container,
    )
    .completed()
    .unwrap();
    assert_eq!(copies.live(), 3);
    assert!(container.live() > 0);
    let Value::Collection(sequence) = &collection else {
        panic!("expected sequence")
    };
    assert!(matches!(sequence.elements(), [Value::String(s)] if s.as_str() == "e\u{301}"));
    drop(collection);
    assert_eq!(copies.live(), 0);
    assert_eq!(container.live(), 0);

    let bytes_copy = bytes.checked_copy(&bounds, &copies).unwrap();
    let integer_copy = integer.checked_copy(&bounds, &copies).unwrap();
    let retained_copies = copies.live();
    assert!(retained_copies > 3);
    let declaration = NodeKey::construct(
        "p".into(),
        vec![PathSegment::Text("C".into())],
        0,
        &bounds,
        &container,
    )
    .unwrap();
    let composite = from_admitted_slots(
        declaration,
        vec![
            FieldValue::Present(bytes_copy),
            FieldValue::Present(integer_copy),
        ]
        .into_boxed_slice(),
        &bounds,
        &container,
    )
    .completed()
    .unwrap();
    assert_eq!(copies.live(), retained_copies);
    let Value::Composite(record) = &composite else {
        panic!("expected composite")
    };
    let Value::Integer(expected) = &integer else {
        panic!("expected integer")
    };
    assert!(
        matches!(record.slots(), [FieldValue::Present(Value::Bytes(b)), FieldValue::Present(Value::Integer(n))] if b.as_slice() == [0, 0xff, 0x80] && n == expected)
    );
    drop(composite);
    assert_eq!(copies.live(), 0);
    assert_eq!(container.live(), 0);
    assert_eq!(source_owner.live(), source_bytes);
    drop((text, bytes, integer));
    assert_eq!(source_owner.live(), 0);
}

#[test]
#[trace("TC-909", "FR-418-AC-15", "FR-418-AC-23")]
fn shared_sources_and_duplicate_bag_members_keep_their_owners() {
    let bounds = bounds(limits());
    let source_owner = owner();
    let copies = owner();
    let container = owner();
    let source = Value::bytes(&[0xff; 32], &bounds, &source_owner).unwrap();
    let first = source.checked_copy(&bounds, &copies).unwrap();
    let second = source.checked_copy(&bounds, &copies).unwrap();
    assert_eq!(copies.live(), 64);
    let bag = form_collection(
        &CollectionType::new(CollectionKind::Bag, ValueType::Bytes, None),
        vec![first, second],
        &bounds,
        &container,
    )
    .completed()
    .unwrap();
    // The first occurrence survives grouping; a fresh copy for the second
    // occurrence belongs to the bag's construction owner.
    assert_eq!(copies.live(), 32);
    assert!(container.live() > 32);
    let Value::Collection(group) = &bag else {
        panic!("expected bag")
    };
    assert_eq!(group.elements().len(), 2);
    assert!(group
        .elements()
        .iter()
        .all(|v| matches!(v, Value::Bytes(b) if b.as_slice() == [0xff; 32])));

    let sharing_owner = owner();
    let shared = bag.checked_copy(&bounds, &sharing_owner).unwrap();
    assert_eq!(sharing_owner.live(), 0);
    let bag_storage = container.live();
    drop(bag);
    assert_eq!(copies.live(), 32);
    assert_eq!(container.live(), bag_storage);
    drop(source);
    assert_eq!(source_owner.live(), 0);
    let Value::Collection(group) = &shared else {
        panic!("expected shared bag")
    };
    assert_eq!(group.elements().len(), 2);
    drop(shared);
    assert_eq!(container.live(), 0);
    assert_eq!(copies.live(), 0);
}

#[test]
#[trace("TC-909", "FR-418-AC-2", "FR-418-AC-16", "FR-418-AC-23")]
fn copy_and_constructor_refusals_reclaim_unretained_storage() {
    let bounds = bounds(limits());
    let source_owner = owner();
    let source = Value::bytes(&[0xff; 64], &bounds, &source_owner).unwrap();
    let short = StorageBudget::new(StorageClass::Retained, 63);
    assert!(matches!(
        source.checked_copy(&bounds, &short),
        Err(Stop::Physical(PhysicalStop::WorkspaceLimit { .. }))
    ));
    assert_eq!(short.live(), 0);
    assert_eq!(source_owner.live(), 64);

    let copies = owner();
    let container = owner();
    let existing = copies.reserve(7).unwrap();
    let cancelled = self::bounds(limits());
    cancelled.cancel().cancel(CancelCause::Deadline);
    assert_eq!(
        source.checked_copy(&cancelled, &copies).unwrap_err(),
        Stop::Cancelled {
            cause: CancelCause::Deadline
        }
    );
    assert_eq!(copies.live(), 7);
    let copy = source.checked_copy(&bounds, &copies).unwrap();
    assert_eq!(copies.live(), 71);
    let stopped = form_collection(
        &CollectionType::new(
            CollectionKind::Sequence,
            ValueType::Bytes,
            Some(CardinalityBound::at_most(0)),
        ),
        vec![copy],
        &bounds,
        &container,
    );
    assert!(matches!(
        stopped,
        Outcome::Stopped(Stop::Semantic(SemanticStop::Refused(
            Refusal::CardinalityOutOfBound { .. }
        )))
    ));
    assert_eq!(copies.live(), 7);
    assert_eq!(container.live(), 0);
    drop(existing);
    assert_eq!(copies.live(), 0);
}

#[test]
#[trace("TC-909", "FR-418-AC-23")]
fn narrower_copy_bounds_revalidate_native_leaves_and_shared_nodes() {
    let wide = bounds(limits());
    let source_owner = owner();
    let copies = owner();
    let source = Value::string("éé", &wide, &source_owner).unwrap();
    let bytes = Value::bytes(&[0xff; 4], &wide, &source_owner).unwrap();
    let tight = bounds(ValueLimits {
        text_input_bytes: 3,
        ..limits()
    });
    for value in [&source, &bytes] {
        assert_eq!(
            value.checked_copy(&tight, &copies).unwrap_err(),
            Stop::ValueLimit {
                limit: LimitKind::TextInputBytes,
                bound: 3,
                needed: Needed::Exact(4),
            }
        );
        assert_eq!(copies.live(), 0);
    }
    let scalar_tight = bounds(ValueLimits {
        text_input_bytes: 4,
        text_scalars: 1,
        ..limits()
    });
    assert_eq!(
        source.checked_copy(&scalar_tight, &copies).unwrap_err(),
        Stop::ValueLimit {
            limit: LimitKind::TextScalars,
            bound: 1,
            needed: Needed::Exact(2),
        }
    );
    let copied_bytes = bytes.checked_copy(&scalar_tight, &copies).unwrap();
    assert_eq!(copies.live(), 4);
    drop(copied_bytes);
    assert_eq!(copies.live(), 0);
    let exact = bounds(ValueLimits {
        text_input_bytes: 4,
        text_scalars: 2,
        ..limits()
    });
    let copied_text = source.checked_copy(&exact, &copies).unwrap();
    assert_eq!(copies.live(), 4);
    drop(copied_text);

    let collection = form_collection(
        &CollectionType::new(CollectionKind::Sequence, ValueType::String, None),
        vec![source],
        &wide,
        &source_owner,
    )
    .completed()
    .unwrap();
    assert_eq!(
        collection.checked_copy(&scalar_tight, &copies).unwrap_err(),
        Stop::ValueLimit {
            limit: LimitKind::TextScalars,
            bound: 1,
            needed: Needed::Exact(2),
        }
    );
    assert_eq!(copies.live(), 0);
    drop((collection, bytes));
    assert_eq!(source_owner.live(), 0);
}

#[test]
#[trace("TC-909", "FR-418-AC-9", "FR-418-AC-15", "FR-418-AC-23")]
fn direct_and_nested_descriptor_copies_enforce_current_bounds() {
    let wide = bounds(limits());
    let narrow = bounds(ValueLimits {
        integer_bits: 128,
        ..limits()
    });
    let source = owner();
    let copies = owner();
    let endpoint = Integer::parse_canonical(&"9".repeat(100), &wide, &source).unwrap();
    let bits = endpoint.magnitude_bits();
    let descriptor = ValueType::Int(
        IntegerInterval::construct(Integer::zero(), endpoint, &wide, &source).unwrap(),
    );
    let owned = descriptor.checked_copy(&wide, &copies).unwrap();
    assert_eq!(owned, descriptor);
    assert!(copies.live() > 0);
    drop(owned);
    assert_eq!(copies.live(), 0);
    let expected = Stop::ValueLimit {
        limit: LimitKind::IntegerBits,
        bound: 128,
        needed: Needed::Exact(bits),
    };
    assert_eq!(
        descriptor.checked_copy(&narrow, &copies).unwrap_err(),
        expected
    );
    let nested = ValueType::option(
        descriptor.checked_copy(&wide, &source).unwrap(),
        &wide,
        &source,
    )
    .unwrap();
    assert_eq!(nested.checked_copy(&narrow, &copies).unwrap_err(), expected);
    let map_key = ValueType::map(
        MapType::new(
            descriptor.checked_copy(&wide, &source).unwrap(),
            ValueType::Boolean,
            None,
        )
        .unwrap(),
        &wide,
        &source,
    )
    .unwrap();
    assert_eq!(
        map_key.checked_copy(&narrow, &copies).unwrap_err(),
        expected
    );
    let map_child = ValueType::map(
        MapType::new(ValueType::Boolean, nested, None).unwrap(),
        &wide,
        &source,
    )
    .unwrap();
    assert_eq!(
        map_child.checked_copy(&narrow, &copies).unwrap_err(),
        expected
    );
    assert_eq!(copies.live(), 0);
    drop((descriptor, map_key, map_child));
    assert_eq!(source.live(), 0);
}
