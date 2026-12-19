// SPDX-License-Identifier: AGPL-3.0-or-later
//! Native literal construction preserves semantics and original policy stops.

use filament_exact::{
    admit_text, text_from_str_with_funding, Bounds, Cancel, CancelCause, Outcome, Text,
    TextPayload, TextProfile, TextProvenance, TextType, ValueFundingError, ValueFundingRequest,
    ValueLimits, ValueRetention,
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
        Outcome::Stopped(filament_exact::Stop::Semantic(
            filament_exact::SemanticStop::Undefined(reason),
        )) => Outcome::Stopped(filament_exact::Stop::Semantic(
            filament_exact::SemanticStop::Undefined(reason),
        )),
        Outcome::Stopped(filament_exact::Stop::Semantic(
            filament_exact::SemanticStop::Refused(reason),
        )) => Outcome::Stopped(filament_exact::Stop::Semantic(
            filament_exact::SemanticStop::Refused(reason),
        )),
        Outcome::Stopped(reason) => Outcome::Stopped(reason),
    }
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

#[test]
#[trace("FR-417-AC-5")]
fn native_literal_text_matches_all_profiles_and_length_refusals() {
    let combining = format!("a{}", "\u{301}\u{323}".repeat(40));
    for input in ["", "ascii", "é", "e\u{301}", "ﬃ", "🦀", &combining] {
        for profile in TextProfile::ALL {
            let payload = TextPayload::from_utf8(input.as_bytes()).unwrap();
            let broad = TextType::new(0, 4096, profile).unwrap();
            let exact_length = admit_text(
                &payload,
                &broad,
                &mut meter(),
                &filament_exact::StorageBudget::new(
                    filament_exact::StorageClass::Workspace,
                    1 << 30,
                ),
            )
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
                let expected = snapshot(admit_text(
                    &payload,
                    &declared,
                    &mut meter(),
                    &filament_exact::StorageBudget::new(
                        filament_exact::StorageClass::Workspace,
                        1 << 30,
                    ),
                ));
                let actual = text_from_str_with_funding(
                    input,
                    &declared,
                    &meter(),
                    &filament_exact::StorageBudget::new(
                        filament_exact::StorageClass::Workspace,
                        1 << 30,
                    ),
                    &mut |_| Ok::<_, ()>(()),
                );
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
    text_from_str_with_funding(
        "ﬃe\u{301}",
        &declared,
        &filament_exact::Bounds::new(
            filament_exact::ValueLimits {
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
        ),
        &filament_exact::StorageBudget::new(filament_exact::StorageClass::Workspace, 1 << 30),
        &mut |request| {
            requests.push(request);
            Ok::<_, ()>(())
        },
    )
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
                &filament_exact::Bounds::new(
                    filament_exact::ValueLimits {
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
                ),
                &filament_exact::StorageBudget::new(
                    filament_exact::StorageClass::Workspace,
                    1 << 30,
                ),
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
    text_from_str_with_funding(
        "ﬃe\u{301}",
        &declared,
        &filament_exact::Bounds::new(
            filament_exact::ValueLimits {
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
        ),
        &filament_exact::StorageBudget::new(filament_exact::StorageClass::Workspace, 1 << 30),
        &mut |event| {
            events.push(event);
            Ok::<_, ()>(())
        },
    )
    .unwrap()
    .completed()
    .unwrap();
    for cancelled_at in [0, events.len() / 2, events.len() - 1] {
        let original = Cancel::new();
        if cancelled_at == 0 {
            original.cancel(CancelCause::Deadline);
        }
        let mut visited = 0;
        let result = text_from_str_with_funding(
            "ﬃe\u{301}",
            &declared,
            &filament_exact::Bounds::new(
                filament_exact::ValueLimits {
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
            ),
            &filament_exact::StorageBudget::new(filament_exact::StorageClass::Workspace, 1 << 30),
            &mut |event| {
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
            },
        );
        assert!(
            matches!(result, Err(ValueFundingError::Policy((CancelCause::Deadline, at))) if at == cancelled_at)
        );
        assert_eq!(visited, cancelled_at + 1);
        assert_eq!(original.tripped(), Some(CancelCause::Deadline));
    }
}
