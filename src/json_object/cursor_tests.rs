// SPDX-License-Identifier: AGPL-3.0-or-later

use ix_trace_rs::trace;

use super::{JsonEvent, JsonObject};
use crate::{
    Bounds, Cancel, CancelCause, LimitKind, Needed, PhysicalStop, Stop, StorageBudget,
    StorageClass, ValueLimits,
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
    let primitive = JsonObject::from_json_text("1e+30", &bounds, &owner).unwrap();
    let mut count = 0;
    primitive
        .walk_canonical(&bounds, &workspace, |event| {
            assert_eq!(event, Number("1e+30"));
            count += 1;
            Ok(())
        })
        .unwrap();
    assert_eq!(count, 1);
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
    assert!(matches!(
        object.walk_canonical(&bounds, &empty, |_| panic!("frame must be admitted first")),
        Err(Stop::Physical(PhysicalStop::WorkspaceLimit { .. }))
    ));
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

    bounds.cancel().cancel(CancelCause::Requested);
    assert!(matches!(
        object.walk_canonical(&bounds, &workspace, |_| panic!("cancelled")),
        Err(Stop::Cancelled {
            cause: CancelCause::Requested
        })
    ));
    assert_eq!(workspace.live(), 0);
}
