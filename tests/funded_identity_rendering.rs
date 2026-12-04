// SPDX-License-Identifier: AGPL-3.0-or-later
//! Caller-funded original NodeKey and EffectiveId rendering (FR-420).
#![cfg(feature = "funding-replay")]

use filament_exact::funding_replay::{
    assert_deny_each, assert_limit_sweep, assert_step_order, record_all_permit, Gate, StepClass,
};
use filament_exact::{
    EffectiveId, NodeKey, OriginalDeclarationKey, PathSegment, ValueFundingError,
    ValueFundingRequest,
};
use ix_trace_rs::trace;

type Funded = Result<String, ValueFundingError<usize>>;

fn shallow() -> NodeKey {
    NodeKey::new("p", vec![PathSegment::Text("a".into())], 3).unwrap()
}

fn nested() -> NodeKey {
    let inner = NodeKey::new("q", vec![PathSegment::Text("in \"ner\"\n".into())], 1).unwrap();
    let middle = NodeKey::new(
        "m",
        vec![
            PathSegment::Node(inner),
            PathSegment::Text("tab\there é\u{301}".into()),
        ],
        2,
    )
    .unwrap();
    NodeKey::new(
        "outer",
        vec![
            PathSegment::Text(String::new()),
            PathSegment::Node(middle),
            PathSegment::Text("it's".into()),
        ],
        9,
    )
    .unwrap()
}

fn owners() -> EffectiveId {
    let root = EffectiveId::new(None, OriginalDeclarationKey::new("pkg", "Root"));
    let member = EffectiveId::new(
        Some(root),
        OriginalDeclarationKey::new("pkg", "a \"member\""),
    );
    EffectiveId::new(Some(member), OriginalDeclarationKey::new("päck", "leaf\n"))
}

type Owner = Box<dyn Fn(&mut Gate<'_, ValueFundingRequest>) -> Funded>;

/// Every funded route with its ordinary rendering.
fn routes() -> Vec<(&'static str, String, Owner)> {
    let mut routes: Vec<(&'static str, String, Owner)> = Vec::new();
    for (name, key) in [("shallow", shallow()), ("nested", nested())] {
        let expected = key.to_string();
        let display = key.clone();
        routes.push((
            name,
            expected,
            Box::new(move |gate| display.display_with_funding(&mut |request| gate(request))),
        ));
        let expected = format!("{key:?}");
        routes.push((
            name,
            expected,
            Box::new(move |gate| key.debug_with_funding(&mut |request| gate(request))),
        ));
    }
    let id = owners();
    routes.push((
        "effective",
        format!("{id:?}"),
        Box::new(move |gate| id.debug_with_funding(&mut |request| gate(request))),
    ));
    routes
}

fn class(request: &ValueFundingRequest) -> Option<StepClass> {
    Some(match request {
        ValueFundingRequest::Work { .. } => StepClass::Work,
        ValueFundingRequest::InitializeInteger { .. }
        | ValueFundingRequest::InitializePayload { .. } => StepClass::Retain,
        ValueFundingRequest::Reserve { .. } => StepClass::Capacity,
    })
}

#[trace("FR-420-AC-1")]
#[test]
fn all_permit_bytes_equal_ordinary_rendering() {
    for (name, expected, owner) in routes() {
        let recording = record_all_permit(|gate| owner(gate));
        assert_eq!(
            recording.outcome.as_deref(),
            Ok(expected.as_str()),
            "{name}"
        );
        assert!(!recording.events.is_empty());
    }
    assert!(nested().to_string().contains("node("));
    assert!(format!("{:?}", nested()).starts_with("NodeKey("));
}

#[trace("FR-420-AC-2", "FR-419-AC-1")]
#[test]
fn each_denied_event_returns_the_original_error_with_no_later_request() {
    for (name, _, owner) in routes() {
        let all = assert_deny_each(|gate| owner(gate), |index| ValueFundingError::Policy(index));
        // Retain precedes the Capacity it serves in every step.
        assert_step_order(&all.events, class);
        assert!(
            all.events
                .iter()
                .any(|event| matches!(event, ValueFundingRequest::Reserve { .. })),
            "{name} grows its output or worklist"
        );
    }
}

fn total(events: &[ValueFundingRequest], pick: fn(&ValueFundingRequest) -> u64) -> u64 {
    events.iter().map(pick).sum()
}

fn work_units(request: &ValueFundingRequest) -> u64 {
    match request {
        ValueFundingRequest::Work { units } => *units,
        _ => 0,
    }
}

fn initialized(request: &ValueFundingRequest) -> u64 {
    match request {
        ValueFundingRequest::InitializePayload { initialized_bytes } => *initialized_bytes as u64,
        _ => 0,
    }
}

fn reserved(request: &ValueFundingRequest) -> u64 {
    match request {
        ValueFundingRequest::Reserve { bytes } => *bytes as u64,
        _ => 0,
    }
}

#[trace("FR-420-AC-3", "FR-419-AC-2")]
#[test]
fn zero_and_measured_limits_leave_the_consumed_prefix_exact() {
    for (name, expected, owner) in routes() {
        let events = record_all_permit(|gate| owner(gate)).events;
        for pick in [work_units, initialized, reserved] {
            let measured = total(&events, pick);
            assert_limit_sweep(
                measured,
                |limit| {
                    let mut spent = 0_u64;
                    let mut gate = |request: ValueFundingRequest| {
                        spent += pick(&request);
                        if spent > limit {
                            Err(0)
                        } else {
                            Ok(())
                        }
                    };
                    let result = owner(&mut gate);
                    // The caller's own ledger is charged only through the
                    // denying request: the consumed prefix never passes it.
                    if result.is_err() {
                        assert!(spent > limit && spent - limit <= measured, "{name}");
                    }
                    result
                },
                |error| matches!(error, ValueFundingError::Policy(_)),
                &expected,
            );
        }
    }
}

#[trace("FR-420-AC-3")]
#[test]
fn cancellation_at_a_real_prefix_returns_the_caller_error_and_keeps_the_prefix() {
    for (_, _, owner) in routes() {
        let events = record_all_permit(|gate| owner(gate)).events;
        for stop in [1, events.len() / 2, events.len() - 1] {
            let mut seen = Vec::new();
            let result = owner(&mut |request| {
                seen.push(request);
                if seen.len() == stop + 1 {
                    Err(usize::MAX)
                } else {
                    Ok(())
                }
            });
            assert_eq!(result, Err(ValueFundingError::Policy(usize::MAX)));
            assert_eq!(seen, events[..=stop]);
        }
    }
}

#[trace("FR-420-AC-5")]
#[test]
fn deep_nesting_renders_funded_and_ordinary_without_recursion() {
    let mut key = shallow();
    for depth in 0..20_000_u64 {
        key = NodeKey::new("d", vec![PathSegment::Node(key)], depth).unwrap();
    }
    let ordinary = key.to_string();
    let funded = key
        .display_with_funding(&mut |_| Ok::<_, usize>(()))
        .unwrap();
    assert_eq!(funded, ordinary);
}

#[trace("FR-420-AC-4")]
#[test]
fn a_denied_block_request_prevents_its_native_allocation() {
    for (name, _, owner) in routes() {
        let events = record_all_permit(|gate| owner(gate)).events;
        let blocks = |events: &[ValueFundingRequest]| {
            events
                .iter()
                .filter(
                    |event| matches!(event, ValueFundingRequest::Reserve { bytes } if *bytes != 0),
                )
                .count() as u64
        };

        let allocation = allocation_counter::measure(|| {
            let _ = owner(&mut |_| Ok(()));
        });

        assert_eq!(
            allocation.count_total,
            blocks(&events),
            "{name}: one allocation per block"
        );
        for (denied, event) in events.iter().enumerate() {
            if !matches!(event, ValueFundingRequest::Reserve { .. }) {
                continue;
            }
            let mut seen = 0;
            let mut result = None;
            let allocation = allocation_counter::measure(|| {
                result = Some(owner(&mut |_| {
                    seen += 1;
                    if seen == denied + 1 {
                        Err(0)
                    } else {
                        Ok(())
                    }
                }));
            });
            assert_eq!(result, Some(Err(ValueFundingError::Policy(0))));
            assert_eq!(
                allocation.count_total,
                blocks(&events[..denied]),
                "{name}: the denied block at event {denied} is never allocated"
            );
        }
    }
}
