// SPDX-License-Identifier: AGPL-3.0-or-later
//! Real construction, original-policy stops, and the replaced-owner oracle.

use super::{funded, legacy_oracle, JsonObject, JsonObjectError};
use crate::value_funding::Funding;
use crate::{ValueFundingError, ValueFundingRequest};
use alloc::string::ToString;
use alloc::vec::Vec;
use ix_trace_rs::trace;

fn permitted(text: &str) -> Result<JsonObject, JsonObjectError> {
    JsonObject::from_json_text_with_funding(text, &mut |_| Ok::<(), ()>(())).unwrap()
}

#[trace("FR-385-AC-9")]
#[test]
fn json_string_growth_funds_geometric_blocks_and_only_actual_initialized_bytes() {
    let payload = "é".repeat(4096);
    let input = alloc::format!("\"{payload}\"");
    let mut blocks = 0;
    let mut reserved = 0;
    let mut initialized = 0;
    let value = JsonObject::from_json_text_with_funding(&input, &mut |event| {
        match event {
            ValueFundingRequest::Reserve { bytes } => {
                blocks += 1;
                reserved += bytes;
            }
            ValueFundingRequest::InitializePayload { initialized_bytes } => {
                initialized += initialized_bytes
            }
            _ => {}
        }
        Ok::<(), ()>(())
    })
    .unwrap()
    .unwrap();
    assert_eq!(value.canonical_text(), input);
    assert_eq!(initialized, payload.len() + input.len());
    assert!(
        blocks <= 26,
        "decoded and serialized strings grow geometrically: {blocks}"
    );
    assert!(
        reserved < input.len() * 8,
        "full actual blocks remain linear: {reserved}"
    );
}

#[trace("FR-385-AC-8", "FR-385-AC-10")]
#[test]
fn json_constructor_has_one_feature_independent_numeric_owner() {
    let private = r#"{"$serde_json::private::Number":"1.5"}"#;
    let vectors = [
        ("1.5", Some("1.5"), true),
        ("1e+30", Some("1e+30"), true),
        ("1e999", None, false),
        ("1.0", Some("1"), false),
        (private, Some(private), true),
    ];
    let old_fraction = legacy_oracle::canonicalize("1.5").unwrap();
    let arbitrary = old_fraction != "1.5";
    for (text, expected, strict) in vectors {
        let old = legacy_oracle::canonicalize(text);
        let historical = if arbitrary {
            match text {
                "1.5" => Ok(r#"{"$serde_json::private::Number":"1.5"}"#),
                "1e+30" => Ok(r#"{"$serde_json::private::Number":"1e+30"}"#),
                "1e999" => Ok(r#"{"$serde_json::private::Number":"1e+999"}"#),
                "1.0" => Ok(r#"{"$serde_json::private::Number":"1.0"}"#),
                _ => Ok(private),
            }
        } else {
            expected.ok_or(JsonObjectError::InvalidJson)
        };
        assert_eq!(old.as_deref(), historical.as_ref().copied());
        let old_strict = old.as_ref().is_ok_and(|canonical| canonical == text);
        assert_eq!(old_strict, if arbitrary { text == private } else { strict });
        let funded = permitted(text);
        let legacy = JsonObject::from_json_text(text);
        assert_eq!(funded, legacy);
        assert_eq!(
            funded
                .as_ref()
                .map(JsonObject::canonical_text)
                .map_err(|error| *error),
            expected.ok_or(JsonObjectError::InvalidJson)
        );
        assert_eq!(
            funded
                .as_ref()
                .is_ok_and(|value| value.canonical_text() == text),
            strict
        );
        std::eprintln!("numeric differential arbitrary_precision={arbitrary} input={text:?} old={old:?} old_strict={old_strict} new={funded:?} new_strict={strict}");
    }
}

#[trace("FR-385-AC-8")]
#[test]
fn json_grammar_escape_duplicates_order_and_depth_preserve_the_replaced_owner() {
    for text in [
        "null",
        "true",
        "false",
        "[]",
        "{}",
        "\"\"",
        " [ true , null , {\"b\":false,\"a\":true} ] ",
        r#""é𐀀\n\u001f\/\"\\""#,
        r#""\ud83d\ude00""#,
        "{\"￿\":false,\"𐀀\":true}",
        r#"{"a":1,"\u0061":2}"#,
        r#"{"x":{"a":1,"\u0061":2}}"#,
        "",
        "{",
        "[1,]",
        "{\"x\":1,}",
        "true false",
        "00",
        "01",
        "-",
        ".1",
        "1.",
        "1e",
        "1e+",
        "NaN",
        "Infinity",
        "[}",
        r#""\ud800""#,
        r#""\udc00""#,
        r#""\ud800x""#,
        r#""\u12xz""#,
        "\"raw\ncontrol\"",
    ] {
        let old = legacy_oracle::canonicalize(text);
        let actual = permitted(text).map(|value| value.canonical_text().to_string());
        assert_eq!(actual, old, "{text:?}");
    }
    let arbitrary = legacy_oracle::canonicalize("1.5").unwrap() != "1.5";
    if !arbitrary {
        for text in [
            "-0",
            "-0.0",
            "1.5",
            "1e+30",
            "1e999",
            "1e-999",
            "0e9999999999999",
            "-0e-999999999999",
            "1e-324",
            "5e-324",
            "2.2250738585072014e-308",
            "1.7976931348623157e308",
            "1.7976931348623159e308",
            "9007199254740993",
            "18446744073709551616.0",
            "100000000000000000000000000000001e-30",
            "0.1000000000000000055511151231257827021181583404541015625",
            "1.00000000000000011102230246251565404236316680908203125",
        ] {
            assert_eq!(
                permitted(text).map(|value| value.canonical_text().to_string()),
                legacy_oracle::canonicalize(text),
                "numeric rounding {text}"
            );
        }
        for sign in ["", "-"] {
            for significand in [
                "0",
                "1",
                "9",
                "9007199254740993",
                "18446744073709551615",
                "18446744073709551616",
                "123456789012345678901234567890",
            ] {
                for fraction in ["", ".0", ".123456789012345678901234567890"] {
                    for exponent in [
                        -999, -325, -324, -309, -308, -30, -1, 0, 1, 20, 30, 308, 309, 999,
                    ] {
                        let text = alloc::format!("{sign}{significand}{fraction}e{exponent}");
                        assert_eq!(
                            permitted(&text).map(|value| value.canonical_text().to_string()),
                            legacy_oracle::canonicalize(&text),
                            "numeric branch differential {text}"
                        );
                    }
                }
            }
        }
    }
    for depth in [0, 1, 126, 127, 128, 129] {
        let text = alloc::format!("{}null{}", "[".repeat(depth), "]".repeat(depth));
        assert_eq!(permitted(&text).is_ok(), depth < 128, "depth{depth}");
        assert_eq!(
            permitted(&text).map(|value| value.canonical_text().to_string()),
            legacy_oracle::canonicalize(&text)
        );
    }
}

#[derive(Debug, PartialEq)]
struct Stop {
    event: ValueFundingRequest,
    index: usize,
    locus: &'static str,
}

const COMPLEX: &str =
    r#" {"￿":["\ud83d\ude00",1.5,true,null],"𐀀":{"escaped":"e\u0301\n"},"a":-0} "#;

fn events() -> Vec<ValueFundingRequest> {
    let mut events = Vec::new();
    let value = JsonObject::from_json_text_with_funding(COMPLEX, &mut |event| {
        events.push(event);
        Ok::<(), Stop>(())
    })
    .unwrap()
    .unwrap();
    assert_eq!(
        value.canonical_text(),
        "{\"a\":0,\"𐀀\":{\"escaped\":\"e\u{301}\\n\"},\"￿\":[\"😀\",1.5,true,null]}"
    );
    events
}

#[trace("FR-385-AC-9", "FR-418-AC-13")]
#[test]
fn every_reached_json_action_retains_the_original_stop_before_publication() {
    let expected = events();
    assert_eq!(
        expected.first(),
        Some(&ValueFundingRequest::Work { units: 0 })
    );
    assert_eq!(
        expected.last(),
        Some(&ValueFundingRequest::Work { units: 0 })
    );
    assert!(expected
        .iter()
        .any(|event| matches!(event, ValueFundingRequest::Reserve { .. })));
    assert!(expected
        .iter()
        .any(|event| matches!(event, ValueFundingRequest::InitializePayload { .. })));
    for denied in 0..expected.len() {
        let mut observed = Vec::new();
        let error = JsonObject::from_json_text_with_funding(COMPLEX, &mut |event| {
            let index = observed.len();
            observed.push(event);
            if index == denied {
                Err(Stop {
                    event,
                    index,
                    locus: "original-json-construction",
                })
            } else {
                Ok(())
            }
        })
        .unwrap_err();
        assert_eq!(
            error,
            ValueFundingError::Policy(Stop {
                event: expected[denied],
                index: denied,
                locus: "original-json-construction"
            })
        );
        assert_eq!(observed, expected[..=denied]);
    }
}

fn amount(event: ValueFundingRequest, axis: usize) -> u64 {
    match (event, axis) {
        (ValueFundingRequest::Work { units }, 0) => units,
        (ValueFundingRequest::InitializePayload { initialized_bytes }, 1) => {
            u64::try_from(initialized_bytes).unwrap()
        }
        (ValueFundingRequest::Reserve { bytes }, 2) => u64::try_from(bytes).unwrap(),
        _ => 0,
    }
}

#[trace("FR-385-AC-9", "FR-418-AC-13")]
#[test]
fn json_construction_polls_the_original_deadline_at_entry_work_and_final_publication() {
    use crate::{Cancel, CancelCause};
    let expected = events();
    for cancelled_at in [0, expected.len() / 2, expected.len() - 1] {
        let original = Cancel::new();
        if cancelled_at == 0 {
            original.cancel(CancelCause::Deadline);
        }
        let mut visited = 0;
        let result = JsonObject::from_json_text_with_funding(COMPLEX, &mut |event| {
            assert_eq!(event, expected[visited]);
            let at = visited;
            visited += 1;
            if at == cancelled_at {
                original.cancel(CancelCause::Deadline);
                original.cancel(CancelCause::Requested);
            }
            if original.poll() {
                Err((original.tripped().unwrap(), at))
            } else {
                Ok(())
            }
        });
        assert!(
            matches!(result, Err(ValueFundingError::Policy((CancelCause::Deadline, at))) if at == cancelled_at)
        );
        assert_eq!(visited, cancelled_at + 1);
        assert_eq!(original.tripped(), Some(CancelCause::Deadline));
    }
    let mut prefix = Vec::new();
    let invalid = JsonObject::from_json_text_with_funding("?not visited", &mut |event| {
        prefix.push(event);
        Ok::<(), ()>(())
    });
    assert_eq!(invalid, Ok(Err(JsonObjectError::InvalidJson)));
    assert_ne!(
        prefix.last(),
        Some(&ValueFundingRequest::Work { units: 0 }),
        "no callback follows semantic invalidity"
    );
    let mut short = Vec::new();
    JsonObject::from_json_text_with_funding("?", &mut |event| {
        short.push(event);
        Ok::<(), ()>(())
    })
    .unwrap()
    .unwrap_err();
    assert_eq!(prefix, short, "semantic stop does not visit trailing input");
}

#[trace("FR-385-AC-9", "FR-418-AC-13")]
#[test]
fn exact_and_one_short_json_axes_keep_the_preconsumed_original_prefix() {
    let requests = events();
    for axis in 0..3 {
        let required: u64 = requests.iter().map(|request| amount(*request, axis)).sum();
        assert!(required > 0);
        for short in [false, true] {
            let original = 37_u64;
            let limit = original + required - u64::from(short);
            let mut paid = original;
            let mut index = 0;
            let mut stopped = None;
            let actual = JsonObject::from_json_text_with_funding(COMPLEX, &mut |request| {
                assert!(stopped.is_none(), "no callback follows original refusal");
                let next = paid + amount(request, axis);
                let at = index;
                index += 1;
                if next > limit {
                    stopped = Some((at, paid, request));
                    Err(Stop {
                        event: request,
                        index: at,
                        locus: "preconsumed-json-budget",
                    })
                } else {
                    paid = next;
                    Ok(())
                }
            });
            if short {
                let (at, prefix, request) = stopped.unwrap();
                assert_eq!(
                    actual.unwrap_err(),
                    ValueFundingError::Policy(Stop {
                        event: request,
                        index: at,
                        locus: "preconsumed-json-budget"
                    })
                );
                assert_eq!(paid, prefix);
                assert!(paid + amount(request, axis) > limit);
            } else {
                assert_eq!(actual.unwrap().unwrap(), permitted(COMPLEX).unwrap());
                assert_eq!(paid, limit);
            }
        }
    }
}

#[trace("FR-385-AC-9", "FR-418-AC-13")]
#[test]
fn json_native_allocations_are_funded_and_allocator_failure_is_not_invalid_json() {
    assert_eq!(
        funded::append_length::<()>(usize::MAX, 1),
        Err(ValueFundingError::Capacity {
            requested: usize::MAX
        })
    );
    assert_eq!(
        funded::append_length::<()>(0, usize::MAX),
        Err(ValueFundingError::Capacity {
            requested: usize::MAX
        })
    );
    let mut reserved = 0_usize;
    let mut value = None;
    let measured = allocation_counter::measure(|| {
        value = Some(
            JsonObject::from_json_text_with_funding(COMPLEX, &mut |event| {
                if let ValueFundingRequest::Reserve { bytes } = event {
                    reserved += bytes;
                }
                Ok::<(), ()>(())
            })
            .unwrap()
            .unwrap(),
        );
    });
    assert!(value.is_some());
    assert_eq!(
        measured.bytes_total,
        u64::try_from(reserved).unwrap(),
        "every actual native block is admitted, including scratch"
    );
    let mut original = |_| Ok::<(), ()>(());
    let mut funding = Funding::new(&mut original);
    funding.native = |_| false;
    assert!(
        matches!(funded::construct(COMPLEX, &mut funding), Err(ValueFundingError::Allocation { requested }) if requested > 0)
    );
    assert_eq!(permitted("[}"), Err(JsonObjectError::InvalidJson));
    let mut original = |_| Err("original cancellation");
    assert_eq!(
        JsonObject::from_json_text_with_funding("null", &mut original),
        Err(ValueFundingError::Policy("original cancellation"))
    );
}
