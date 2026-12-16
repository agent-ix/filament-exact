// SPDX-License-Identifier: AGPL-3.0-or-later
//! Native literal construction preserves semantics and original policy stops.

use filament_exact::{
    admit_text, text_from_str_with_funding, Cancel, CancelCause, Meter, Outcome, ScalarLimits,
    Text, TextPayload, TextProfile, TextProvenance, TextType, ValueFundingError,
    ValueFundingRequest, ValueRetention,
};
use ix_trace_rs::trace;

type Snapshot = Outcome<(TextType, String, TextProvenance, String)>;

fn snapshot(outcome: Outcome<Text>) -> Snapshot {
    match outcome {
        Outcome::Completed(text) => Outcome::Completed((
            *text.text_type(),
            text.payload().as_str().to_owned(),
            text.payload().provenance().clone(),
            text.retained().to_owned(),
        )),
        Outcome::Undefined(reason) => Outcome::Undefined(reason),
        Outcome::Refused(reason) => Outcome::Refused(reason),
        Outcome::Incomplete(reason) => Outcome::Incomplete(reason),
    }
}

fn meter() -> Meter {
    Meter::new(ScalarLimits {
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
        projection_bytes: u64::MAX,
    })
}

#[test]
#[trace("FR-417-AC-5")]
fn native_literal_text_matches_all_profiles_and_length_refusals() {
    let combining = format!("a{}", "\u{301}\u{323}".repeat(40));
    for input in ["", "ascii", "é", "e\u{301}", "ﬃ", "🦀", &combining] {
        for profile in TextProfile::ALL {
            let payload = TextPayload::from_utf8(input.as_bytes()).unwrap();
            let broad = TextType::new(0, 4096, profile).unwrap();
            let exact_length = admit_text(&payload, &broad, &mut meter())
                .completed()
                .unwrap()
                .length();
            for (min, max) in [
                (0, 4096),
                (0, 0),
                (1, 1),
                (2, 2),
                (exact_length, exact_length),
            ] {
                let declared = TextType::new(min, max, profile).unwrap();
                let expected = snapshot(admit_text(&payload, &declared, &mut meter()));
                let actual = text_from_str_with_funding(input, &declared, &mut |_| Ok::<_, ()>(()));
                assert_eq!(snapshot(actual.unwrap()), expected, "{profile:?} {input:?}");
            }
        }
    }
}

#[test]
#[trace("FR-417-AC-6", "FR-418-AC-13")]
fn native_literal_text_separates_temporary_workspace_from_kept_bytes() {
    let declared = TextType::new(0, 64, TextProfile::Nfkc).unwrap();
    let mut requests = Vec::new();
    text_from_str_with_funding("ﬃe\u{301}", &declared, &mut |request| {
        requests.push(request);
        Ok::<_, ()>(())
    })
    .unwrap()
    .completed()
    .unwrap();

    let temporary: usize = requests
        .iter()
        .filter_map(|request| match request {
            ValueFundingRequest::InitializePayload {
                retention: ValueRetention::Temporary,
                initialized_bytes,
            } => Some(*initialized_bytes),
            _ => None,
        })
        .sum();
    let kept: usize = requests
        .iter()
        .filter_map(|request| match request {
            ValueFundingRequest::InitializePayload {
                retention: ValueRetention::Kept,
                initialized_bytes,
            } => Some(*initialized_bytes),
            _ => None,
        })
        .sum();

    assert!(temporary > 0, "normalization workspace must be temporary");
    assert!(kept >= "ﬃe\u{301}".len(), "payload bytes remain kept");
    assert!(requests
        .iter()
        .any(|request| matches!(request, ValueFundingRequest::Reserve { .. })));
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Stopped {
    event: usize,
    locus: &'static str,
}

#[test]
#[trace("FR-417-AC-6", "FR-418-AC-13")]
fn native_literal_text_denies_every_actual_action_and_final_cancellation() {
    for profile in TextProfile::ALL {
        let declared = TextType::new(0, 4096, profile).unwrap();
        let mut expected_events = Vec::new();
        text_from_str_with_funding("ﬃe\u{301}🦀", &declared, &mut |event| {
            expected_events.push(event);
            Ok::<_, Stopped>(())
        })
        .unwrap()
        .completed()
        .unwrap();
        assert_eq!(
            expected_events.first(),
            Some(&ValueFundingRequest::Work { units: 0 })
        );
        assert_eq!(
            expected_events.last(),
            Some(&ValueFundingRequest::Work { units: 0 })
        );
        for denied in 0..expected_events.len() {
            let sentinel = Stopped {
                event: denied,
                locus: "body/literal",
            };
            let mut seen = Vec::with_capacity(expected_events.len());
            let mut result = None;
            let allocated = allocation_counter::measure(|| {
                result = Some(text_from_str_with_funding(
                    "ﬃe\u{301}🦀",
                    &declared,
                    &mut |event| {
                        seen.push(event);
                        if seen.len() == denied + 1 {
                            Err(sentinel)
                        } else {
                            Ok(())
                        }
                    },
                ));
            });
            assert!(
                matches!(result.unwrap(), Err(ValueFundingError::Policy(actual)) if actual == sentinel)
            );
            assert_eq!(
                seen,
                expected_events[..=denied],
                "stopped original event prefix"
            );
            let allowed_blocks = expected_events[..denied]
                .iter()
                .filter(|event| matches!(event, ValueFundingRequest::Reserve { .. }))
                .count();
            assert_eq!(
                allocated.count_total,
                u64::try_from(allowed_blocks).unwrap()
            );
            assert_eq!(
                allocated.count_current, 0,
                "denied temporary value was released"
            );
        }
    }
    // Even an empty, allocation-free literal has original entry/final polls.
    let declared = TextType::new(0, 0, TextProfile::BinaryUtf8).unwrap();
    let mut zero_work = 0;
    let result = text_from_str_with_funding("", &declared, &mut |event| {
        if event == (ValueFundingRequest::Work { units: 0 }) {
            zero_work += 1;
        }
        if zero_work == 2 {
            Err(Stopped {
                event: zero_work,
                locus: "cancelled",
            })
        } else {
            Ok(())
        }
    });
    assert!(matches!(
        result,
        Err(ValueFundingError::Policy(Stopped {
            locus: "cancelled",
            ..
        }))
    ));
}

#[test]
#[trace("FR-417-AC-6", "FR-418-AC-13")]
fn native_literal_text_uses_exact_original_work_and_storage_prefixes() {
    let declared = TextType::new(0, 64, TextProfile::Nfkc).unwrap();
    let mut events = Vec::new();
    let expected = snapshot(
        text_from_str_with_funding("ﬃe\u{301}", &declared, &mut |event| {
            events.push(event);
            Ok::<_, Stopped>(())
        })
        .unwrap(),
    );
    let work: u64 = events
        .iter()
        .map(|event| match event {
            ValueFundingRequest::Work { units } => *units,
            _ => 0,
        })
        .sum();
    let storage: usize = events
        .iter()
        .map(|event| match event {
            ValueFundingRequest::InitializePayload {
                initialized_bytes, ..
            } => *initialized_bytes,
            _ => 0,
        })
        .sum();
    let physical: usize = events
        .iter()
        .map(|event| match event {
            ValueFundingRequest::Reserve { bytes } => *bytes,
            _ => 0,
        })
        .sum();
    for (work_limit, storage_limit, physical_limit, succeeds) in [
        (work, storage, physical, true),
        (work - 1, storage, physical, false),
        (work, storage - 1, physical, false),
        (work, storage, physical - 1, false),
    ] {
        let (mut used_work, mut used_storage, mut used_physical) = (19_u64, 23_usize, 29_usize);
        let mut expected_prefix = (19_u64, 23_usize, 29_usize);
        let expected_denial = events.iter().position(|event| {
            let next = match event {
                ValueFundingRequest::Work { units } => (
                    expected_prefix.0 + units,
                    expected_prefix.1,
                    expected_prefix.2,
                ),
                ValueFundingRequest::InitializePayload {
                    initialized_bytes, ..
                } => (
                    expected_prefix.0,
                    expected_prefix.1 + initialized_bytes,
                    expected_prefix.2,
                ),
                ValueFundingRequest::Reserve { bytes } => (
                    expected_prefix.0,
                    expected_prefix.1,
                    expected_prefix.2 + bytes,
                ),
                _ => expected_prefix,
            };
            if next.0 > 19 + work_limit
                || next.1 > 23 + storage_limit
                || next.2 > 29 + physical_limit
            {
                true
            } else {
                expected_prefix = next;
                false
            }
        });
        let mut reached = 0;
        let result = text_from_str_with_funding("ﬃe\u{301}", &declared, &mut |event| {
            assert_eq!(event, events[reached]);
            reached += 1;
            let (next_work, next_storage, next_physical) = match event {
                ValueFundingRequest::Work { units } => {
                    (used_work + units, used_storage, used_physical)
                }
                ValueFundingRequest::InitializePayload {
                    initialized_bytes, ..
                } => (used_work, used_storage + initialized_bytes, used_physical),
                ValueFundingRequest::Reserve { bytes } => {
                    (used_work, used_storage, used_physical + bytes)
                }
                _ => (used_work, used_storage, used_physical),
            };
            if next_work > 19 + work_limit
                || next_storage > 23 + storage_limit
                || next_physical > 29 + physical_limit
            {
                Err(Stopped {
                    event: reached - 1,
                    locus: "original/narrowed",
                })
            } else {
                used_work = next_work;
                used_storage = next_storage;
                used_physical = next_physical;
                Ok(())
            }
        });
        if succeeds {
            assert_eq!(snapshot(result.unwrap()), expected);
            assert_eq!(expected_denial, None);
        } else {
            assert!(
                matches!(result, Err(ValueFundingError::Policy(Stopped { event, locus: "original/narrowed" })) if event == reached - 1)
            );
            assert_eq!(expected_denial, Some(reached - 1));
        }
        assert_eq!((used_work, used_storage, used_physical), expected_prefix);
    }
}

#[test]
#[trace("FR-417-AC-6", "FR-418-AC-13")]
fn native_literal_text_actual_allocations_and_payload_alias_are_funded() {
    for profile in TextProfile::ALL {
        let declared = TextType::new(0, 64, profile).unwrap();
        let mut initialized = 0;
        let (mut blocks, mut bytes) = (0, 0);
        let mut result = None;
        let actual = allocation_counter::measure(|| {
            result = Some(text_from_str_with_funding(
                "e\u{301}",
                &declared,
                &mut |event| {
                    match event {
                        ValueFundingRequest::InitializePayload {
                            initialized_bytes, ..
                        } => initialized += initialized_bytes,
                        ValueFundingRequest::Reserve { bytes: block } => {
                            blocks += 1;
                            bytes += block as u64;
                        }
                        _ => {}
                    }
                    Ok::<_, Stopped>(())
                },
            ));
        });
        let admitted = result.unwrap().unwrap().completed().unwrap();
        assert_eq!((actual.count_total, actual.bytes_total), (blocks, bytes));
        if matches!(
            profile,
            TextProfile::BinaryUtf8 | TextProfile::UnicodeScalars
        ) {
            assert_eq!(admitted.retained_storage(), None);
            assert_eq!(initialized, "e\u{301}".len());
            assert_eq!(blocks, 1);
        }
    }
}

#[test]
#[trace("FR-417-AC-6", "FR-418-AC-13")]
fn native_literal_text_polls_the_original_cancel_at_entry_during_work_and_before_publication() {
    let declared = TextType::new(0, 64, TextProfile::Nfkc).unwrap();
    let mut events = Vec::new();
    text_from_str_with_funding("ﬃe\u{301}", &declared, &mut |event| {
        events.push(event);
        Ok::<_, ()>(())
    })
    .unwrap()
    .completed()
    .unwrap();
    for cancelled_at in [0, events.len() / 2, events.len() - 1] {
        let original = Cancel::new();
        if cancelled_at == 0 {
            original.cancel(CancelCause::Deadline);
        }
        let mut visited = 0;
        let result = text_from_str_with_funding("ﬃe\u{301}", &declared, &mut |event| {
            assert_eq!(event, events[visited]);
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
}
