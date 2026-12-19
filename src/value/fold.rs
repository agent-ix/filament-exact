// SPDX-License-Identifier: AGPL-3.0-or-later
//! Bottom-up folds over kernel values and declared value types.

use alloc::vec::Vec;
use core::slice;
use ix_trace_rs::implements;

use super::{FieldValue, Value, ValueType};

#[derive(Clone)]
enum TypeChildren<'a> {
    Empty,
    One(Option<&'a ValueType>),
}

impl<'a> Iterator for TypeChildren<'a> {
    type Item = &'a ValueType;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Empty => None,
            Self::One(child) => child.take(),
        }
    }
}

enum ValueChildren<'a> {
    Empty,
    One(Option<&'a Value>),
    Fields(slice::Iter<'a, FieldValue>),
    Values(slice::Iter<'a, Value>),
    MapEntries {
        entries: slice::Iter<'a, (Value, Value)>,
        value: Option<&'a Value>,
    },
}

impl<'a> Iterator for ValueChildren<'a> {
    type Item = &'a Value;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Empty => None,
            Self::One(child) => child.take(),
            Self::Fields(fields) => loop {
                match fields.next()? {
                    FieldValue::Present(value) => return Some(value),
                    FieldValue::Absent | FieldValue::Null => {}
                }
            },
            Self::Values(values) => values.next(),
            Self::MapEntries { entries, value } => {
                if let Some(value) = value.take() {
                    return Some(value);
                }
                let (key, entry_value) = entries.next()?;
                *value = Some(entry_value);
                Some(key)
            }
        }
    }
}

enum Task<'a, N, I> {
    Enter(&'a N),
    NextChild {
        node: &'a N,
        children: I,
        visited: usize,
    },
}

fn fold_postorder<'a, N, T, I>(
    root: &'a N,
    mut children_of: impl FnMut(&'a N) -> I,
    mut visit: impl FnMut(&N, &[T]) -> T,
) -> T
where
    I: Iterator<Item = &'a N>,
{
    let mut tasks = alloc::vec![Task::Enter(root)];
    let mut results = Vec::new();

    while let Some(task) = tasks.pop() {
        match task {
            Task::Enter(node) => tasks.push(Task::NextChild {
                node,
                children: children_of(node),
                visited: 0,
            }),
            Task::NextChild {
                node,
                mut children,
                visited,
            } => match children.next() {
                Some(child) => {
                    tasks.push(Task::NextChild {
                        node,
                        children,
                        visited: visited + 1,
                    });
                    tasks.push(Task::Enter(child));
                }
                None => {
                    let child_start = results
                        .len()
                        .checked_sub(visited)
                        .expect("each fold task has one result per visited child");
                    let result = visit(node, &results[child_start..]);
                    results.truncate(child_start);
                    results.push(result);
                }
            },
        }
    }

    results
        .pop()
        .expect("the fold always computes the root result")
}

impl ValueType {
    /// Folds this declared type in depth-first postorder without native
    /// recursion. The callback receives the current type and the folded
    /// result of its immediate nested type, when present. `Option` contributes
    /// its payload, `Collection` its element type and `Map` its value type;
    /// the map key remains metadata on the current node. Other variants have
    /// no fold children. A shared nested type is visited once per occurrence.
    /// The fold's traversal is stack-safe; the callback is responsible for
    /// its own stack use.
    #[implements("FR-262-AC-4")]
    pub(crate) fn fold<T>(&self, visit: impl FnMut(&ValueType, &[T]) -> T) -> T {
        fold_postorder(
            self,
            |value_type| match value_type {
                ValueType::Option(payload) => TypeChildren::One(Some(payload)),
                ValueType::Collection(collection) => TypeChildren::One(Some(collection.element())),
                ValueType::Map(map) => TypeChildren::One(Some(map.values())),
                _ => TypeChildren::Empty,
            },
            visit,
        )
    }
}

impl Value {
    /// Folds this value in depth-first postorder without native recursion.
    /// The callback receives the current value and the folded result of each
    /// immediate child. Children are visited in payload, declaration,
    /// position or retained-entry order as appropriate; absent option
    /// payloads and absent composite slots are omitted. Type metadata is not
    /// traversed. A shared payload is visited once per occurrence.
    /// The fold's traversal is stack-safe; the callback is responsible for
    /// its own stack use.
    #[implements("FR-262-AC-4")]
    pub(crate) fn fold<T>(&self, visit: impl FnMut(&Value, &[T]) -> T) -> T {
        fold_postorder(
            self,
            |value| match value {
                Value::Option(option) => ValueChildren::One(option.payload()),
                Value::Composite(composite) => ValueChildren::Fields(composite.slots().iter()),
                Value::Union(union) => ValueChildren::Values(union.payload().iter()),
                Value::Collection(collection) => {
                    ValueChildren::Values(collection.elements().iter())
                }
                Value::Map(map) => ValueChildren::MapEntries {
                    entries: map.entries().iter(),
                    value: None,
                },
                Value::Boolean(_)
                | Value::Integer(_)
                | Value::Rational(_)
                | Value::Decimal(_)
                | Value::Float(_)
                | Value::Quantity(_)
                | Value::Text(_)
                | Value::String(_)
                | Value::Bytes(_)
                | Value::JsonObject(_)
                | Value::ClockReference(_)
                | Value::Uuid(_)
                | Value::Timestamp(_)
                | Value::Enum(_)
                | Value::Population(_)
                | Value::Reference(_)
                | Value::UnavailableSequenceOccurrence => ValueChildren::Empty,
            },
            visit,
        )
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::ToString;
    use alloc::vec;
    use ix_trace_rs::trace;

    use super::*;
    use crate::collection::{CollectionKind, CollectionType, MapType};
    use crate::integer::Integer;
    use crate::node::NodeKey;
    use crate::{from_admitted_slots_fixture, OptionValue};

    const DEEP: usize = 100_000;

    fn on_small_stack(run: impl FnOnce() + Send + 'static) {
        std::thread::Builder::new()
            .stack_size(512 * 1024)
            .spawn(run)
            .expect("spawn small-stack fold thread")
            .join()
            .expect("fold completes without native recursion overflow");
    }

    #[trace("TC-964", "FR-262-AC-4")]
    #[test]
    fn a_deep_option_type_folds_on_a_small_stack() {
        on_small_stack(|| {
            let value_type = (0..DEEP).fold(ValueType::Boolean, |inner, _| {
                ValueType::option_fixture(inner)
            });
            let count = value_type
                .fold(|_, children: &[usize]| 1 + children.iter().copied().sum::<usize>());
            assert_eq!(count, DEEP + 1);
        });
    }

    #[trace("TC-964", "FR-262-AC-4")]
    #[test]
    fn a_deep_option_value_folds_on_a_small_stack() {
        on_small_stack(|| {
            let mut value = Value::Integer(Integer::one());
            let mut value_type = ValueType::Integer;
            for _ in 0..DEEP {
                value = OptionValue::from_admitted(value_type.clone(), Some(value));
                value_type = ValueType::option_fixture(value_type);
            }
            let count =
                value.fold(|_, children: &[usize]| 1 + children.iter().copied().sum::<usize>());
            assert_eq!(count, DEEP + 1);
        });
    }

    #[trace("TC-964", "FR-262-AC-4")]
    #[test]
    fn folds_preserve_immediate_child_order_and_shared_occurrences() {
        let node = NodeKey::fixture(3);
        let shared = Value::Integer(Integer::one());
        let option = OptionValue::from_admitted(ValueType::Integer, Some(shared.clone()));
        let composite = from_admitted_slots_fixture(
            node.clone(),
            vec![
                FieldValue::Present(shared.clone()),
                FieldValue::Absent,
                FieldValue::Null,
                FieldValue::Present(option),
            ]
            .into_boxed_slice(),
        );
        let map_type = MapType::new(ValueType::String, ValueType::Integer, None)
            .expect("String is a leaf map key");
        let map = crate::collection::from_admitted_map(
            map_type,
            vec![
                (Value::String("a".into()), shared.clone()),
                (
                    Value::String("b".into()),
                    Value::Integer(Integer::from(2_i64)),
                ),
            ],
            &crate::Bounds::new(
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
            ),
            &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
        )
        .expect("distinct keys");
        let collection_type = CollectionType::new(
            CollectionKind::Sequence,
            ValueType::Composite(node.clone()),
            None,
        );
        let collection = crate::collection::from_admitted(collection_type, vec![composite, map]);

        let order = collection.fold(|value, children: &[alloc::string::String]| match value {
            Value::Integer(integer) => format!("int({integer})"),
            Value::String(text) => format!("string({text})"),
            Value::Option(_) => format!("option({})", children.join(",")),
            Value::Composite(_) => format!("composite({})", children.join(",")),
            Value::Map(_) => format!("map({})", children.join(",")),
            Value::Collection(_) => format!("collection({})", children.join(",")),
            other => format!("other({other:?})"),
        });
        assert_eq!(
            order,
            "collection(composite(int(1),option(int(1))),map(string(a),int(1),string(b),int(2)))"
        );
    }

    #[trace("TC-964", "FR-262-AC-4")]
    #[test]
    fn folds_visit_union_order_and_each_shared_arc_occurrence() {
        let node = NodeKey::fixture(4);
        let shared = from_admitted_slots_fixture(
            node.clone(),
            vec![FieldValue::Present(Value::Integer(Integer::one()))].into_boxed_slice(),
        );
        let pair = from_admitted_slots_fixture(
            NodeKey::fixture(5),
            vec![
                FieldValue::Present(shared.clone()),
                FieldValue::Present(shared.clone()),
            ]
            .into_boxed_slice(),
        );
        let union = crate::UnionValue::from_admitted(
            crate::UnionMember::from_admitted(NodeKey::fixture(6), "Pair")
                .expect("nonempty union member"),
            vec![
                Value::Integer(Integer::from(1_i64)),
                Value::Integer(Integer::from(2_i64)),
            ],
        );
        let collection = crate::collection::from_admitted(
            CollectionType::new(CollectionKind::Sequence, ValueType::Integer, None),
            vec![OptionValue::none(ValueType::Integer), union, pair],
        );

        let summary = collection.fold(|value, children: &[alloc::string::String]| match value {
            Value::Integer(integer) => integer.to_string(),
            Value::Option(_) => "none".into(),
            Value::Union(_) => format!("union({})", children.join(",")),
            Value::Composite(_) => format!("composite({})", children.join(",")),
            Value::Collection(_) => format!("collection({})", children.join(",")),
            Value::String(text) => alloc::string::String::from(text.as_str()),
            other => format!("other({other:?})"),
        });
        assert_eq!(
            summary,
            "collection(none,union(1,2),composite(composite(1),composite(1)))"
        );
    }

    #[trace("TC-964", "FR-262-AC-4")]
    #[test]
    fn value_type_fold_keeps_map_key_as_current_node_metadata() {
        let values = ValueType::collection_fixture(CollectionType::new(
            CollectionKind::Sequence,
            ValueType::option_fixture(ValueType::Boolean),
            None,
        ));
        let map = ValueType::map_fixture(
            MapType::new(ValueType::String, values, None).expect("String is a leaf map key"),
        );
        let mut variants = Vec::new();
        let count = map.fold(|value_type, children: &[usize]| {
            if let ValueType::Map(map) = value_type {
                assert_eq!(map.key(), &ValueType::String);
            }
            variants.push(match value_type {
                ValueType::Boolean => "Boolean",
                ValueType::Option(_) => "Option",
                ValueType::Collection(_) => "Collection",
                ValueType::Map(_) => "Map",
                _ => "other",
            });
            1 + children.iter().copied().sum::<usize>()
        });
        assert_eq!(count, 4);
        assert_eq!(variants, ["Boolean", "Option", "Collection", "Map"]);
    }
}
