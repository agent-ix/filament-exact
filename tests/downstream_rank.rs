// SPDX-License-Identifier: AGPL-3.0-or-later
//! Exercise ranking from outside the kernel with a downstream identity type.

use filament_exact::{
    Bounds, Cancel, CancelCause, Needed, NodeRankTable, PhysicalStop, RankedNode, RankedSegment,
    Stop, StorageBudget, StorageClass, ValueLimits,
};
use ix_trace_rs::trace;

struct ExternalNode {
    package: &'static str,
    path: Vec<Segment>,
    ordinal: u64,
    cancel_on_segments: Option<Cancel>,
}

enum Segment {
    Name(&'static str),
    Index(u64),
    LeafAtChildKind(&'static str),
    Child(Box<ExternalNode>),
    Tail,
}

struct Segments<'a>(std::slice::Iter<'a, Segment>);

impl<'a> Iterator for Segments<'a> {
    type Item = RankedSegment<'a, ExternalNode>;

    fn next(&mut self) -> Option<Self::Item> {
        Some(match self.0.next()? {
            Segment::Name(text) => RankedSegment::Leaf {
                kind: 0,
                text,
                number: 0,
            },
            Segment::Index(number) => RankedSegment::Leaf {
                kind: 1,
                text: "",
                number: *number,
            },
            Segment::LeafAtChildKind(text) => RankedSegment::Leaf {
                kind: 2,
                text,
                number: 0,
            },
            Segment::Child(node) => RankedSegment::Child(node),
            Segment::Tail => RankedSegment::Leaf {
                kind: 3,
                text: "",
                number: 0,
            },
        })
    }
}

impl RankedNode for ExternalNode {
    const CHILD_KIND: u8 = 2;
    type Segments<'a> = Segments<'a>;

    fn package(&self) -> &str {
        self.package
    }

    fn ordinal(&self) -> u64 {
        self.ordinal
    }

    fn segments(&self) -> Self::Segments<'_> {
        if let Some(cancel) = &self.cancel_on_segments {
            cancel.cancel(CancelCause::Requested);
        }
        Segments(self.path.iter())
    }

    fn sharing_address(&self) -> *const () {
        std::ptr::from_ref(self).cast()
    }
}

fn node(package: &'static str, path: Vec<Segment>, ordinal: u64) -> ExternalNode {
    ExternalNode {
        package,
        path,
        ordinal,
        cancel_on_segments: None,
    }
}

fn nested(ordinal: u64) -> ExternalNode {
    node("foreign", vec![Segment::Name("nested")], ordinal)
}

fn parent(ordinal: u64) -> ExternalNode {
    node("p", vec![Segment::Child(Box::new(nested(ordinal)))], 0)
}

fn bounds(cancel: Cancel) -> Bounds {
    // All external identities in these fixtures are already within these limits.
    Bounds::new(
        ValueLimits {
            integer_bits: 128,
            decimal_digits: 64,
            scale_expansion: 64,
            text_input_bytes: 128,
            text_scalars: 128,
            normalized_scalars: 128,
            unit_edges: 128,
            value_occurrences: 128,
        },
        cancel,
    )
}

#[test]
#[trace("TC-967", "FR-389-AC-16", "FR-389-AC-17", "FR-389-AC-18")]
fn downstream_identity_ranks_by_component_order() {
    // Component order places the two foreign nested identities first,
    // followed by these roots in their listed order.
    let roots = [
        node("p", vec![Segment::Name("alpha")], 0),
        node("p", vec![Segment::Name("alpha")], 1),
        node("p", vec![Segment::Name("alpha"), Segment::Index(0)], 0),
        node("p", vec![Segment::Index(0)], 0),
        node("p", vec![Segment::Index(2)], 0),
        node("p", vec![Segment::LeafAtChildKind("leaf")], 0),
        parent(0),
        parent(1),
        node("p", vec![Segment::Tail], 0),
    ];
    let equal_parent = parent(0);
    let probe = parent(0);
    let missing = parent(2);
    let bounds = bounds(Cancel::new());
    let storage = StorageBudget::new(StorageClass::Retained, 16_384);
    let table = NodeRankTable::build_bounded(
        roots.iter().rev().chain(std::iter::once(&equal_parent)),
        roots.len() + 4,
        &bounds,
        &storage,
    )
    .unwrap();

    assert_eq!(table.len(), roots.len() + 2);
    assert_eq!(
        table.rank_probe_bounded(&nested(0), &bounds, &storage),
        Ok(Some(0))
    );
    assert_eq!(
        table.rank_probe_bounded(&nested(1), &bounds, &storage),
        Ok(Some(1))
    );
    for (offset, root) in roots.iter().enumerate() {
        assert_eq!(table.rank_index(root), Some(offset + 2));
    }
    assert_eq!(table.rank_index(&equal_parent), Some(8));
    assert_eq!(table.rank_index(&probe), None);
    let retained = storage.live();
    assert!(retained > 0);
    assert_eq!(
        table.rank_probe_bounded(&probe, &bounds, &storage),
        Ok(Some(8))
    );
    assert_eq!(
        table.rank_probe_bounded(&missing, &bounds, &storage),
        Ok(None)
    );
    table.with_ranks(|ranks| {
        assert_eq!(
            ranks
                .rank_probe_bounded(&probe, &bounds, &storage)
                .unwrap()
                .unwrap()
                .index(),
            8
        );
    });
    assert_eq!(
        storage.live(),
        retained,
        "probe worklists release on completion"
    );
    drop(table);
    assert_eq!(storage.live(), 0);
}

#[test]
#[trace("TC-967", "FR-389-AC-18", "FR-418-AC-15", "FR-421-AC-1")]
fn downstream_rank_storage_and_stops_preserve_ownership() {
    let root = parent(0);
    let other = parent(1);
    let independent = parent(0);
    let active = bounds(Cancel::new());
    let storage = StorageBudget::new(StorageClass::Workspace, 16_384);
    let table = NodeRankTable::build_bounded([&root, &other], 4, &active, &storage).unwrap();
    let retained = storage.live();
    assert!(retained > 0);

    // The pre-reserved table blocks cannot also hold traversal scratch.
    let limited = StorageBudget::new(StorageClass::Workspace, retained);
    assert!(matches!(
        NodeRankTable::build_bounded([&root, &other], 4, &active, &limited),
        Err(Stop::Physical(PhysicalStop::WorkspaceLimit { bound, .. })) if bound == retained
    ));
    assert_eq!(
        limited.live(),
        0,
        "a failed table releases earlier reservations"
    );

    let occupied = storage.reserve(storage.bound() - retained).unwrap();
    assert!(matches!(
        table.rank_probe_bounded(&independent, &active, &storage),
        Err(Stop::Physical(PhysicalStop::WorkspaceLimit { bound, .. })) if bound == storage.bound()
    ));
    assert_eq!(
        storage.live(),
        storage.bound(),
        "failed probe leaves the table and pre-existing lease intact"
    );
    drop(occupied);
    assert_eq!(storage.live(), retained);

    // The first pending-node block fits but the probe needs address storage.
    // Denial must release already admitted probe scratch without changing the table.
    let pending_bytes = (4 * std::mem::size_of::<(&ExternalNode, bool)>()) as u64;
    let partial = StorageBudget::new(StorageClass::Workspace, pending_bytes);
    assert!(matches!(
        table.rank_probe_bounded(&independent, &active, &partial),
        Err(Stop::Physical(PhysicalStop::WorkspaceLimit {
            class: StorageClass::Workspace,
            bound,
            requested: Needed::Exact(needed),
        })) if bound == pending_bytes && needed > pending_bytes
    ));
    assert_eq!(partial.live(), 0);
    assert_eq!(storage.live(), retained);

    let cancelled = Cancel::new();
    cancelled.cancel(CancelCause::Deadline);
    let cancelled = bounds(cancelled);
    let zero = StorageBudget::new(StorageClass::Workspace, 0);
    assert!(matches!(
        NodeRankTable::build_bounded([&root], 1, &cancelled, &zero),
        Err(Stop::Cancelled {
            cause: CancelCause::Deadline
        })
    ));
    assert_eq!(
        table.rank_probe_bounded(&root, &cancelled, &zero),
        Err(Stop::Cancelled {
            cause: CancelCause::Deadline
        })
    );
    assert_eq!(
        table.rank_probe_bounded(&independent, &cancelled, &zero),
        Err(Stop::Cancelled {
            cause: CancelCause::Deadline
        })
    );
    assert_eq!(zero.live(), 0);

    // Cancellation during root iteration rolls back the partially built table.
    let ample = StorageBudget::new(StorageClass::Workspace, 16_384);
    let cancel_build = Cancel::new();
    let build_bounds = bounds(cancel_build.clone());
    let inputs = [&root, &other]
        .into_iter()
        .enumerate()
        .map(|(index, item)| {
            if index == 1 {
                cancel_build.cancel(CancelCause::Requested);
            }
            item
        });
    assert!(matches!(
        NodeRankTable::build_bounded(inputs, 4, &build_bounds, &ample),
        Err(Stop::Cancelled {
            cause: CancelCause::Requested
        })
    ));
    assert_eq!(ample.live(), 0);

    // Cancellation during the probe's nested segment walk releases scratch.
    let cancel_probe = Cancel::new();
    let probe_bounds = bounds(cancel_probe.clone());
    let mut interrupted = parent(0);
    interrupted.cancel_on_segments = Some(cancel_probe);
    assert_eq!(
        table.rank_probe_bounded(&interrupted, &probe_bounds, &storage),
        Err(Stop::Cancelled {
            cause: CancelCause::Requested
        })
    );
    assert_eq!(storage.live(), retained);
    drop(table);
    assert_eq!(storage.live(), 0);
}
