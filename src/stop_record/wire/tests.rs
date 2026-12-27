// SPDX-License-Identifier: AGPL-3.0-or-later

use alloc::vec;

use ix_trace_rs::trace;
use serde_json::{json, Value};

use super::*;
use crate::{
    Bounds, Cancel, CancelCause, LimitKind, NodeKey, Origin, Role, Stop, StorageBudget,
    StorageClass, ValueLimits, DEADLINE_SETTING,
};

const CANDIDATES: &str = "expansion.max_candidates";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Point {
    column: u64,
}

fn setting(
    cause: StopCause,
    name: Option<&str>,
    _bound: Option<u64>,
    needed: Option<StopNeeded>,
) -> Result<Option<&'static str>, &'static str> {
    match (cause, name, needed) {
        (
            StopCause::SearchLimit,
            Some(CANDIDATES),
            Some(StopNeeded {
                unit: StopUnit::Count,
                ..
            }),
        ) => Ok(Some(CANDIDATES)),
        (StopCause::Deadline, Some(DEADLINE_SETTING), None) => Ok(Some(DEADLINE_SETTING)),
        (StopCause::Cancelled, None, None) => Ok(None),
        _ => Err("setting and cause disagree"),
    }
}

fn decode(value: &Value) -> Result<DecodedStopRecord<Point>, serde_json::Error> {
    DecodedStopRecord::decode(value, setting, |kind| {
        (kind == "certificate-box").then_some("certificate-box")
    })
}

fn wire() -> Value {
    json!({
        "cause": "search-limit",
        "setting": CANDIDATES,
        "bound": "1",
        "needed": {"kind": "exact", "amount": "2", "unit": "count"},
        "location": {"column": 2},
        "call_stack": [{"callee": "outer", "location": {"column": 1}},
                       {"callee": "inner", "location": null}],
        "position": {"kind": "certificate-box", "index": "18446744073709551615"},
        "steps": "0",
    })
}

fn location(column: u64) -> Location {
    Location::new(
        NodeKey::fixture(1),
        Origin::new(Role::from("expression"), column),
    )
}

#[test]
#[trace("FSL-FR-286-AC-5", "FSL-FR-267-AC-43")]
fn native_and_projected_views_share_the_closed_wire() {
    let native = StopRecord {
        location: Some(location(2)),
        call_stack: vec![
            CallFrame {
                callee: String::from("outer"),
                location: Some(location(1)),
            },
            CallFrame {
                callee: String::from("inner"),
                location: None,
            },
        ],
        position: Some(RoutePosition {
            kind: "certificate-box",
            index: u64::MAX,
        }),
        steps: Some(0),
        ..StopRecord::search_limit(CANDIDATES, 1, 2)
    };
    let project = |source: &Location| Point {
        column: source.occurrence().ordinal(),
    };
    let original = serde_json::to_value(native.wire(project)).unwrap();
    assert_eq!(original, wire());
    let decoded = decode(&original).unwrap();
    assert_eq!(decoded.cause(), StopCause::SearchLimit);
    assert_eq!(decoded.setting(), Some(CANDIDATES));
    assert_eq!(decoded.bound(), Some(1));
    assert_eq!(decoded.position(), native.position);
    assert_eq!(decoded.steps(), Some(0));
    assert_eq!(decoded.location(), Some(&Point { column: 2 }));
    assert_eq!(
        decoded.call_stack().unwrap()[0].location,
        Some(Point { column: 1 })
    );
    let (projected_location, stack) = decoded.clone().into_locations();
    assert_eq!(projected_location.as_ref(), decoded.location());
    assert_eq!(stack.as_deref(), decoded.call_stack());
    assert_eq!(serde_json::to_value(&decoded).unwrap(), original);

    let mut different_steps = original.clone();
    different_steps["steps"] = json!("9");
    assert_eq!(decode(&different_steps).unwrap(), decoded);
    let restored = decoded
        .try_into_native(|point| Ok::<_, ()>(location(point.column)))
        .unwrap();
    assert_eq!(restored, native);
    assert_eq!(restored.steps, native.steps);
    assert_eq!(
        serde_json::to_value(restored.wire(project)).unwrap(),
        original
    );
}

#[test]
#[trace("FSL-FR-286-AC-5", "FSL-FR-267-AC-43")]
fn fallible_writer_preserves_the_location_renderer_stop() {
    let native = StopRecord {
        location: Some(location(2)),
        call_stack: vec![CallFrame {
            callee: String::from("outer"),
            location: Some(location(1)),
        }],
        ..StopRecord::search_limit(CANDIDATES, 1, 2)
    };
    let projection = |source: &Location| Point {
        column: source.occurrence().ordinal(),
    };
    let wire = native
        .try_wire(|location| Ok::<_, Stop>(projection(location)))
        .unwrap();
    assert_eq!(
        serde_json::to_vec(&wire).unwrap(),
        serde_json::to_vec(&native.wire(projection)).unwrap(),
    );

    let limits = ValueLimits {
        integer_bits: 512,
        decimal_digits: 512,
        scale_expansion: 512,
        text_input_bytes: 512,
        text_scalars: 512,
        normalized_scalars: 512,
        unit_edges: 512,
        value_occurrences: 512,
    };
    let admitted = Bounds::new(limits, Cancel::new());
    let denied = Bounds::new(
        ValueLimits {
            text_input_bytes: 0,
            ..limits
        },
        Cancel::new(),
    );
    let storage = StorageBudget::new(StorageClass::Builder, 1 << 20);
    for bad_column in [2, 1] {
        let rendered = native.try_wire(|source| {
            let bounds = if source.occurrence().ordinal() == bad_column {
                &denied
            } else {
                &admitted
            };
            crate::node_wire::node_key_to_text(source.node(), bounds, &storage)
                .map(|text| text.as_str().to_string())
        });
        assert!(
            matches!(
                rendered,
                Err(Stop::ValueLimit {
                    limit: LimitKind::TextInputBytes,
                    bound: 0,
                    ..
                })
            ),
            "location column {bad_column}"
        );
    }
}

#[test]
#[trace("FSL-FR-286-AC-5", "FSL-FR-267-AC-43")]
fn rejects_missing_malformed_and_unknown_members() {
    let original = wire();
    for member in [
        "cause",
        "setting",
        "bound",
        "needed",
        "location",
        "call_stack",
        "position",
    ] {
        let mut edited = original.clone();
        edited.as_object_mut().unwrap().remove(member);
        assert!(decode(&edited).unwrap_err().to_string().contains(member));
    }
    for (pointer, replacement) in [
        ("/cause", json!("other")),
        ("/setting", Value::Null),
        ("/bound", Value::Null),
        ("/bound", json!("00")),
        ("/bound", json!("18446744073709551616")),
        ("/needed/amount", json!("01")),
        ("/needed/amount", json!(2)),
        ("/needed/kind", json!("unrepresentable")),
        ("/needed/unit", json!("seconds")),
        ("/needed", json!(["exact", "2", "count"])),
        ("/location", json!("ambiguous")),
        ("/call_stack/0", json!(["outer", null])),
        ("/position", json!(["certificate-box", "3"])),
        ("/position/kind", json!("outside-policy")),
        ("/position/index", json!("+1")),
        ("/steps", Value::Null),
    ] {
        let mut edited = original.clone();
        *edited.pointer_mut(pointer).unwrap() = replacement;
        assert!(decode(&edited).is_err(), "{pointer}");
    }
    for (pointer, member) in [
        ("/needed", "unit"),
        ("/needed", "amount"),
        ("/call_stack/0", "location"),
        ("/position", "index"),
    ] {
        let mut edited = original.clone();
        edited
            .pointer_mut(pointer)
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove(member);
        assert!(decode(&edited).unwrap_err().to_string().contains(member));
    }
    for pointer in ["", "/needed", "/location", "/call_stack/0", "/position"] {
        let mut edited = original.clone();
        edited.pointer_mut(pointer).unwrap()["extra"] = json!(true);
        assert!(decode(&edited).unwrap_err().to_string().contains("extra"));
    }
    let text = serde_json::to_string(&original).unwrap();
    let duplicate = text.replace("\"cause\":", "\"cause\":\"search-limit\",\"cause\":");
    let mut reader = serde_json::Deserializer::from_str(&duplicate);
    let error = DecodedStopRecord::<Point>::decode(&mut reader, setting, |_| None).unwrap_err();
    assert!(error.to_string().contains("duplicate field `cause`"));
}

#[test]
#[trace("FSL-FR-286-AC-5", "FSL-FR-267-AC-43")]
fn caller_policy_and_nullable_stop_variants_round_trip() {
    let mut edited = wire();
    edited["cause"] = json!("storage-limit");
    assert!(decode(&edited)
        .unwrap_err()
        .to_string()
        .contains("stop.setting"));
    edited["cause"] = json!("search-limit");
    edited["needed"] = json!({"kind": "at-least", "amount": "2", "unit": "count"});
    assert_eq!(
        decode(&edited).unwrap().needed().unwrap().amount,
        Needed::AtLeast(2)
    );
    edited["needed"] = json!({"kind": "unrepresentable", "amount": null, "unit": "count"});
    assert_eq!(
        serde_json::to_value(decode(&edited).unwrap()).unwrap(),
        edited
    );

    edited["needed"] = Value::Null;
    let decode_unmeasured = |value: &Value| {
        DecodedStopRecord::<Point>::decode(
            value,
            |cause, name, bound, needed| match (cause, name, bound, needed) {
                (StopCause::SearchLimit, Some(CANDIDATES), Some(1), None) => Ok(Some(CANDIDATES)),
                _ => Err("expected the unmeasured candidate stop"),
            },
            |kind| (kind == "certificate-box").then_some("certificate-box"),
        )
    };
    let unmeasured = decode_unmeasured(&edited).unwrap();
    assert_eq!(unmeasured.needed(), None);
    assert_eq!(serde_json::to_value(&unmeasured).unwrap(), edited);
    assert!(
        decode(&edited).is_err(),
        "the measured route requires an amount"
    );
    edited.as_object_mut().unwrap().remove("needed");
    assert!(decode_unmeasured(&edited)
        .unwrap_err()
        .to_string()
        .contains("needed"));

    for cause in [CancelCause::Requested, CancelCause::Deadline] {
        let native = StopRecord::interruption(cause);
        let original = serde_json::to_value(native.wire(|_| None::<Point>)).unwrap();
        let decoded = decode(&original).unwrap();
        assert_eq!(decoded.cause(), native.cause);
        assert_eq!(serde_json::to_value(&decoded).unwrap(), original);
        edited = original;
        edited["bound"] = json!("0");
        assert!(decode(&edited)
            .unwrap_err()
            .to_string()
            .contains("stop.bound"));
    }
}
