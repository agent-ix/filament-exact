// SPDX-License-Identifier: AGPL-3.0-or-later
//! Kernel union construction and traversal controls. These exercise trusted
//! kernel seams, not package admission, SV registry eligibility or v2 transport.

use filament_exact::ValueArc as Arc;
use std::cmp::Ordering;
use std::fmt::{self, Write};

use filament_exact::{
    compare_keys, evaluate_union, form_collection, form_grouped, from_admitted_slots,
    plan_equality, planned_equality, union, Bounds, CheckedInvariantCause, CollectionKind,
    CollectionType, Component, ConstructionCause, ConstructionRefusal, Deferred, EnumMember,
    FieldValue, IeeeValue, Integer, LimitKind, NodeKey, OptionValue, Outcome, PathSegment, Refusal,
    Undefined, UnionMember, UnionValue, Value, ValueLimits, ValueType, VariantId,
};
use ix_trace_rs::trace;

fn circle() -> UnionMember {
    UnionMember::from_admitted(declaration(), "Circle").unwrap()
}

fn empty() -> UnionMember {
    UnionMember::from_admitted(declaration(), "Empty").unwrap()
}

fn declaration() -> NodeKey {
    key(0xD1)
}

fn key(byte: u8) -> NodeKey {
    NodeKey::new("test", vec![PathSegment::Text(byte.to_string())], 0).unwrap()
}

fn fixture(name: &str) -> UnionMember {
    UnionMember::from_admitted(declaration(), name).unwrap()
}

fn integer(value: i64) -> Value {
    Value::Integer(Integer::from(value))
}

fn make(member: UnionMember, payload: &[i64]) -> Value {
    let shape = vec![ValueType::Integer; payload.len()];
    union(
        &shape,
        member,
        payload.iter().copied().map(integer).collect(),
    )
    .unwrap()
}

fn meter() -> Bounds {
    Bounds::new(
        ValueLimits {
            integer_bits: u64::MAX,
            decimal_digits: u64::MAX,
            scale_expansion: u64::MAX,
            text_input_bytes: u64::MAX,
            text_scalars: u64::MAX,
            normalized_scalars: u64::MAX,
            unit_edges: u64::MAX,
            value_occurrences: u64::MAX,
        },
        filament_exact::Cancel::new(),
    )
}

fn equal(left: &Value, right: &Value) -> bool {
    planned_equality(
        left,
        right,
        &mut meter(),
        &filament_exact::StorageBudget::new(filament_exact::StorageClass::Workspace, 1 << 30),
    )
    .completed()
    .expect("valid equality operands")
}

#[trace("FR-379-AC-1", "FR-389-AC-8")]
#[test]
fn union_construction_keeps_identity_positions_and_occurrences() {
    let nullary = make(empty(), &[]);
    let rect = make(fixture("Rect"), &[2, 3]);
    assert_eq!(nullary.occ(), Integer::one());
    assert_eq!(rect.occ(), Integer::from(3_u64));
    let Value::Union(rect) = &rect else {
        panic!("a union value")
    };
    assert_eq!(rect.declaration(), &declaration());
    assert_eq!(
        rect.variant(),
        &VariantId::new(declaration(), "Rect").unwrap()
    );
    assert_eq!(rect.member().identifier(), "Rect");
    assert!(equal(&rect.payload()[0], &integer(2)));
    assert!(equal(&rect.payload()[1], &integer(3)));
    assert!(ValueType::Composite(declaration()).admits(&nullary));
    assert!(!ValueType::Composite(key(7)).admits(&nullary));
    assert!(!ValueType::Integer.admits(&nullary));
}

#[trace("FR-379-AC-2")]
#[test]
fn union_position_and_arity_refusals_are_typed() {
    let cases = [
        (
            vec![],
            vec![integer(1)],
            Component::Value,
            ConstructionCause::WrongArity {
                declared: 0,
                supplied: 1,
            },
        ),
        (
            vec![ValueType::Integer, ValueType::Integer],
            vec![integer(1)],
            Component::Value,
            ConstructionCause::WrongArity {
                declared: 2,
                supplied: 1,
            },
        ),
        (
            vec![ValueType::Integer],
            vec![Value::Boolean(true)],
            Component::Position(0),
            ConstructionCause::TypeMismatch,
        ),
    ];
    for (shape, payload, component, cause) in cases {
        let Err(actual) = union(&shape, circle(), payload) else {
            panic!("construction must refuse")
        };
        assert_eq!(actual, ConstructionRefusal { component, cause });
    }
}

#[trace("FR-379-AC-4")]
#[test]
fn union_equality_compares_members_and_payload_positions() {
    let rect = make(fixture("Rect"), &[2, 3]);
    assert!(equal(&rect, &make(fixture("Rect"), &[2, 3])));
    assert!(!equal(&rect, &make(fixture("Rect"), &[3, 2])));
    assert!(!equal(&make(empty(), &[]), &make(circle(), &[0])));
    assert!(!equal(
        &make(circle(), &[3]),
        &make(fixture("Square"), &[3])
    ));
    assert_eq!(
        plan_equality(
            &rect,
            &rect,
            &filament_exact::Bounds::new(
                filament_exact::ValueLimits {
                    integer_bits: u64::MAX,
                    decimal_digits: u64::MAX,
                    scale_expansion: u64::MAX,
                    text_input_bytes: u64::MAX,
                    text_scalars: u64::MAX,
                    normalized_scalars: u64::MAX,
                    unit_edges: u64::MAX,
                    value_occurrences: u64::MAX
                },
                filament_exact::Cancel::new()
            ),
            &filament_exact::StorageBudget::new(filament_exact::StorageClass::Workspace, 1 << 30)
        )
        .unwrap()
        .pair_events(),
        &Integer::from(3_u64)
    );
    assert!(equal(&make(empty(), &[]), &make(empty(), &[])));
}

#[trace("FR-379-AC-5")]
#[test]
fn foreign_union_enum_and_composite_kinds_remain_distinct() {
    let left = make(circle(), &[1]);
    let foreign = UnionMember::from_admitted(key(0xD2), "Circle").unwrap();
    for other in [
        make(foreign, &[1]),
        Value::Enum(EnumMember::new(circle().variant().clone(), 0)),
        from_admitted_slots(
            declaration(),
            vec![FieldValue::Present(integer(1))].into_boxed_slice(),
        ),
    ] {
        assert_eq!(compare_keys(&left, &other), None);
        assert_eq!(
            plan_equality(
                &left,
                &other,
                &filament_exact::Bounds::new(
                    filament_exact::ValueLimits {
                        integer_bits: u64::MAX,
                        decimal_digits: u64::MAX,
                        scale_expansion: u64::MAX,
                        text_input_bytes: u64::MAX,
                        text_scalars: u64::MAX,
                        normalized_scalars: u64::MAX,
                        unit_edges: u64::MAX,
                        value_occurrences: u64::MAX
                    },
                    filament_exact::Cancel::new()
                ),
                &filament_exact::StorageBudget::new(
                    filament_exact::StorageClass::Workspace,
                    1 << 30
                )
            ),
            Err(filament_exact::Stop::Semantic(
                filament_exact::SemanticStop::Refused(Refusal::CheckedInvariant {
                    cause: CheckedInvariantCause::ValueKindMismatch,
                })
            ))
        );
    }
    let short = make(fixture("Rect"), &[1]);
    let long = make(fixture("Rect"), &[1, 2]);
    assert_eq!(compare_keys(&short, &long), None);
    assert_eq!(
        plan_equality(
            &short,
            &long,
            &filament_exact::Bounds::new(
                filament_exact::ValueLimits {
                    integer_bits: u64::MAX,
                    decimal_digits: u64::MAX,
                    scale_expansion: u64::MAX,
                    text_input_bytes: u64::MAX,
                    text_scalars: u64::MAX,
                    normalized_scalars: u64::MAX,
                    unit_edges: u64::MAX,
                    value_occurrences: u64::MAX
                },
                filament_exact::Cancel::new()
            ),
            &filament_exact::StorageBudget::new(filament_exact::StorageClass::Workspace, 1 << 30)
        ),
        Err(filament_exact::Stop::Semantic(
            filament_exact::SemanticStop::Refused(Refusal::CheckedInvariant {
                cause: CheckedInvariantCause::ValueKindMismatch,
            })
        ))
    );
}

#[trace("FR-379-AC-6")]
#[test]
fn union_keys_order_case_utf8_then_payload_positions() {
    let one = make(fixture("Rect"), &[1]);
    let other = make(fixture("Rect"), &[1]);
    assert_eq!(compare_keys(&one, &other), Some(Ordering::Equal));
    assert!(equal(&one, &other));
    let first = make(fixture("Alpha"), &[9]);
    let second = make(fixture("Zulu"), &[0]);
    assert_eq!(compare_keys(&first, &second), Some(Ordering::Less));
    assert_eq!(compare_keys(&second, &first), Some(Ordering::Greater));
    let rect = make(fixture("Rect"), &[2, 9]);
    let later = make(fixture("Rect"), &[3, 1]);
    assert_eq!(compare_keys(&rect, &later), Some(Ordering::Less));
    assert_eq!(
        compare_keys(&rect, &make(fixture("Rect"), &[2, 10])),
        Some(Ordering::Less)
    );
    assert_eq!(
        compare_keys(&rect, &make(fixture("Rect"), &[2, 9])),
        Some(Ordering::Equal)
    );
    assert_eq!(
        compare_keys(&make(circle(), &[1]), &make(empty(), &[])),
        Some(Ordering::Less)
    );
    assert_eq!(
        compare_keys(&make(empty(), &[]), &make(empty(), &[])),
        Some(Ordering::Equal)
    );
}

fn input() -> Vec<Value> {
    vec![
        make(fixture("Rect"), &[2, 3]),
        make(empty(), &[]),
        make(circle(), &[5]),
        make(circle(), &[1]),
        make(fixture("Rect"), &[2, 3]),
    ]
}

fn assert_elements(value: Value, expected: Vec<Value>) {
    let Value::Collection(collection) = value else {
        panic!("completed collection")
    };
    assert_eq!(collection.elements().len(), expected.len());
    for (actual, expected) in collection.elements().iter().zip(&expected) {
        assert!(equal(actual, expected), "wrong canonical member or payload");
    }
}

#[trace("FR-379-AC-7")]
#[test]
fn union_collections_sort_deduplicate_and_preserve_first_occurrence() {
    for reversed in [false, true] {
        for kind in [
            CollectionKind::Set,
            CollectionKind::Bag,
            CollectionKind::OrderedSet,
            CollectionKind::Sequence,
        ] {
            let mut input = input();
            if reversed {
                input.reverse();
            }
            let expected = match kind {
                CollectionKind::Set => vec![
                    make(circle(), &[1]),
                    make(circle(), &[5]),
                    make(empty(), &[]),
                    make(fixture("Rect"), &[2, 3]),
                ],
                CollectionKind::Bag => vec![
                    make(circle(), &[1]),
                    make(circle(), &[5]),
                    make(empty(), &[]),
                    make(fixture("Rect"), &[2, 3]),
                    make(fixture("Rect"), &[2, 3]),
                ],
                CollectionKind::OrderedSet if reversed => vec![
                    make(fixture("Rect"), &[2, 3]),
                    make(circle(), &[1]),
                    make(circle(), &[5]),
                    make(empty(), &[]),
                ],
                CollectionKind::OrderedSet => vec![
                    make(fixture("Rect"), &[2, 3]),
                    make(empty(), &[]),
                    make(circle(), &[5]),
                    make(circle(), &[1]),
                ],
                CollectionKind::Sequence => input.clone(),
            };
            let declared = CollectionType::new(kind, ValueType::Composite(declaration()), None);
            let value = form_collection(
                &declared,
                input,
                &mut meter(),
                &filament_exact::StorageBudget::new(
                    filament_exact::StorageClass::Workspace,
                    1 << 30,
                ),
            )
            .unwrap()
            .completed()
            .unwrap();
            assert_elements(value, expected);
        }
    }
}

#[trace("FR-379-AC-6")]
#[test]
fn member_declaration_order_does_not_reach_union_key_order() {
    // The member's declared case name determines order within each owner.
    for (declaration, bindings) in [
        (key(10), ["Zulu", "Alpha", "Middle"]),
        (key(11), ["Middle", "Zulu", "Alpha"]),
    ] {
        let values = bindings
            .into_iter()
            .map(|name| {
                union(
                    &[],
                    UnionMember::from_admitted(declaration.clone(), name).unwrap(),
                    vec![],
                )
                .unwrap()
            })
            .collect();
        let declared =
            CollectionType::new(CollectionKind::Set, ValueType::Composite(declaration), None);
        let Value::Collection(result) = form_collection(
            &declared,
            values,
            &mut meter(),
            &filament_exact::StorageBudget::new(filament_exact::StorageClass::Workspace, 1 << 30),
        )
        .unwrap()
        .completed()
        .unwrap() else {
            panic!("set")
        };
        let names: Vec<_> = result
            .elements()
            .iter()
            .map(|value| {
                let Value::Union(value) = value else {
                    panic!("union")
                };
                value.member().identifier()
            })
            .collect();
        assert_eq!(names, ["Alpha", "Middle", "Zulu"]);
    }
}

/// Trusted kernel keylessness and sequence storage only; S3 type-reference
/// eligibility in FSL FR-323-AC-3 requires a checker witness outside this test.
#[trace("FR-379-AC-7")]
#[test]
fn ieee_union_payload_has_no_key_and_sequence_keeps_occurrences() {
    let measured = |bits: u64| {
        UnionValue::from_admitted(
            fixture("Measured"),
            vec![Value::Float(IeeeValue::binary64(bits))],
        )
    };
    let value = measured(0x3ff0_0000_0000_0000);
    assert_eq!(compare_keys(&value, &value), None);
    let set = CollectionType::new(
        CollectionKind::Set,
        ValueType::Composite(declaration()),
        None,
    );
    let (positive, negative) = (measured(0), measured(0x8000_0000_0000_0000));
    let Value::Collection(grouped) = form_grouped(
        &set,
        vec![positive.clone(), negative.clone()],
        &mut meter(),
        &filament_exact::StorageBudget::new(filament_exact::StorageClass::Workspace, 1 << 30),
    )
    .completed()
    .expect("an IEEE payload has a totalOrder membership key") else {
        panic!("grouped set")
    };
    assert_eq!(
        format!("{:?}", grouped.elements()),
        format!("{:?}", [negative, positive])
    );
    let Value::Collection(merged) = form_collection(
        &set,
        vec![value.clone(), value.clone()],
        &mut meter(),
        &filament_exact::StorageBudget::new(filament_exact::StorageClass::Workspace, 1 << 30),
    )
    .unwrap()
    .completed()
    .unwrap() else {
        panic!("merged set")
    };
    assert_eq!(
        format!("{:?}", merged.elements()),
        format!("{:?}", std::slice::from_ref(&value))
    );
    let sequence = CollectionType::new(
        CollectionKind::Sequence,
        ValueType::Composite(declaration()),
        None,
    );
    let Value::Collection(result) = form_collection(
        &sequence,
        vec![value.clone(), value],
        &mut meter(),
        &filament_exact::StorageBudget::new(filament_exact::StorageClass::Workspace, 1 << 30),
    )
    .unwrap()
    .completed()
    .unwrap() else {
        panic!("sequence")
    };
    assert_eq!(result.elements().len(), 2);
    for element in result.elements() {
        let Value::Union(union) = element else {
            panic!("union element")
        };
        let [Value::Float(float)] = union.payload() else {
            panic!("one IEEE payload")
        };
        assert_eq!(*float, IeeeValue::binary64(0x3ff0_0000_0000_0000));
    }
}

/// Kernel construction-stop subset; caller `case` evaluation remains external.
#[trace("FR-379-AC-3")]
#[test]
fn evaluated_union_preserves_deferred_fault_and_first_stop() {
    let calls = std::cell::Cell::new(0);
    let payload: Vec<Deferred<'_>> = vec![
        Box::new(|_| {
            calls.set(1);
            Outcome::Stopped(filament_exact::Stop::Semantic(
                filament_exact::SemanticStop::Undefined(Undefined::DivisionByZero),
            ))
        }),
        Box::new(|_| {
            calls.set(2);
            Outcome::Completed(integer(3))
        }),
    ];
    let mut stopped_meter = meter();
    assert!(matches!(
        evaluate_union(
            &[ValueType::Integer, ValueType::Integer],
            fixture("Rect"),
            payload,
            &mut stopped_meter
        )
        .unwrap(),
        Outcome::Stopped(filament_exact::Stop::Semantic(
            filament_exact::SemanticStop::Undefined(Undefined::DivisionByZero)
        ))
    ));
    assert_eq!(calls.get(), 1);

    let payload: Vec<Deferred<'_>> = vec![Box::new(|_| Outcome::Completed(Value::Boolean(true)))];
    assert!(matches!(
        evaluate_union(&[ValueType::Integer], circle(), payload, &mut meter()).unwrap(),
        Outcome::Stopped(filament_exact::Stop::Semantic(
            filament_exact::SemanticStop::Refused(Refusal::CheckedInvariant {
                cause: CheckedInvariantCause::DeferredResultNotAdmitted
            })
        ))
    ));
}

fn deep(levels: usize) -> Value {
    let mut value = make(empty(), &[]);
    for _ in 0..levels {
        value = union(
            &[ValueType::option(ValueType::Composite(declaration()))],
            fixture("Link"),
            vec![OptionValue::present(ValueType::Composite(declaration()), value).unwrap()],
        )
        .unwrap();
    }
    value
}

#[derive(Default)]
struct Brackets {
    open: usize,
    close: usize,
}
impl fmt::Write for Brackets {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for byte in text.bytes() {
            match byte {
                b'(' | b'{' | b'[' => self.open += 1,
                b')' | b'}' | b']' => self.close += 1,
                _ => {}
            }
        }
        Ok(())
    }
}

#[trace("FR-379-AC-8")]
#[test]
fn ten_thousand_union_levels_clone_compare_format_and_drop_on_small_stack() {
    std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(|| {
            let left = deep(10_000);
            let right = deep(10_000);
            let copy = left.clone();
            assert_eq!(left.occ(), Integer::from(20_001_u64));
            assert_eq!(
                plan_equality(
                    &left,
                    &right,
                    &filament_exact::Bounds::new(
                        filament_exact::ValueLimits {
                            integer_bits: u64::MAX,
                            decimal_digits: u64::MAX,
                            scale_expansion: u64::MAX,
                            text_input_bytes: u64::MAX,
                            text_scalars: u64::MAX,
                            normalized_scalars: u64::MAX,
                            unit_edges: u64::MAX,
                            value_occurrences: u64::MAX
                        },
                        filament_exact::Cancel::new()
                    ),
                    &filament_exact::StorageBudget::new(
                        filament_exact::StorageClass::Workspace,
                        1 << 30
                    )
                )
                .unwrap()
                .pair_events(),
                &Integer::from(20_001_u64)
            );
            assert!(equal(&left, &right));
            assert_eq!(compare_keys(&left, &right), Some(Ordering::Equal));
            assert!(ValueType::Composite(declaration()).admits(&left));
            let mut sink = Brackets::default();
            write!(&mut sink, "{left:?}").unwrap();
            assert!(sink.open >= 20_001);
            assert_eq!(sink.open, sink.close);
            drop(left);
            assert_eq!(copy.occ(), Integer::from(20_001_u64));
            drop(copy);
            drop(right);
        })
        .unwrap()
        .join()
        .unwrap();
}

#[trace("FR-379-AC-8")]
#[test]
fn shared_union_children_count_each_occurrence_and_clone_shares_root() {
    let child = deep(1_000);
    let root = UnionValue::from_admitted(fixture("Pair"), vec![child.clone(), child]);
    assert_eq!(root.occ(), Integer::from(4_003_u64));
    let copy = root.clone();
    let (Value::Union(root), Value::Union(copy)) = (&root, &copy) else {
        panic!("union")
    };
    assert!(Arc::ptr_eq(root, copy));
    let (Value::Union(first), Value::Union(second)) = (&root.payload()[0], &root.payload()[1])
    else {
        panic!("shared union children")
    };
    assert!(Arc::ptr_eq(first, second));
}

#[trace("FR-379-AC-8")]
#[test]
fn union_storage_grows_linearly_with_depth() {
    let retained = |levels| {
        let mut value = None;
        let allocation = allocation_counter::measure(|| value = Some(deep(levels)));
        assert_eq!(value.as_ref().unwrap().occ(), Integer::from(2 * levels + 1));
        assert!(allocation.bytes_current > 0);
        drop(value);
        allocation.bytes_current
    };
    let small = retained(1_000);
    let large = retained(2_000);
    assert!(large > small);
    assert!(
        large <= 3 * small,
        "nested values must retain linear storage"
    );
}

#[trace("FR-379-AC-8")]
#[test]
fn mixed_union_composite_collection_paths_walk_and_drop_on_small_stack() {
    std::thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(|| {
            let build = || {
                let mut value = make(empty(), &[]);
                let sequence = CollectionType::new(
                    CollectionKind::Sequence,
                    ValueType::Composite(declaration()),
                    None,
                );
                for _ in 0..10_000 {
                    let collection = filament_exact::from_admitted(sequence.clone(), vec![value]);
                    let record = from_admitted_slots(
                        declaration(),
                        vec![FieldValue::Present(collection)].into_boxed_slice(),
                    );
                    value = union(
                        &[ValueType::Composite(declaration())],
                        fixture("Nested"),
                        vec![record],
                    )
                    .unwrap();
                }
                value
            };
            let left = build();
            let right = build();
            assert_eq!(left.occ(), Integer::from(30_001_u64));
            // A present slot's pair is the contained value pair, so each link
            // contributes union, record and collection events.
            assert_eq!(
                plan_equality(
                    &left,
                    &right,
                    &filament_exact::Bounds::new(
                        filament_exact::ValueLimits {
                            integer_bits: u64::MAX,
                            decimal_digits: u64::MAX,
                            scale_expansion: u64::MAX,
                            text_input_bytes: u64::MAX,
                            text_scalars: u64::MAX,
                            normalized_scalars: u64::MAX,
                            unit_edges: u64::MAX,
                            value_occurrences: u64::MAX
                        },
                        filament_exact::Cancel::new()
                    ),
                    &filament_exact::StorageBudget::new(
                        filament_exact::StorageClass::Workspace,
                        1 << 30
                    )
                )
                .unwrap()
                .pair_events(),
                &Integer::from(30_001_u64)
            );
            assert!(equal(&left, &right));
            assert_eq!(compare_keys(&left, &right), Some(Ordering::Equal));
            let Value::Union(root) = &left else {
                panic!("union")
            };
            let node_copy = (**root).clone();
            let mut sink = Brackets::default();
            write!(&mut sink, "{node_copy:?}").unwrap();
            assert!(sink.open > 30_000);
            assert_eq!(sink.open, sink.close);
            drop(left);
            drop(node_copy);
            drop(right);
        })
        .unwrap()
        .join()
        .unwrap();
}
