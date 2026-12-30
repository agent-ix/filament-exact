// SPDX-License-Identifier: AGPL-3.0-or-later

use ix_trace_rs::trace;

use super::{JsonEvent, JsonObject};
use crate::{
    Bounds, Cancel, CancelCause, LimitKind, Needed, Stop, StorageBudget, StorageClass,
    ValueLimits,
};

fn bounds(value_occurrences: u64) -> Bounds {
    Bounds::new(
        ValueLimits {
            integer_bits: 8192,
            decimal_digits: 4096,
            scale_expansion: 4096,
            text_input_bytes: 16_384,
            text_scalars: 8192,
            normalized_scalars: 8192,
            unit_edges: 1024,
            value_occurrences,
        },
        Cancel::new(),
    )
}

#[test]
#[trace("FR-385-AC-11", "FR-418-AC-23")]
fn small_json_checked_copy_uses_value_limits_without_polling_or_leasing() {
    use std::sync::{Arc, OnceLock};

    let construction_bounds = bounds(1);
    let owner = StorageBudget::new(StorageClass::Builder, 1 << 20);
    let workspace = StorageBudget::new(StorageClass::Workspace, 0);
    let cancellation = Arc::new(OnceLock::<Cancel>::new());
    let observed = Arc::downgrade(&cancellation);
    let cancel = Cancel::observing(move || {
        observed
            .upgrade()
            .unwrap()
            .get()
            .unwrap()
            .cancel(CancelCause::Requested);
    });
    cancellation.set(cancel.clone()).unwrap();

    for source in ["{}", "[]", r#"{"n":1}"#, "[123456]"] {
        let object = JsonObject::from_json_text(source, &construction_bounds, &owner).unwrap();
        let bytes = source.len() as u64;
        let exact = ValueLimits {
            text_input_bytes: bytes,
            value_occurrences: 1,
            ..*construction_bounds.limits()
        };
        let copied = object
            .checked_copy(&Bounds::new(exact, cancel.clone()), &workspace)
            .unwrap();
        assert_eq!(copied.canonical_text(), source);
        drop(object);
        assert_eq!(owner.live(), 0);
        assert_eq!(workspace.live(), 0);

        for (limit, shorter, needed) in [
            (
                LimitKind::TextInputBytes,
                ValueLimits {
                    text_input_bytes: bytes - 1,
                    ..exact
                },
                bytes,
            ),
            (
                LimitKind::ValueOccurrences,
                ValueLimits {
                    value_occurrences: 0,
                    ..exact
                },
                1,
            ),
        ] {
            assert_eq!(
                copied.checked_copy(&Bounds::new(shorter, cancel.clone()), &workspace),
                Err(Stop::ValueLimit {
                    limit,
                    bound: needed - 1,
                    needed: Needed::Exact(needed),
                })
            );
        }
    }
    assert_eq!(cancel.cause(), None);
}

#[test]
#[trace("FR-385-AC-11", "FR-418-AC-15")]
fn large_json_checked_copy_enforces_and_releases_builder_capacity() {
    let bounds = bounds(1);
    let source_owner = StorageBudget::new(StorageClass::Builder, 1 << 20);
    let object = JsonObject::from_json_text("[1234567]", &bounds, &source_owner).unwrap();
    let bytes = object.canonical_text().len() as u64;

    for bound in [0, bytes - 1] {
        let owner = StorageBudget::new(StorageClass::Builder, bound);
        assert_eq!(
            object.checked_copy(&bounds, &owner),
            Err(Stop::Physical(crate::PhysicalStop::WorkspaceLimit {
                class: StorageClass::Builder,
                bound,
                requested: Needed::Exact(bytes),
            }))
        );
        assert_eq!(owner.live(), 0);
    }

    let owner = StorageBudget::new(StorageClass::Builder, bytes);
    let copy = object.checked_copy(&bounds, &owner).unwrap();
    assert_eq!(copy.canonical_text(), object.canonical_text());
    assert_eq!(owner.live(), copy.retained_bytes() as u64);
    assert_eq!(owner.live(), bytes);
    drop(object);
    assert_eq!(source_owner.live(), 0);
    assert_eq!(owner.live(), bytes);
    drop(copy);
    assert_eq!(owner.live(), 0);
}

#[test]
#[trace("FR-385-AC-11", "FR-418-AC-4")]
fn json_copy_reports_allocation_failure_with_zero_workspace() {
    let bounds = bounds(1);
    let owner = StorageBudget::new(StorageClass::Builder, 1 << 20);
    let object = JsonObject::from_json_text("{}", &bounds, &owner).unwrap();
    let workspace = StorageBudget::new(StorageClass::Workspace, 0);

    let result: Result<JsonObject, Stop> =
        crate::value_traversal::bounded(&bounds, &workspace, |traversal| {
            traversal.native = |_| false;
            object.copy_with_traversal(traversal).map(Ok)
        });
    assert_eq!(
        result,
        Err(Stop::Physical(crate::PhysicalStop::Allocation {
            requested_bytes: 2,
        }))
    );
    assert_eq!(workspace.live(), 0);
    assert_eq!(object.canonical_text(), "{}");
}

#[test]
#[trace("FR-385-AC-11", "FR-418-AC-4")]
fn json_walk_reports_frame_allocation_failure_before_first_event() {
    let bounds = bounds(10);
    let owner = StorageBudget::new(StorageClass::Builder, 1 << 20);
    let workspace = StorageBudget::new(StorageClass::Workspace, 0);
    for source in ["[]", "{}"] {
        let object = JsonObject::from_json_text(source, &bounds, &owner).unwrap();
        let result: Result<(), Stop> = crate::value_traversal::bounded(
            &bounds,
            &workspace,
            |traversal| {
                traversal.native = |_| false;
                crate::operation_result::split(super::builder::walk(
                    object.canonical_text(),
                    &bounds,
                    traversal,
                    &mut |_| panic!("opening event emitted before frame allocation"),
                ))
            },
        );
        assert!(matches!(
            result,
            Err(Stop::Physical(crate::PhysicalStop::Allocation { requested_bytes }))
                if requested_bytes > 0
        ));
    }
    assert_eq!(workspace.live(), 0);
}

#[test]
#[trace("FR-385-AC-11")]
fn canonical_json_cursor_uses_the_retained_property_and_number_order() {
    use JsonEvent::*;
    let bounds = bounds(100);
    let owner = StorageBudget::new(StorageClass::Builder, 1 << 20);
    let workspace = StorageBudget::new(StorageClass::Workspace, 1 << 20);
    let object = JsonObject::from_json_text(
        r#"{"":true,"𐀀":[{"q":"\n\u001f"},-0.0,1.50]}"#,
        &bounds,
        &owner,
    )
    .unwrap();
    let mut events = alloc::vec::Vec::new();
    object
        .walk_canonical(&bounds, &workspace, |event| {
            events.push(event);
            Ok(())
        })
        .unwrap();
    assert_eq!(
        events,
        [
            ObjectStart,
            KeyStart,
            Scalar('𐀀'),
            StringEnd(1),
            ArrayStart,
            ObjectStart,
            KeyStart,
            Scalar('q'),
            StringEnd(1),
            StringStart,
            Scalar('\n'),
            Scalar('\u{1f}'),
            StringEnd(2),
            ObjectEnd(1),
            Number("0"),
            Number("1.5"),
            ArrayEnd(3),
            KeyStart,
            Scalar(''),
            StringEnd(1),
            Boolean(true),
            ObjectEnd(2),
        ]
    );
    assert_eq!(workspace.live(), 0);
    for (source, expected) in [
        ("null", &[Null][..]),
        ("true", &[Boolean(true)]),
        ("false", &[Boolean(false)]),
        ("1e+30", &[Number("1e+30")]),
        (r#""\t""#, &[StringStart, Scalar('\t'), StringEnd(1)]),
    ] {
        let primitive = JsonObject::from_json_text(source, &bounds, &owner).unwrap();
        let mut events = alloc::vec::Vec::new();
        primitive
            .walk_canonical(&bounds, &workspace, |event| {
                events.push(event);
                Ok(())
            })
            .unwrap();
        assert_eq!(events, expected);
        assert_eq!(workspace.live(), 0);
    }
}

#[test]
#[trace("FR-385-AC-11")]
fn canonical_json_cursor_stops_at_the_first_denial_and_releases_frames() {
    use JsonEvent::*;
    let limited = bounds(2);
    let bounds = bounds(100);
    let owner = StorageBudget::new(StorageClass::Builder, 1 << 20);
    let workspace = StorageBudget::new(StorageClass::Workspace, 1 << 20);
    let object = JsonObject::from_json_text("[true,false]", &bounds, &owner).unwrap();
    let mut seen = alloc::vec::Vec::new();
    assert_eq!(
        object.walk_canonical(&limited, &workspace, |event| {
            seen.push(event);
            Ok(())
        }),
        Err(Stop::ValueLimit {
            limit: LimitKind::ValueOccurrences,
            bound: 2,
            needed: Needed::Exact(3),
        })
    );
    assert_eq!(seen, [ArrayStart, Boolean(true)]);
    assert_eq!(workspace.live(), 0);

    let empty = StorageBudget::new(StorageClass::Workspace, 0);
    let depth = 40;
    let nested = alloc::format!("{}true{}", "[".repeat(depth), "]".repeat(depth));
    let nested = JsonObject::from_json_text(&nested, &bounds, &owner).unwrap();
    let mut seen = alloc::vec::Vec::new();
    nested
        .walk_canonical(&bounds, &empty, |event| {
            seen.push(event);
            Ok(())
        })
        .unwrap();
    assert_eq!(seen.len(), depth * 2 + 1);
    assert!(seen[..depth].iter().all(|event| *event == ArrayStart));
    assert_eq!(seen[depth], Boolean(true));
    assert!(seen[depth + 1..].iter().all(|event| *event == ArrayEnd(1)));
    assert_eq!(empty.live(), 0);

    let reason = Stop::Cancelled {
        cause: CancelCause::Deadline,
    };
    let mut seen = 0;
    assert_eq!(
        object.walk_canonical(&bounds, &workspace, |event| {
            assert_eq!(event, ArrayStart);
            seen += 1;
            Err(reason.clone())
        }),
        Err(reason)
    );
    assert_eq!(seen, 1);
    assert_eq!(workspace.live(), 0);

    for text_input_bytes in [0, bounds.limits().text_input_bytes] {
        let cancelled = Bounds::new(
            ValueLimits {
                text_input_bytes,
                value_occurrences: 0,
                ..*bounds.limits()
            },
            Cancel::new(),
        );
        cancelled.cancel().cancel(CancelCause::Requested);
        assert_eq!(
            object.walk_canonical(&cancelled, &workspace, |_| panic!("cancelled on entry")),
            Err(Stop::Cancelled {
                cause: CancelCause::Requested
            })
        );
    }
    let mid_walk = Bounds::new(
        ValueLimits {
            value_occurrences: 1,
            ..*bounds.limits()
        },
        Cancel::new(),
    );
    let mut seen = 0;
    assert_eq!(
        object.walk_canonical(&mid_walk, &workspace, |event| {
            assert_eq!(event, ArrayStart);
            seen += 1;
            mid_walk.cancel().cancel(CancelCause::Requested);
            Ok(())
        }),
        Err(Stop::Cancelled {
            cause: CancelCause::Requested
        })
    );
    assert_eq!(seen, 1);
    assert_eq!(workspace.live(), 0);
}
