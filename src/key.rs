// SPDX-License-Identifier: AGPL-3.0-or-later
//! The type-owned total canonical key.
//!
//! Keys provide canonical ordering for values whose relation supports one;
//! they are not an ordering operator. A key exists only when equal values
//! under that relation share a key. Comparison is iterative, so value depth
//! never reaches the host stack. This API is for canonical collection order,
//! not a general-purpose map-key encoding.
//!
//! Two composites of different declarations are unequal under the equality
//! plan, so their keys differ: they order by the ascending bytes of the two
//! 32-byte declaration keys, before any slot. The order is total and has no
//! relation to ancestry, declaration names or slot contents. Two composites of
//! one declaration continue by slots in declaration order.
//!
//! Float equality is IEEE `numericEqual`, so NaN is unequal to itself and
//! ordinary float values have no key. Collection membership has a separate
//! bit-identity relation. Its float leaves are ordered by IEEE `totalOrder`,
//! which gives each distinct bit pattern a distinct position for set, bag and
//! ordered-set canonicalization. That membership key does not define ordinary
//! float equality or a map key.
//!
//! `Value::Enum` is [`crate::value::EnumMember`] here -- a bare
//! [`crate::identity::VariantId`] paired with its zero-based canonical rank --
//! not a declaration-aware value carrying a live position/case lookup.
//! QSpec-FR-144's enumeration key row (QSpec-FR-144-AC-9) fixes canonical order as
//! declaration position for an `ordered enum` and case-identifier byte order
//! otherwise; because `EnumMember::rank` is already that canonical-list index
//! (the shape that admitted it fixed it there,
//! `crate::value::EnumShape::rank`), comparing two same-enum members' ranks
//! numerically reproduces QSpec-FR-144's order for *both* cases at once, with no
//! declaration lookup and no case-name string needed here.

use alloc::vec::Vec;
use core::cmp::Ordering;
use ix_trace_rs::implements;

use crate::value::{FieldValue, Value};
use crate::value_traversal::{permitting, Traversal, Worklist};
use crate::OperationError;

#[derive(Clone, Copy)]
enum KeyRelation {
    Equality,
    Membership,
}

enum Task<'a> {
    Values(&'a Value, &'a Value, KeyRelation),
    Children(Children<'a>),
    Sort(Sort<'a>),
    LeftSorted(&'a [(Value, Value)], KeyRelation),
    RightSorted(Worklist<&'a (Value, Value)>, KeyRelation),
}

enum Children<'a> {
    Values(&'a [Value], &'a [Value], usize, KeyRelation, bool),
    Slots(&'a [FieldValue], &'a [FieldValue], usize, KeyRelation),
    Map(
        Worklist<&'a (Value, Value)>,
        Worklist<&'a (Value, Value)>,
        usize,
        bool,
        KeyRelation,
    ),
}

struct Sort<'a> {
    source: Worklist<&'a (Value, Value)>,
    output: Worklist<&'a (Value, Value)>,
    width: usize,
    start: usize,
    left: usize,
    middle: usize,
    right: usize,
    end: usize,
    waiting: bool,
    steps: usize,
}

impl<'a> Sort<'a> {
    #[implements("FR-418-AC-2", "FR-418-AC-4")]
    fn new<E>(
        entries: &'a [(Value, Value)],
        traversal: &mut Traversal<'_, E>,
    ) -> Result<Self, OperationError<E>> {
        let mut source = Worklist::new();
        for (index, entry) in entries.iter().enumerate() {
            traversal.checkpoint(index)?;
            traversal.push_pending(&mut source, entry)?;
        }
        let output = Worklist::new();
        Ok(Self {
            source,
            output,
            width: 1,
            start: 0,
            left: 0,
            middle: 0,
            right: 0,
            end: 0,
            waiting: false,
            steps: 0,
        })
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4")]
    fn emit<E>(
        &mut self,
        source: usize,
        traversal: &mut Traversal<'_, E>,
    ) -> Result<(), OperationError<E>> {
        // The merge positions give the output offset without another cursor.
        // After the first pass both buffers already own all initialized slots.
        let target = self.left + (self.right - self.middle);
        let entry = self.source[source];
        if let Some(slot) = self.output.get_mut(target) {
            *slot = entry;
            Ok(())
        } else {
            traversal.push_pending(&mut self.output, entry)
        }
    }

    // Each merge comparison is an ordinary engine task. Nested map keys never
    // enter another native invocation of the engine.
    #[implements("FR-418-AC-1", "FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-5")]
    fn advance<E>(
        mut self,
        result: Option<Ordering>,
        tasks: &mut Worklist<Task<'a>>,
        sorted: &mut Option<Worklist<&'a (Value, Value)>>,
        traversal: &mut Traversal<'_, E>,
    ) -> Result<Option<Ordering>, OperationError<E>> {
        if self.waiting {
            let Some(order) = result else {
                *sorted = None;
                return Ok(None);
            };
            if order.is_le() {
                self.emit(self.left, traversal)?;
                self.left += 1;
            } else {
                self.emit(self.right, traversal)?;
                self.right += 1;
            }
            self.waiting = false;
        }
        loop {
            traversal.checkpoint(self.steps)?;
            self.steps = self.steps.saturating_add(1);
            if self.width >= self.source.len() {
                *sorted = Some(self.source);
                return Ok(Some(Ordering::Equal));
            }
            if self.left < self.middle && self.right < self.end {
                let (left, right) = (&self.source[self.left].0, &self.source[self.right].0);
                self.waiting = true;
                traversal.push_pending(tasks, Task::Sort(self))?;
                traversal
                    .push_pending(tasks, Task::Values(left, right, KeyRelation::Membership))?;
                return Ok(Some(Ordering::Equal));
            }
            if self.left < self.middle {
                self.emit(self.left, traversal)?;
                self.left += 1;
            } else if self.right < self.end {
                self.emit(self.right, traversal)?;
                self.right += 1;
            } else if self.start < self.source.len() {
                self.left = self.start;
                self.middle = self.start.saturating_add(self.width).min(self.source.len());
                self.right = self.middle;
                self.end = self
                    .middle
                    .saturating_add(self.width)
                    .min(self.source.len());
                self.start = self.end;
            } else {
                core::mem::swap(&mut self.source, &mut self.output);
                self.width = self.width.saturating_mul(2);
                self.start = 0;
                self.left = 0;
                self.middle = 0;
                self.right = 0;
                self.end = 0;
            }
        }
    }
}

/// Compare canonical value keys under ordinary equality. `None` means that
/// the pair has no key. Maps compare sorted keys before values; collection
/// membership uses Float bit identity while ordinary Float equality has no key.
#[implements("FR-410-AC-7", "FR-418-AC-1")]
pub(crate) fn compare_keys_fixture(left: &Value, right: &Value) -> Option<Ordering> {
    permitting(|traversal| {
        compare_keys_with_relation(left, right, KeyRelation::Equality, traversal)
    })
}

/// Compare admitted canonical value keys under the caller's value bounds.
/// An absent ordering denotes a pair that has no ordinary-equality key.
#[implements(
    "FR-410-AC-7",
    "FR-418-AC-1",
    "FR-418-AC-2",
    "FR-418-AC-5",
    "FR-418-AC-38"
)]
pub fn compare_keys_bounded(
    left: &Value,
    right: &Value,
    bounds: &crate::Bounds,
) -> Result<Option<Ordering>, crate::Stop> {
    crate::value_traversal::scalar(bounds, |traversal| {
        crate::operation_result::split((|| {
            for value in [left, right] {
                let count = value.occ_with_traversal(traversal)?;
                bounds.check_needed(
                    crate::LimitKind::ValueOccurrences,
                    count
                        .to_u64()
                        .map_or(crate::Needed::Unrepresentable, crate::Needed::Exact),
                )?;
            }
            left.retained_bytes_with_traversal(Some(bounds), traversal)?;
            right.retained_bytes_with_traversal(Some(bounds), traversal)?;
            Ok(compare_keys_with_relation(
                left,
                right,
                KeyRelation::Equality,
                traversal,
            )?)
        })())
    })
}

#[implements("FR-418-AC-1", "FR-418-AC-2")]
pub(crate) fn compare_membership_keys_with_traversal<E>(
    left: &Value,
    right: &Value,
    traversal: &mut Traversal<'_, E>,
) -> Result<Option<Ordering>, OperationError<E>> {
    compare_keys_with_relation(left, right, KeyRelation::Membership, traversal)
}

#[implements("FR-418-AC-1", "FR-418-AC-2", "FR-418-AC-5")]
fn compare_keys_with_relation<'a, E>(
    left: &'a Value,
    right: &'a Value,
    relation: KeyRelation,
    traversal: &mut Traversal<'_, E>,
) -> Result<Option<Ordering>, OperationError<E>> {
    #[cfg(test)]
    KEY_COMPARISONS.with(|count| {
        if let Some(previous) = count.get() {
            count.set(Some(previous + 1));
        }
    });
    let mut tasks = Worklist::new();
    traversal.push_pending(&mut tasks, Task::Values(left, right, relation))?;
    let mut result = Some(Ordering::Equal);
    let mut sorted = None;
    let mut visited = 0_usize;
    while !tasks.is_empty() {
        traversal.checkpoint(visited)?;
        visited = visited.saturating_add(1);
        let Some(task) = tasks.pop() else {
            break;
        };
        match task {
            Task::Values(left, right, relation) => {
                result = leaf(left, right, relation, &mut tasks, traversal)?
            }
            Task::Children(children) => {
                if result != Some(Ordering::Equal) {
                    continue;
                }
                result = children.advance(&mut tasks, traversal)?;
            }
            Task::Sort(sort) => {
                result = sort.advance(result, &mut tasks, &mut sorted, traversal)?
            }
            Task::LeftSorted(right, relation) => {
                if let Some(left) = sorted.take() {
                    traversal.push_pending(&mut tasks, Task::RightSorted(left, relation))?;
                    let sort = Sort::new(right, traversal)?;
                    traversal.push_pending(&mut tasks, Task::Sort(sort))?;
                }
            }
            Task::RightSorted(left, relation) => {
                if let Some(right) = sorted.take() {
                    result = Some(Ordering::Equal);
                    traversal.push_pending(
                        &mut tasks,
                        Task::Children(Children::Map(left, right, 0, false, relation)),
                    )?;
                }
            }
        }
    }
    Ok(result)
}

impl<'a> Children<'a> {
    #[implements("FR-418-AC-1", "FR-418-AC-2", "FR-418-AC-5")]
    fn advance<E>(
        self,
        tasks: &mut Worklist<Task<'a>>,
        traversal: &mut Traversal<'_, E>,
    ) -> Result<Option<Ordering>, OperationError<E>> {
        match self {
            Self::Values(left, right, at, relation, length) => {
                if let (Some(a), Some(b)) = (left.get(at), right.get(at)) {
                    traversal.push_pending(
                        tasks,
                        Task::Children(Self::Values(left, right, at + 1, relation, length)),
                    )?;
                    traversal.push_pending(tasks, Task::Values(a, b, relation))?;
                } else {
                    return Ok(Some(if length {
                        left.len().cmp(&right.len())
                    } else {
                        Ordering::Equal
                    }));
                }
            }
            Self::Slots(left, right, at, relation) => {
                let (Some(a), Some(b)) = (left.get(at), right.get(at)) else {
                    return Ok(Some(Ordering::Equal));
                };
                match (a, b) {
                    (FieldValue::Present(a), FieldValue::Present(b)) => {
                        traversal.push_pending(
                            tasks,
                            Task::Children(Self::Slots(left, right, at + 1, relation)),
                        )?;
                        traversal.push_pending(tasks, Task::Values(a, b, relation))?;
                    }
                    _ => {
                        let order = slot_rank(a).cmp(&slot_rank(b));
                        if order.is_ne() {
                            return Ok(Some(order));
                        }
                        traversal.push_pending(
                            tasks,
                            Task::Children(Self::Slots(left, right, at + 1, relation)),
                        )?;
                    }
                }
            }
            Self::Map(left, right, at, value, relation) => {
                let (Some(a), Some(b)) = (left.get(at), right.get(at)) else {
                    return Ok(Some(left.len().cmp(&right.len())));
                };
                let (a, b, next, key_relation) = if value {
                    (&a.1, &b.1, at + 1, relation)
                } else {
                    (&a.0, &b.0, at, KeyRelation::Membership)
                };
                traversal.push_pending(
                    tasks,
                    Task::Children(Self::Map(left, right, next, !value, relation)),
                )?;
                traversal.push_pending(tasks, Task::Values(a, b, key_relation))?;
            }
        }
        Ok(Some(Ordering::Equal))
    }
}

fn slot_rank(slot: &FieldValue) -> u8 {
    match slot {
        FieldValue::Absent => 0,
        FieldValue::Null => 1,
        FieldValue::Present(_) => 2,
    }
}

#[implements("FR-418-AC-1", "FR-418-AC-2")]
fn leaf<'a, E>(
    left: &'a Value,
    right: &'a Value,
    relation: KeyRelation,
    tasks: &mut Worklist<Task<'a>>,
    traversal: &mut Traversal<'_, E>,
) -> Result<Option<Ordering>, OperationError<E>> {
    let order = match (left, right) {
        (Value::Float(a), Value::Float(b))
            if matches!(relation, KeyRelation::Membership) && a.width() == b.width() =>
        {
            a.total_order_key().cmp(&b.total_order_key())
        }
        (Value::Boolean(a), Value::Boolean(b)) => a.cmp(b),
        (Value::Integer(a), Value::Integer(b)) => a.compare_with_traversal(b, traversal)?,
        (Value::Rational(a), Value::Rational(b)) => a.compare_with_traversal(b, traversal)?,
        (Value::Decimal(a), Value::Decimal(b)) => a.compare_with_traversal(b, traversal)?,
        (Value::Quantity(a), Value::Quantity(b)) => {
            if !a.unit().equal_with_traversal(b.unit(), traversal)? {
                return Ok(None);
            }
            a.magnitude()
                .compare_with_traversal(b.magnitude(), traversal)?
        }
        (Value::Text(a), Value::Text(b)) => {
            traversal.bytes(a.retained().as_bytes(), b.retained().as_bytes())?
        }
        (Value::String(a), Value::String(b)) => traversal.bytes(a.as_bytes(), b.as_bytes())?,
        (Value::Bytes(a), Value::Bytes(b)) => traversal.bytes(a, b)?,
        (Value::JsonObject(a), Value::JsonObject(b)) => {
            traversal.bytes(a.canonical_text().as_bytes(), b.canonical_text().as_bytes())?
        }
        // Hex digits preserve octet order, and hyphens occupy fixed positions.
        (Value::Uuid(a), Value::Uuid(b)) => traversal.bytes(&a.octets(), &b.octets())?,
        (Value::Timestamp(a), Value::Timestamp(b)) => a.compare_with_traversal(*b, traversal)?,
        (Value::Enum(a), Value::Enum(b)) => {
            let order = a.rank().cmp(&b.rank());
            if order.is_eq() && !a.variant().equal_with_traversal(b.variant(), traversal)? {
                return Ok(None);
            }
            order
        }
        (Value::Reference(a), Value::Reference(b)) => a.compare_with_traversal(b, traversal)?,
        (Value::ClockReference(a), Value::ClockReference(b)) => {
            traversal.bytes(a.text().as_bytes(), b.text().as_bytes())?
        }
        (Value::Option(a), Value::Option(b)) => match (a.payload(), b.payload()) {
            (Some(a), Some(b)) => {
                traversal.push_pending(tasks, Task::Values(a, b, relation))?;
                Ordering::Equal
            }
            (a, b) => a.is_some().cmp(&b.is_some()),
        },
        (Value::Composite(a), Value::Composite(b)) => {
            let order = a
                .declaration()
                .compare_with_traversal(b.declaration(), traversal)?;
            if order.is_ne() {
                order
            } else {
                if a.slots().len() != b.slots().len() {
                    return Ok(None);
                }
                traversal.push_pending(
                    tasks,
                    Task::Children(Children::Slots(a.slots(), b.slots(), 0, relation)),
                )?;
                Ordering::Equal
            }
        }
        (Value::Union(a), Value::Union(b)) => {
            if a.declaration()
                .compare_with_traversal(b.declaration(), traversal)?
                .is_ne()
            {
                return Ok(None);
            }
            let order = traversal.bytes(
                a.member().identifier().as_bytes(),
                b.member().identifier().as_bytes(),
            )?;
            let equal = a.variant().equal_with_traversal(b.variant(), traversal)?;
            if order.is_eq() {
                if !equal || a.payload().len() != b.payload().len() {
                    return Ok(None);
                }
                traversal.push_pending(
                    tasks,
                    Task::Children(Children::Values(
                        a.payload(),
                        b.payload(),
                        0,
                        relation,
                        false,
                    )),
                )?;
            } else if equal {
                return Ok(None);
            }
            order
        }
        (Value::Collection(a), Value::Collection(b)) => {
            let relation = if a.collection_type().kind() == crate::CollectionKind::Sequence {
                relation
            } else {
                KeyRelation::Membership
            };
            traversal.push_pending(
                tasks,
                Task::Children(Children::Values(
                    a.elements(),
                    b.elements(),
                    0,
                    relation,
                    true,
                )),
            )?;
            Ordering::Equal
        }
        (Value::Map(a), Value::Map(b)) => {
            traversal.push_pending(tasks, Task::LeftSorted(b.entries(), relation))?;
            let sort = Sort::new(a.entries(), traversal)?;
            traversal.push_pending(tasks, Task::Sort(sort))?;
            Ordering::Equal
        }
        _ => return Ok(None),
    };
    Ok(Some(order))
}

// Test-only observation of the actual key engine. It cannot affect admission,
// choose a relation or select the equality/matching algorithm.
#[cfg(test)]
std::thread_local! {
    static KEY_COMPARISONS: core::cell::Cell<Option<usize>> = const { core::cell::Cell::new(None) };
}

#[cfg(test)]
pub(crate) fn observe_key_comparisons<T>(operation: impl FnOnce() -> T) -> (T, usize) {
    struct Restore(Option<usize>);
    impl Drop for Restore {
        fn drop(&mut self) {
            KEY_COMPARISONS.with(|count| count.set(self.0));
        }
    }
    let restore = Restore(KEY_COMPARISONS.with(|count| count.replace(Some(0))));
    let result = operation();
    let comparisons = KEY_COMPARISONS.with(|count| count.get().expect("observation is active"));
    drop(restore);
    (result, comparisons)
}

#[cfg(test)]
mod tests {
    use alloc::borrow::ToOwned;

    use ix_trace_rs::trace;

    use super::*;
    use crate::collection::{from_admitted_map, MapType};
    use crate::integer::Integer;
    #[cfg(feature = "json-object")]
    use crate::JsonObject;

    /// two equal integers key-compare equal; unequal integers key
    /// in the same order as their value ordering.
    #[test]
    fn integer_keys_follow_value_ordering() {
        let one = Value::Integer(Integer::one());
        let two = Value::Integer(Integer::one().add(&Integer::one()));
        assert_eq!(compare_keys_fixture(&one, &one), Some(Ordering::Equal));
        assert_eq!(compare_keys_fixture(&one, &two), Some(Ordering::Less));
    }

    /// TC-958: maps receive canonical keys independent of retained entry order.
    #[trace("TC-958", "FR-410-AC-7")]
    #[test]
    fn map_keys_sort_entries_by_key_and_compare_values() {
        let map_type = MapType::new(
            crate::value::ValueType::String,
            crate::value::ValueType::Integer,
            None,
        )
        .expect("leaf key type");
        let map = |entries: &[(&str, i64)]| {
            from_admitted_map(
                map_type.clone(),
                entries
                    .iter()
                    .map(|(key, value)| {
                        (
                            Value::String((*key).to_owned().into()),
                            Value::Integer(Integer::from(*value)),
                        )
                    })
                    .collect(),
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
            .expect("unique map keys")
        };

        let first = map(&[("b", 2), ("a", 1)]);
        let reordered = map(&[("a", 1), ("b", 2)]);
        let changed = map(&[("a", 1), ("b", 3)]);
        assert_eq!(
            compare_keys_fixture(&first, &reordered),
            Some(Ordering::Equal)
        );
        assert_eq!(compare_keys_fixture(&first, &changed), Some(Ordering::Less));
        assert_eq!(
            compare_keys_fixture(&map(&[("a", 9)]), &map(&[("b", 0)])),
            Some(Ordering::Less)
        );
        assert_eq!(
            compare_keys_fixture(&map(&[("a", 1)]), &map(&[("a", 1), ("b", 0)])),
            Some(Ordering::Less)
        );
        let sequence = crate::collection::from_admitted(
            crate::collection::CollectionType::new(
                crate::collection::CollectionKind::Sequence,
                crate::value::ValueType::String,
                None,
            ),
            vec![Value::String("a".to_owned().into())],
        );
        assert_eq!(compare_keys_fixture(&first, &sequence), None);
    }

    /// TC-992: native String keys preserve exact UTF-8 scalar order and do
    /// not alias the key of the same bytes under profile-bounded Text.
    #[trace("TC-992", "FR-056-AC-23")]
    #[test]
    fn native_string_keys_preserve_scalar_sequence_identity() {
        let composed = Value::String("é".to_owned().into());
        let decomposed = Value::String("e\u{301}".to_owned().into());
        let decomposed_copy = Value::String("e\u{301}".to_owned().into());

        assert_eq!(
            compare_keys_fixture(&decomposed, &decomposed_copy),
            Some(Ordering::Equal)
        );
        assert_eq!(
            compare_keys_fixture(&composed, &decomposed),
            Some(Ordering::Greater)
        );
        let uuid = Value::Uuid(
            crate::Uuid::from_canonical_text("00112233-4455-6677-8899-aabbccddeeff")
                .expect("canonical UUID"),
        );
        assert_eq!(compare_keys_fixture(&decomposed, &uuid), None);
    }

    /// FR-149-AC-24: native scalar keys use their canonical payload order.
    #[trace("FSpec-FR-149-AC-23", "FSpec-FR-149-AC-24")]
    #[test]
    #[cfg(feature = "json-object")]
    fn bytes_and_json_object_keys_follow_canonical_payload_order() {
        let empty_bytes = Value::Bytes(Vec::new().into());
        let one_zero = Value::Bytes(vec![0x00].into());
        let two_zeros = Value::Bytes(vec![0x00, 0x00].into());
        let ten = Value::Bytes(vec![0x10].into());
        let two_thousand = Value::Bytes(vec![0x20, 0x00].into());
        assert_eq!(
            compare_keys_fixture(&empty_bytes, &one_zero),
            Some(Ordering::Less)
        );
        assert_eq!(
            compare_keys_fixture(&one_zero, &two_zeros),
            Some(Ordering::Less)
        );
        assert_eq!(
            compare_keys_fixture(&ten, &two_thousand),
            Some(Ordering::Less)
        );

        let array = Value::JsonObject(
            JsonObject::from_json_text(
                "[]",
                &crate::Bounds::new(
                    crate::ValueLimits {
                        integer_bits: 8192,
                        decimal_digits: 4096,
                        scale_expansion: 4096,
                        text_input_bytes: 16384,
                        text_scalars: 8192,
                        normalized_scalars: 8192,
                        unit_edges: 1024,
                        value_occurrences: 8192,
                    },
                    crate::Cancel::new(),
                ),
                &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 24),
            )
            .unwrap(),
        );
        let object = Value::JsonObject(
            JsonObject::from_json_text(
                "{}",
                &crate::Bounds::new(
                    crate::ValueLimits {
                        integer_bits: 8192,
                        decimal_digits: 4096,
                        scale_expansion: 4096,
                        text_input_bytes: 16384,
                        text_scalars: 8192,
                        normalized_scalars: 8192,
                        unit_edges: 1024,
                        value_occurrences: 8192,
                    },
                    crate::Cancel::new(),
                ),
                &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 24),
            )
            .unwrap(),
        );
        let array_copy = Value::JsonObject(
            JsonObject::from_json_text(
                "[]",
                &crate::Bounds::new(
                    crate::ValueLimits {
                        integer_bits: 8192,
                        decimal_digits: 4096,
                        scale_expansion: 4096,
                        text_input_bytes: 16384,
                        text_scalars: 8192,
                        normalized_scalars: 8192,
                        unit_edges: 1024,
                        value_occurrences: 8192,
                    },
                    crate::Cancel::new(),
                ),
                &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 24),
            )
            .unwrap(),
        );
        assert_eq!(compare_keys_fixture(&array, &object), Some(Ordering::Less));
        assert_eq!(
            compare_keys_fixture(&array, &array_copy),
            Some(Ordering::Equal)
        );
        assert_eq!(compare_keys_fixture(&one_zero, &array), None);
    }

    /// comparing values of unrelated types (a checked program never
    /// produces this) returns `None`, not a panic.
    #[test]
    fn mismatched_leaf_types_return_none() {
        let boolean = Value::Boolean(true);
        let integer = Value::Integer(Integer::one());
        assert_eq!(compare_keys_fixture(&boolean, &integer), None);
    }

    /// TC-297 (FR-089-AC-6): a population pair has no key in the kernel.
    #[trace("TC-297", "FR-089-AC-6")]
    #[test]
    fn compare_keys_yields_no_key_for_a_population_pair() {
        use crate::identity::PopulationId;

        let left = Value::Population(PopulationId::fixture(1));
        let right = Value::Population(PopulationId::fixture(2));
        assert_eq!(compare_keys_fixture(&left, &right), None);
    }

    /// `compare_keys_fixture` returns no key for a same-type `Value::Float` pair: a
    /// float's ordering is the total-order membership key of
    /// `compare_membership_keys`, which collections use, not an ordinary key.
    #[test]
    fn float_pair_has_no_key() {
        use crate::ieee::IeeeValue;

        let left = Value::Float(IeeeValue::binary64(0x3ff0_0000_0000_0000));
        let right = Value::Float(IeeeValue::binary64(0x3ff0_0000_0000_0000));
        assert_eq!(compare_keys_fixture(&left, &right), None);
    }

    /// Two members of one shape order by their rank, whatever the order of
    /// their `VariantId` structural order.
    #[trace("TC-409", "FR-088-AC-11", "FR-389-AC-8")]
    #[test]
    fn compare_keys_orders_members_of_one_shape_by_rank() {
        use crate::identity::VariantId;
        use crate::value::EnumMember;

        fn variant(byte: u8) -> VariantId {
            VariantId::fixture(byte)
        }

        // Rank 0 has the larger structural case name.
        let first = Value::Enum(EnumMember::new(variant(9), 0));
        let second = Value::Enum(EnumMember::new(variant(1), 1));
        assert_eq!(compare_keys_fixture(&first, &second), Some(Ordering::Less));
        assert_eq!(
            compare_keys_fixture(&second, &first),
            Some(Ordering::Greater)
        );
        assert_eq!(compare_keys_fixture(&first, &first), Some(Ordering::Equal));
    }

    /// The kernel leaf carries no declaration to guard
    /// on, so two members of *different* enum declarations that happen to
    /// share a rank must still be told apart by `VariantId` -- they are not
    /// equal under `crate::equality`'s leaf match. Mutation proof: dropping
    /// the `left.variant() != right.variant()` guard back to a bare
    /// `left.rank().cmp(&right.rank())` makes this return
    /// `Some(Ordering::Equal)` instead of `None`.
    #[trace("TC-409", "FR-088-AC-11")]
    #[test]
    fn compare_keys_refuses_same_rank_different_declaration_members() {
        use crate::identity::VariantId;
        use crate::value::EnumMember;

        let left = Value::Enum(EnumMember::new(
            VariantId::new(crate::node::NodeKey::fixture(1), "Case").unwrap(),
            0,
        ));
        let right = Value::Enum(EnumMember::new(
            VariantId::new(crate::node::NodeKey::fixture(2), "Case").unwrap(),
            0,
        ));
        assert_eq!(compare_keys_fixture(&left, &right), None);
    }

    #[test]
    #[trace("FR-418-AC-1", "FR-418-AC-6")]
    fn bounded_key_membership_and_type_decisions_match_independent_examples() {
        let bounds = crate::Bounds::new(
            crate::ValueLimits {
                integer_bits: 128,
                decimal_digits: 64,
                scale_expansion: 64,
                text_input_bytes: 128,
                text_scalars: 128,
                normalized_scalars: 128,
                unit_edges: 16,
                value_occurrences: 32,
            },
            crate::Cancel::new(),
        );
        let owner = crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 20);
        let mut context = crate::value_traversal::Traversal::<core::convert::Infallible>::new();
        context.observe(bounds.cancel());
        let half = crate::Rational::new(Integer::from(1_i64), Integer::from(2_i64)).unwrap();
        let thirds = crate::Rational::new(Integer::from(2_i64), Integer::from(3_i64)).unwrap();
        for (left, right, order) in [
            (
                Value::Integer(Integer::from(-7_i64)),
                Value::Integer(Integer::from(2_i64)),
                Ordering::Less,
            ),
            (
                Value::Rational(half),
                Value::Rational(thirds),
                Ordering::Less,
            ),
            (
                Value::String("a".into()),
                Value::String("b".into()),
                Ordering::Less,
            ),
            (
                Value::Bytes(vec![0, 255].into()),
                Value::Bytes(vec![1].into()),
                Ordering::Less,
            ),
        ] {
            assert!(left.checked_retained_bytes(&bounds).is_ok());
            assert!(right.checked_retained_bytes(&bounds).is_ok());
            assert_eq!(
                compare_keys_with_relation(&left, &right, KeyRelation::Equality, &mut context)
                    .unwrap(),
                Some(order)
            );
            assert_eq!(compare_keys_bounded(&left, &right, &bounds), Ok(Some(order)));
            assert!(!crate::member_equal(&left, &right, &bounds)
                .completed()
                .unwrap());
        }
        let float = Value::Float(crate::ieee::IeeeValue::binary64(0));
        assert_eq!(compare_keys_bounded(&float, &float, &bounds), Ok(None));
        let narrow = crate::Bounds::new(
            crate::ValueLimits {
                integer_bits: 2,
                decimal_digits: 64,
                scale_expansion: 64,
                text_input_bytes: 128,
                text_scalars: 128,
                normalized_scalars: 128,
                unit_edges: 16,
                value_occurrences: 32,
            },
            crate::Cancel::new(),
        );
        let wide = Value::Integer(Integer::from(7_i64));
        assert_eq!(
            compare_keys_bounded(&wide, &wide, &narrow),
            Err(crate::Stop::ValueLimit {
                limit: crate::LimitKind::IntegerBits,
                bound: 2,
                needed: crate::Needed::Exact(3),
            })
        );
        let a = crate::NodeKey::fixture(1);
        let b = crate::NodeKey::fixture(2);
        assert_ne!(
            a.compare_with_traversal(&b, &mut context).unwrap(),
            Ordering::Equal
        );
        assert_eq!(
            a.compare_with_traversal(&a, &mut context).unwrap(),
            Ordering::Equal
        );
        let unit = crate::UnitId::declared(a.clone());
        let other_unit = crate::UnitId::declared(b);
        assert!(!unit
            .equal_with_traversal(&other_unit, &mut context)
            .unwrap());
        assert!(unit
            .equal_with_traversal(&crate::UnitId::declared(a), &mut context)
            .unwrap());

        let ty = crate::MapType::new(
            crate::ValueType::String,
            crate::ValueType::option_fixture(crate::ValueType::Integer),
            None,
        )
        .unwrap();
        let map = |value| {
            crate::from_admitted_map(
                ty.clone(),
                vec![(
                    Value::String("key".into()),
                    crate::OptionValue::present(
                        crate::ValueType::Integer,
                        Value::Integer(Integer::from(value)),
                    )
                    .unwrap(),
                )],
                &bounds,
                &owner,
            )
            .unwrap()
        };
        let first = map(1_i64);
        let equal = map(1);
        let changed = map(2);
        let declared = crate::ValueType::map_fixture(ty);
        assert!(declared
            .admits_with_traversal(&first, &mut context)
            .unwrap());
        assert_eq!(
            compare_keys_with_relation(&first, &equal, KeyRelation::Equality, &mut context)
                .unwrap(),
            Some(Ordering::Equal)
        );
        assert_eq!(
            compare_keys_with_relation(&first, &changed, KeyRelation::Equality, &mut context)
                .unwrap(),
            Some(Ordering::Less)
        );
        assert_eq!(
            crate::planned_equality(&first, &equal, &bounds),
            crate::Outcome::Completed(true)
        );
        assert_eq!(
            crate::planned_equality(&first, &changed, &bounds),
            crate::Outcome::Completed(false)
        );
        drop((first, equal, changed));
        assert_eq!(owner.live(), 0);
    }
}
