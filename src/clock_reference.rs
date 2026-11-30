// SPDX-License-Identifier: AGPL-3.0-or-later
//! Clock-place references: a `Reference<Clock>` value.
//!
//! A clock-place reference retains its universe and canonical `place/v2`
//! place id text. Its key identity is the text alone; the kernel never
//! resolves it. The constructor
//! checks the five model-free encoding rules of FR-415 Behavior 3 and nothing
//! else: the declared model owns every other rule of FSL FR-230 "Place
//! identity".

use alloc::string::String;
use core::cmp::Ordering;
use core::hash::{Hash, Hasher};
use ix_trace_rs::implements;

use crate::identity::UniverseId;

/// A clock-place reference: the outer universe and the canonical `place/v2`
/// place id text of the clock place it names.
///
/// Rust equality, hashing and ordering use the place-id text octets alone;
/// the universe remains available as payload. The order is the canonical key
/// order of FR-415 Behavior 6. The
/// language defines no ordering operator over place ids; the order serves
/// canonical collection order and state keys only.
#[derive(Clone, Debug)]
pub struct ClockPlaceReference {
    universe: UniverseId,
    text: String,
}

impl PartialEq for ClockPlaceReference {
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text
    }
}

impl Eq for ClockPlaceReference {}

impl Hash for ClockPlaceReference {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.text.hash(state);
    }
}

impl PartialOrd for ClockPlaceReference {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for ClockPlaceReference {
    fn cmp(&self, other: &Self) -> Ordering {
        self.text.cmp(&other.text)
    }
}

impl ClockPlaceReference {
    /// The universe that owns the named clock place.
    pub fn universe(&self) -> &UniverseId {
        &self.universe
    }

    /// The place id text, byte for byte as supplied to `Self::new`.
    pub fn text(&self) -> &str {
        &self.text
    }

    #[implements("FR-379-AC-8")]
    pub(crate) fn retained_bytes(&self) -> usize {
        self.universe
            .retained_bytes()
            .saturating_add(self.text.capacity())
    }
}

#[cfg(feature = "json-object")]
impl ClockPlaceReference {
    /// Build the reference `(universe, text)` when `text` meets the five
    /// encoding rules of FR-415 Behavior 3 (a subset of the model-free rules
    /// of FSL FR-230 "Canonical text grammar"). The text is retained
    /// unchanged.
    ///
    /// # Errors
    ///
    /// `ConstructionRefusal { component: Component::Value, cause:
    /// ConstructionCause::PlaceIdNoncanonical }` for any other text.
    pub fn new(universe: UniverseId, text: &str) -> Result<Self, crate::ConstructionRefusal> {
        if is_canonical_place_id(text) {
            Ok(Self {
                universe,
                text: String::from(text),
            })
        } else {
            Err(crate::ConstructionRefusal {
                component: crate::Component::Value,
                cause: crate::ConstructionCause::PlaceIdNoncanonical,
            })
        }
    }
}

/// The five rules of FR-415 Behavior 3, in order.
#[cfg(feature = "json-object")]
fn is_canonical_place_id(text: &str) -> bool {
    use alloc::string::ToString;
    use alloc::vec::Vec;
    use serde_json::Value as Json;

    // Rule 1: `place/v2/` then exactly five nonempty `/`-separated components.
    let Some(rest) = text.strip_prefix("place/v2/") else {
        return false;
    };
    let components: Vec<&str> = rest.split('/').collect();
    let Ok([p, k, s, t, j]) = <[&str; 5]>::try_from(components) else {
        return false;
    };
    // Rules 2 and 3 per component, yielding the JSON that rules 4 and 5 read.
    let (Some(p), Some(k), Some(s), Some(t), Some(j)) = (
        decode_component(p),
        decode_component(k),
        decode_component(s),
        decode_component(t),
        decode_component(j),
    ) else {
        return false;
    };

    // Rule 4: `K` is a nonempty string; `P`, `S`, `T`, `J` are arrays; `T` is
    // not empty.
    let (Json::String(key), Json::Array(_), Json::Array(_), Json::Array(t), Json::Array(j)) =
        (k, p, s, t, j)
    else {
        return false;
    };
    if key.is_empty() || t.is_empty() {
        return false;
    }

    // Rule 5: `J` holds one `["slot", pathPosition, index]` per `collection`
    // entry of `T`, in order, with `pathPosition` the entry's position in `T`.
    let collections = t.iter().enumerate().filter(|(_, entry)| {
        entry
            .as_array()
            .and_then(|entry| entry.first())
            .and_then(Json::as_str)
            == Some("collection")
    });
    let mut slots = j.iter();
    for (position, _) in collections {
        let Some(slot) = slots.next() else {
            return false;
        };
        let Some([Json::String(tag), Json::String(path), Json::String(index)]) =
            slot.as_array().map(Vec::as_slice)
        else {
            return false;
        };
        if tag != "slot"
            || !is_decimal_spelling(path)
            || !is_decimal_spelling(index)
            || *path != position.to_string()
        {
            return false;
        }
    }
    slots.next().is_none()
}

/// Rules 2 and 3 for one component: lowercase even-length hexadecimal whose
/// octets are UTF-8 and one JSON value that is its own JCS serialization.
#[cfg(feature = "json-object")]
fn decode_component(component: &str) -> Option<serde_json::Value> {
    let digits = component.as_bytes();
    if digits.is_empty() || !digits.len().is_multiple_of(2) {
        return None;
    }
    let mut octets = alloc::vec::Vec::with_capacity(digits.len() / 2);
    for [high, low] in digits.as_chunks::<2>().0 {
        octets.push((hex_value(*high)? << 4) | hex_value(*low)?);
    }
    let json_text = String::from_utf8(octets).ok()?;
    let canonical = crate::JsonObject::from_json_text(&json_text).ok()?;
    if canonical.canonical_text() != json_text {
        return None;
    }
    serde_json::from_str(&json_text).ok()
}

/// A lowercase hexadecimal digit's value.
#[cfg(feature = "json-object")]
fn hex_value(digit: u8) -> Option<u8> {
    match digit {
        b'0'..=b'9' => Some(digit - b'0'),
        b'a'..=b'f' => Some(digit - b'a' + 10),
        _ => None,
    }
}

/// Whether `text` matches `0 | [1-9][0-9]*`.
#[cfg(feature = "json-object")]
fn is_decimal_spelling(text: &str) -> bool {
    text == "0"
        || text
            .strip_prefix(|first: char| first.is_ascii_digit() && first != '0')
            .is_some_and(|tail| tail.bytes().all(|byte| byte.is_ascii_digit()))
}

#[cfg(all(test, feature = "json-object"))]
mod tests {
    use alloc::format;
    use alloc::string::String;
    use alloc::vec;
    use core::cmp::Ordering;

    use ix_trace_rs::trace;

    use super::ClockPlaceReference;
    use crate::{
        compare_keys, form, from_admitted, from_admitted_map, plan_equality, planned_equality,
        CardinalityBound, CheckedInvariantCause, CollectionKind, CollectionType, Component,
        ConstructionCause, ConstructionRefusal, EffectiveId, Integer, JsonObject, MapType, Meter,
        ObjectId, ObjectReference, Outcome, Refusal, ScalarLimits, UniverseId, Value, ValueType,
    };

    const P: &str = r#"["source","a","i","ix://i/calls"]"#;
    const S: &str = r#"["source","a","i","ix://i/C"]"#;
    const T: &str = r#"[["field",["source","a","i","ix://i/C"],"ix://i/C/x",["clock"]]]"#;
    const TQ: &str = r#"[["field",["source","a","i","ix://i/C"],"ix://i/C/q",["collection","sequence","0",null,["clock"]]],["collection","sequence","0",null,["clock"]]]"#;
    /// The complete literal of FSL FR-230-AC-43.
    const A: &str = "place/v2/5b22736f75726365222c2261222c2269222c2269783a2f2f692f63616c6c73225d/22632f6422/5b22736f75726365222c2261222c2269222c2269783a2f2f692f43225d/5b5b226669656c64222c5b22736f75726365222c2261222c2269222c2269783a2f2f692f43225d2c2269783a2f2f692f432f78222c5b22636c6f636b225d5d5d/5b5d";

    fn hex(json: &str) -> String {
        json.bytes().map(|byte| format!("{byte:02x}")).collect()
    }

    /// `A` with the given JSON texts for its five components.
    fn place(p: &str, k: &str, s: &str, t: &str, j: &str) -> String {
        format!(
            "place/v2/{}/{}/{}/{}/{}",
            hex(p),
            hex(k),
            hex(s),
            hex(t),
            hex(j)
        )
    }

    fn a_with(k: &str) -> String {
        place(P, k, S, T, "[]")
    }

    fn u1() -> UniverseId {
        UniverseId::fixture(1)
    }

    fn u2() -> UniverseId {
        UniverseId::fixture(2)
    }

    fn make(universe: UniverseId, text: &str) -> ClockPlaceReference {
        ClockPlaceReference::new(universe, text).expect("a canonical place id")
    }

    fn val(universe: UniverseId, text: &str) -> Value {
        Value::ClockReference(make(universe, text))
    }

    fn refusal(text: &str) -> Result<ClockPlaceReference, ConstructionRefusal> {
        ClockPlaceReference::new(u1(), text)
    }

    fn limits() -> ScalarLimits {
        ScalarLimits {
            integer_bits: u64::MAX,
            decimal_digits: u64::MAX,
            scale_expansion: u64::MAX,
            text_input_bytes: u64::MAX,
            text_scalars: u64::MAX,
            normalized_scalars: u64::MAX,
            unit_edges: u64::MAX,
            value_occurrences: u64::MAX,
            work_units: u64::MAX,
            result_units: u64::MAX,
        }
    }

    fn text_type() -> crate::TextType {
        crate::TextType::new(0, 400, crate::TextProfile::UnicodeScalars).expect("bounds")
    }

    /// A Text value holding `A`.
    fn text_value() -> Value {
        let payload = crate::TextPayload::from_utf8(A.as_bytes()).expect("UTF-8");
        Value::Text(
            crate::admit_text(&payload, &text_type(), &mut Meter::new(limits()))
                .completed()
                .expect("admitted text"),
        )
    }

    fn noncanonical() -> ConstructionRefusal {
        ConstructionRefusal {
            component: Component::Value,
            cause: ConstructionCause::PlaceIdNoncanonical,
        }
    }

    fn equal(left: &Value, right: &Value) -> Outcome<bool> {
        planned_equality(left, right, &mut Meter::new(limits()))
    }

    /// The fixture text is the FSL FR-230-AC-43 literal.
    #[test]
    fn the_fixture_builder_reproduces_the_fsl_literal() {
        assert_eq!(a_with(r#""c/d""#), A);
        assert_eq!(A.len(), 279);
    }

    /// Trace: FR-415-AC-1, TC-963
    #[test]
    fn only_the_clock_reference_type_admits_a_clock_reference() {
        let clock = val(u1(), A);
        let object_type = EffectiveId::fixture(6);
        assert!(ValueType::ClockReference.admits(&clock));
        for other in [
            ValueType::Reference(object_type.clone()),
            ValueType::String,
            ValueType::Bytes,
            ValueType::JsonObject,
            ValueType::Text(text_type()),
        ] {
            assert!(!other.admits(&clock));
        }
        let object = Value::Reference(ObjectReference::new(
            u1(),
            object_type,
            ObjectId::new(A).unwrap(),
        ));
        let json = JsonObject::from_json_text(&format!("{:?}", A)).unwrap();
        for other in [
            object,
            text_value(),
            Value::String(String::from(A)),
            Value::Bytes(A.as_bytes().to_vec()),
            Value::JsonObject(json),
        ] {
            assert!(!ValueType::ClockReference.admits(&other));
        }
        assert_eq!(ValueType::ClockReference, ValueType::ClockReference);
        assert_ne!(ValueType::ClockReference, ValueType::JsonObject);
    }

    /// Trace: FR-415-AC-1, TC-963
    #[test]
    fn wrapper_types_and_a_clock_keyed_map_admit_clock_references() {
        let clock = val(u1(), A);
        let option =
            crate::OptionValue::from_admitted(ValueType::ClockReference, Some(clock.clone()));
        assert!(
            ValueType::Option(alloc::sync::Arc::new(ValueType::ClockReference)).admits(&option)
        );

        let sequence_type = CollectionType::new(
            CollectionKind::Sequence,
            ValueType::ClockReference,
            Some(CardinalityBound::new(0, 3).unwrap()),
        );
        let sequence = from_admitted(sequence_type.clone(), vec![clock.clone()]);
        assert!(ValueType::collection(sequence_type).admits(&sequence));

        let values_type = MapType::new(ValueType::String, ValueType::ClockReference, None).unwrap();
        let by_string = from_admitted_map(
            values_type.clone(),
            vec![(Value::String("k".into()), clock)],
        )
        .unwrap();
        assert!(ValueType::map(values_type).admits(&by_string));

        let map_type = MapType::new(ValueType::ClockReference, ValueType::Integer, None)
            .expect("a clock reference is a leaf key type");
        let entry = |k: &str, n: i64| (val(u1(), &a_with(k)), Value::Integer(Integer::from(n)));
        let map = from_admitted_map(
            map_type.clone(),
            vec![entry(r#""c/e""#, 1), entry(r#""c/d""#, 2)],
        )
        .unwrap();
        assert!(ValueType::map(map_type).admits(&map));
        let Value::Map(map) = map else {
            panic!("a map value");
        };
        let keys: alloc::vec::Vec<&str> = map
            .entries()
            .iter()
            .map(|(key, _)| match key {
                Value::ClockReference(key) => key.text(),
                _ => panic!("a clock-reference key"),
            })
            .collect();
        assert_eq!(keys, [a_with(r#""c/e""#), a_with(r#""c/d""#)]);
        assert_eq!(
            compare_keys(&map.entries()[1].0, &map.entries()[0].0),
            Some(Ordering::Less)
        );
    }

    /// Trace: FR-415-AC-2, TC-963
    #[test]
    fn the_canonical_texts_construct() {
        assert!(refusal(A).is_ok());
        let slot = place(P, r#""c/d""#, S, TQ, r#"[["slot","1","7"]]"#);
        assert!(refusal(&slot).is_ok());
    }

    /// Trace: FR-415-AC-2, TC-963
    #[test]
    fn rule_1_refuses_a_text_that_is_not_place_v2_and_five_nonempty_components() {
        let v1 = A.replacen("place/v2/", "place/v1/", 1);
        let components: alloc::vec::Vec<&str> = A.split('/').collect();
        let four = components[..components.len() - 1].join("/");
        let trailing = format!("{A}/");
        let empty_third = components
            .iter()
            .enumerate()
            .map(|(i, c)| if i == 4 { "" } else { c })
            .collect::<alloc::vec::Vec<_>>()
            .join("/");
        for text in [v1, four, trailing, empty_third, String::new()] {
            assert_eq!(refusal(&text), Err(noncanonical()), "{text}");
        }
    }

    /// Trace: FR-415-AC-2, TC-963
    #[test]
    fn rule_2_refuses_odd_length_and_non_lowercase_hex_components() {
        let components: alloc::vec::Vec<&str> = A.split('/').collect();
        let with_third = |third: String| {
            let mut parts: alloc::vec::Vec<String> =
                components.iter().map(|c| String::from(*c)).collect();
            parts[4] = third;
            parts.join("/")
        };
        let shortened = with_third(components[4][..components[4].len() - 1].into());
        let non_hex = with_third(components[4].replacen('5', "g", 1));
        for text in [shortened, non_hex] {
            assert_eq!(refusal(&text), Err(noncanonical()), "{text}");
        }
        let uppercase = A.replacen('b', "B", 1);
        assert_eq!(refusal(&uppercase), Err(noncanonical()));
    }

    /// Trace: FR-415-AC-2, TC-963
    #[test]
    fn rule_3_refuses_non_utf8_and_non_jcs_json_components() {
        let components: alloc::vec::Vec<&str> = A.split('/').collect();
        let mut non_utf8 = components.clone();
        non_utf8[3] = "ff";
        let mut spaced = components.clone();
        let spaced_j = hex("[ ]");
        spaced[6] = &spaced_j;
        let unsorted = place(P, r#""c/d""#, S, r#"[{"b":1,"a":1}]"#, "[]");
        for text in [non_utf8.join("/"), spaced.join("/"), unsorted] {
            assert_eq!(refusal(&text), Err(noncanonical()), "{text}");
        }
    }

    /// Trace: FR-415-AC-2, TC-963
    #[test]
    fn rule_4_refuses_a_wrong_json_kind_per_component() {
        for text in [
            a_with(r#""""#),
            a_with("1"),
            place(P, r#""c/d""#, S, "[]", "[]"),
            place(r#""x""#, r#""c/d""#, S, T, "[]"),
            place(P, r#""c/d""#, r#"{}"#, T, "[]"),
            place(P, r#""c/d""#, S, T, "{}"),
        ] {
            assert_eq!(refusal(&text), Err(noncanonical()), "{text}");
        }
    }

    /// Trace: FR-415-AC-2, TC-963
    #[test]
    fn rule_5_refuses_a_slot_list_that_does_not_match_the_collection_entries() {
        let key = r#""c/d""#;
        for (t, j) in [
            (T, r#"[["slot","0","0"]]"#),
            (T, r#"[["slot","01","0"]]"#),
            (TQ, "[]"),
            (TQ, r#"[["slot","0","7"]]"#),
            (TQ, r#"[["slot","1"]]"#),
            (TQ, r#"[["slots","1","7"]]"#),
            (TQ, r#"[["slot","1","07"]]"#),
            (TQ, r#"[["slot","1","7"],["slot","1","7"]]"#),
            (TQ, r#"[["slot","1",7]]"#),
        ] {
            assert_eq!(
                refusal(&place(P, key, S, t, j)),
                Err(noncanonical()),
                "{t} {j}"
            );
        }
    }

    /// Trace: FR-415-AC-3, TC-963
    #[test]
    fn a_value_round_trips_through_its_outputs() {
        let slot = place(P, r#""c/d""#, S, TQ, r#"[["slot","1","7"]]"#);
        for text in [A, slot.as_str()] {
            let original = make(u1(), text);
            assert_eq!(original.text(), text);
            assert_eq!(original.universe(), &u1());
            let again = make(original.universe().clone(), original.text());
            assert_eq!(again, original);
            let (left, right) = (
                Value::ClockReference(original),
                Value::ClockReference(again),
            );
            assert_eq!(equal(&left, &right), Outcome::Completed(true));
            assert_eq!(compare_keys(&left, &right), Some(Ordering::Equal));
        }
    }

    #[trace("FR-415-AC-4")]
    #[test]
    fn equality_is_by_place_text_including_across_universes() {
        let boolean_plan = plan_equality(&Value::Boolean(true), &Value::Boolean(true));
        let base = val(u1(), A);
        let other_member = A.replacen(&hex(r#"ix://i/C/x"#), &hex(r#"ix://i/C/y"#), 1);
        assert_ne!(other_member, A);
        let other_population = place(
            r#"["source","a","i","ix://i/other"]"#,
            r#""c/d""#,
            S,
            T,
            "[]",
        );
        assert_eq!(equal(&base, &val(u1(), A)), Outcome::Completed(true));
        for text in [a_with(r#""c/e""#), other_member, other_population] {
            let other = val(u1(), &text);
            assert_eq!(equal(&base, &other), Outcome::Completed(false));
            assert_eq!(plan_equality(&base, &other), boolean_plan);
        }
        assert_eq!(plan_equality(&base, &base), boolean_plan);
        let elsewhere = val(u2(), &a_with(r#""c/e""#));
        assert_eq!(equal(&base, &elsewhere), Outcome::Completed(false));
        assert_eq!(plan_equality(&base, &elsewhere), boolean_plan);

        let same_text_elsewhere = val(u2(), A);
        assert_eq!(plan_equality(&base, &same_text_elsewhere), boolean_plan);
        assert_eq!(equal(&base, &same_text_elsewhere), Outcome::Completed(true));
    }

    #[trace("FR-415-AC-4", "FR-415-AC-5")]
    #[test]
    fn cross_universe_clock_identity_is_preserved_when_nested_and_in_sets() {
        let left = val(u1(), A);
        let right = val(u2(), A);
        let different = val(u2(), &a_with(r#""c/e""#));

        let left_option =
            crate::OptionValue::from_admitted(ValueType::ClockReference, Some(left.clone()));
        let right_option =
            crate::OptionValue::from_admitted(ValueType::ClockReference, Some(right.clone()));
        let different_option =
            crate::OptionValue::from_admitted(ValueType::ClockReference, Some(different.clone()));
        assert_eq!(equal(&left_option, &right_option), Outcome::Completed(true));
        assert_eq!(
            equal(&left_option, &different_option),
            Outcome::Completed(false)
        );

        let sequence_type =
            CollectionType::new(CollectionKind::Sequence, ValueType::ClockReference, None);
        let nested_left = from_admitted(sequence_type.clone(), vec![left.clone()]);
        let nested_right = from_admitted(sequence_type, vec![right.clone()]);
        let nested_different = from_admitted(
            CollectionType::new(CollectionKind::Sequence, ValueType::ClockReference, None),
            vec![different.clone()],
        );
        assert_eq!(equal(&nested_left, &nested_right), Outcome::Completed(true));
        assert_eq!(
            equal(&nested_left, &nested_different),
            Outcome::Completed(false)
        );

        let map_value_type = MapType::new(ValueType::String, ValueType::ClockReference, None)
            .expect("clock references are map values");
        let map_with_value = |value| {
            from_admitted_map(
                map_value_type.clone(),
                vec![(Value::String(String::from("ref")), value)],
            )
            .unwrap()
        };
        assert_eq!(
            equal(
                &map_with_value(left.clone()),
                &map_with_value(right.clone())
            ),
            Outcome::Completed(true)
        );
        assert_eq!(
            equal(&map_with_value(left.clone()), &map_with_value(different)),
            Outcome::Completed(false)
        );

        let set_type = CollectionType::new(CollectionKind::Set, ValueType::ClockReference, None);
        let set = form(&set_type, vec![left, right], &mut Meter::new(limits()))
            .completed()
            .expect("cross-universe equal references coalesce in a set");
        let Value::Collection(set) = set else {
            panic!("a set value");
        };
        assert_eq!(set.elements().len(), 1);

        let keyed_map_type = MapType::new(ValueType::ClockReference, ValueType::Integer, None)
            .expect("clock references are map keys");
        let map_for = |key| {
            from_admitted_map(
                keyed_map_type.clone(),
                vec![(key, Value::Integer(Integer::one()))],
            )
            .unwrap()
        };
        let left_map = map_for(val(u1(), A));
        let right_map = map_for(val(u2(), A));
        assert_eq!(equal(&left_map, &right_map), Outcome::Completed(true));

        let duplicate_identity = from_admitted_map(
            keyed_map_type,
            vec![
                (val(u1(), A), Value::Integer(Integer::one())),
                (val(u2(), A), Value::Integer(Integer::one())),
            ],
        );
        assert!(duplicate_identity.is_err());
    }

    #[trace("FR-415-AC-4")]
    #[test]
    fn a_clock_reference_paired_with_another_kind_is_a_kind_mismatch() {
        let base = val(u1(), A);
        let mismatch = Refusal::CheckedInvariant {
            cause: CheckedInvariantCause::ValueKindMismatch,
        };
        let object = Value::Reference(ObjectReference::new(
            u1(),
            EffectiveId::fixture(6),
            ObjectId::new(A).unwrap(),
        ));
        for other in [object, text_value(), Value::String(String::from(A))] {
            assert_eq!(plan_equality(&base, &other), Err(mismatch.clone()));
            assert_eq!(plan_equality(&other, &base), Err(mismatch.clone()));
        }
    }

    #[trace("FR-415-AC-5")]
    #[test]
    fn keys_order_by_place_text_only() {
        let key = |k: &str| val(u1(), &a_with(&format!("{k:?}")));
        assert_eq!(compare_keys(&key("c"), &key("c/d")), Some(Ordering::Less));
        assert_eq!(compare_keys(&key("c/d"), &key("c/e")), Some(Ordering::Less));
        let earlier_population = val(
            u1(),
            &place(r#"["source","a","i","ix://i/b"]"#, r#""c/e""#, S, T, "[]"),
        );
        assert_eq!(
            compare_keys(&earlier_population, &key("c/d")),
            Some(Ordering::Less)
        );
        assert_eq!(
            compare_keys(&val(u1(), A), &val(u2(), A)),
            Some(Ordering::Equal)
        );
        assert_eq!(
            compare_keys(&val(u1(), A), &val(u1(), A)),
            Some(Ordering::Equal)
        );
        let object = Value::Reference(ObjectReference::new(
            u1(),
            EffectiveId::fixture(6),
            ObjectId::new(A).unwrap(),
        ));
        assert_eq!(compare_keys(&val(u1(), A), &object), None);
        assert_eq!(compare_keys(&object, &val(u1(), A)), None);
    }

    #[trace("FR-415-AC-5")]
    #[test]
    fn a_set_holds_clock_references_in_key_order_and_coalesces_cross_universe_identity() {
        let set_type = CollectionType::new(CollectionKind::Set, ValueType::ClockReference, None);
        let ordered = [
            val(
                u1(),
                &place(r#"["source","a","i","ix://i/b"]"#, r#""c/e""#, S, T, "[]"),
            ),
            val(u1(), &a_with(r#""c/d""#)),
            val(u1(), &a_with(r#""c/e""#)),
        ];
        for order in [[0, 1, 2], [2, 0, 1], [1, 2, 0]] {
            let members = order.iter().map(|&i| ordered[i].clone()).collect();
            let set = form(&set_type, members, &mut Meter::new(limits()))
                .completed()
                .expect("a set forms");
            let Value::Collection(set) = set else {
                panic!("a collection");
            };
            let held: alloc::vec::Vec<&ClockPlaceReference> = set
                .elements()
                .iter()
                .map(|member| match member {
                    Value::ClockReference(member) => member,
                    _ => panic!("a clock reference"),
                })
                .collect();
            let expected: alloc::vec::Vec<&ClockPlaceReference> = ordered
                .iter()
                .map(|member| match member {
                    Value::ClockReference(member) => member,
                    _ => unreachable!(),
                })
                .collect();
            assert_eq!(held, expected);
        }

        let cross_universe = form(
            &set_type,
            vec![val(u1(), A), val(u2(), A)],
            &mut Meter::new(limits()),
        )
        .completed()
        .expect("equal text across universes coalesces");
        let Value::Collection(cross_universe) = cross_universe else {
            panic!("a set value");
        };
        assert_eq!(cross_universe.elements().len(), 1);
        assert_eq!(
            compare_keys(&val(u1(), A), &val(u2(), A)),
            Some(Ordering::Equal)
        );
    }

    #[trace("FR-415-AC-5")]
    #[test]
    fn rust_hash_identity_uses_place_text_only() {
        use core::hash::{Hash, Hasher};
        use std::collections::hash_map::DefaultHasher;

        let left = make(u1(), A);
        let right = make(u2(), A);
        assert_eq!(left, right);
        assert_eq!(left.cmp(&right), Ordering::Equal);

        let mut left_hasher = DefaultHasher::new();
        let mut right_hasher = DefaultHasher::new();
        left.hash(&mut left_hasher);
        right.hash(&mut right_hasher);
        assert_eq!(left_hasher.finish(), right_hasher.finish());
    }

    /// Trace: FR-415-AC-6, TC-963
    ///
    /// The kernel has no variable-size function for any value kind (Bytes,
    /// JsonObject and the others included): the caller charges the size
    /// through `Charge::size`, passing the text's byte length. The kernel's
    /// share of the rule is the occurrence count and the text accessor the
    /// caller reads.
    #[test]
    fn a_clock_reference_counts_one_occurrence_and_exposes_its_text() {
        let value = val(u1(), A);
        assert_eq!(value.occ(), Integer::one());
        let Value::ClockReference(reference) = &value else {
            panic!("a clock reference");
        };
        assert_eq!(reference.text().as_bytes(), A.as_bytes());
    }
}
