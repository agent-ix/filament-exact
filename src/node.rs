// SPDX-License-Identifier: AGPL-3.0-or-later
//! Checked semantic node identity.
//!
//! A `NodeKey` carries the structural identity of a node in an admitted package.
//! Its owner, path, and ordinal compare componentwise as QSpec FR-322 specifies.
//! The caller checks that the identity joins its admitted package; this leaf
//! checks only the closed shape and never computes a digest.

use alloc::{string::String, vec::Vec};
use core::{
    alloc::Layout,
    cmp::Ordering,
    fmt,
    hash::{Hash, Hasher},
    sync::atomic::AtomicUsize,
};

use alloc::boxed::Box;
use arrayvec::ArrayVec;
use ix_trace_rs::implements;
use triomphe::Arc;

use crate::identity_copy::{array_bytes, copy_text, retype, IdentityCopyError};
use crate::identity_render::{Plain, Render, RenderSink};
use crate::node_rank::{RankedNode, RankedSegment};

#[cfg(test)]
pub(crate) mod construction_probe {
    use std::cell::Cell;

    #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
    pub(crate) struct Counts {
        pub direct_visits: usize,
        pub direct_moves: usize,
        pub descendant_visits: usize,
        pub descendant_copies: usize,
        pub shallow_clones: usize,
        pub compare_visits: usize,
    }

    std::thread_local! {
        static COUNTS: Cell<Counts> = Cell::new(Counts::default());
    }

    fn update(change: impl FnOnce(&mut Counts)) {
        COUNTS.with(|cell| {
            let mut counts = cell.get();
            change(&mut counts);
            cell.set(counts);
        });
    }

    pub(crate) fn reset() {
        COUNTS.with(|cell| cell.set(Counts::default()));
    }

    pub(crate) fn snapshot() -> Counts {
        COUNTS.with(Cell::get)
    }

    pub(super) fn direct_visit() {
        update(|counts| counts.direct_visits += 1);
    }
    pub(super) fn direct_move() {
        update(|counts| counts.direct_moves += 1);
    }
    pub(super) fn descendant_visit() {
        update(|counts| counts.descendant_visits += 1);
    }
    pub(super) fn descendant_copy() {
        update(|counts| counts.descendant_copies += 1);
    }
    pub(super) fn shallow_clone() {
        update(|counts| counts.shallow_clones += 1);
    }
    pub(super) fn compare_visit() {
        update(|counts| counts.compare_visits += 1);
    }
}

/// The greatest node ordinal admitted by the checked-package V2 schema.
pub const MAX_NODE_ORDINAL: u64 = 9_007_199_254_740_991;

/// Whether `text` is `^[A-Za-z_][A-Za-z0-9_]*$`: the one definition of this
/// character class, which every identifier-shaped field and [`Identifier`]
/// validate against.
pub(crate) fn is_identifier_fixture(text: &str) -> bool {
    let mut bytes = text.bytes();
    bytes
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == b'_')
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

/// Test the exact lexical identifier class under the caller's bounds and cancellation.
pub fn is_identifier(
    text: &str,
    bounds: &crate::Bounds,
    _storage: &crate::StorageBudget,
) -> Result<bool, crate::Stop> {
    bounds.poll()?;
    bounds.check(
        crate::LimitKind::TextInputBytes,
        crate::length_amount(text.len()),
    )?;
    let mut bytes = text.bytes();
    if !bytes
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == b'_')
    {
        return Ok(false);
    }
    for byte in bytes {
        bounds.poll()?;
        if !byte.is_ascii_alphanumeric() && byte != b'_' {
            return Ok(false);
        }
    }
    Ok(true)
}

/// An identifier-shaped name segment (`^[A-Za-z_][A-Za-z0-9_]*$`). An
/// invalid identifier is refused at construction rather than reaching a
/// schema-invalid wire shape.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Identifier(crate::StorageBox<String>);

/// A string that is not `^[A-Za-z_][A-Za-z0-9_]*$`.
#[derive(Clone, Debug, Eq, Hash, PartialEq, thiserror::Error)]
#[error("an identifier is `^[A-Za-z_][A-Za-z0-9_]*$`")]
pub struct InvalidIdentifier;

impl Identifier {
    /// `value` as an identifier, or [`InvalidIdentifier`] if it is not
    /// `^[A-Za-z_][A-Za-z0-9_]*$`.
    pub(crate) fn new(value: impl Into<String>) -> Result<Self, InvalidIdentifier> {
        let value = value.into();
        if is_identifier_fixture(&value) {
            Ok(Self(crate::StorageBox::new(value)))
        } else {
            Err(InvalidIdentifier)
        }
    }

    /// Admit a lexical identifier under the caller's text and storage limits.
    pub fn construct(
        value: String,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        if !is_identifier(&value, bounds, storage)? {
            return Err(crate::Stop::Semantic(
                crate::SemanticStop::InvalidIdentifier,
            ));
        }
        crate::value_traversal::bounded(bounds, storage, |context| {
            crate::operation_result::split(
                crate::identity::retain_identity_text(value, bounds, context).map(Self),
            )
        })
    }

    /// The identifier's own text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// One segment of a structural node path. Text sorts before a nested node id.
#[cfg_attr(any(test, kani), derive(Clone))]
#[derive(Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum PathSegment {
    /// An exact UTF-8 segment, including the empty string where admitted.
    Text(String),
    /// An operand node identity nested in a derived node's path.
    Node(NodeKey),
}

impl PathSegment {
    /// Copy this segment, refusing if any storage reservation fails.
    pub(crate) fn try_clone(&self) -> Result<Self, InvalidNodeKey> {
        self.try_clone_legacy_with(&mut |_| Ok(()))
    }

    fn try_clone_legacy_with(
        &self,
        before_reserve: &mut impl FnMut(usize) -> Result<(), InvalidNodeKey>,
    ) -> Result<Self, InvalidNodeKey> {
        match self {
            Self::Text(text) => Ok(Self::Text(copy_text_with(text, before_reserve)?)),
            Self::Node(node) => Ok(Self::Node(node.try_clone_legacy_with(before_reserve)?)),
        }
    }
}

fn copy_text_with(
    text: &str,
    before_reserve: &mut impl FnMut(usize) -> Result<(), InvalidNodeKey>,
) -> Result<String, InvalidNodeKey> {
    let mut copy = String::new();
    if !text.is_empty() {
        let requested = text.len();
        before_reserve(requested)?;
        copy.try_reserve_exact(text.len())
            .map_err(|_| InvalidNodeKey::Allocation { requested })?;
        copy.push_str(text);
    }
    Ok(copy)
}

/// A malformed structural node identity.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum InvalidNodeKey {
    /// The owning package has no name.
    #[error("a node identity requires a nonempty package")]
    EmptyPackage,
    /// The structural path has no segment.
    #[error("a node identity requires a nonempty path")]
    EmptyPath,
    /// The ordinal exceeds the checked-package V2 schema maximum.
    #[error("a node ordinal exceeds the checked-package V2 maximum")]
    OrdinalOutOfRange,
    /// Storage for a structural identity could not be reserved; the payload is
    /// the minimum additional byte count passed to that reservation.
    #[error("a structural node identity allocation failed")]
    Allocation {
        /// The minimum additional bytes requested, or `usize::MAX` if unrepresentable.
        requested: usize,
    },
}

/// A policy-aware node-key construction failed at the caller policy or in the kernel.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum NodeKeyConstructionError<PolicyRefusal> {
    /// The caller's original refusal, before the corresponding reservation.
    Policy(PolicyRefusal),
    /// A malformed shape, unrepresentable byte request or native allocation failure.
    Construction(InvalidNodeKey),
}

fn flat_reservation_bytes(count: usize) -> Result<usize, InvalidNodeKey> {
    count
        .checked_mul(core::mem::size_of::<FlatSegment>())
        .ok_or(InvalidNodeKey::Allocation {
            requested: usize::MAX,
        })
}

fn nested_token_count(child_count: usize) -> Result<usize, InvalidNodeKey> {
    child_count
        .checked_add(1)
        .ok_or(InvalidNodeKey::Allocation {
            requested: usize::MAX,
        })
}

fn node_arc_bytes() -> Result<usize, ()> {
    Layout::new::<AtomicUsize>()
        .extend(Layout::new::<NodeData>())
        .map(|(layout, _)| layout.pad_to_align().size())
        .map_err(|_| ())
}

static NEXT_NODE_ID: AtomicUsize = AtomicUsize::new(1);

#[implements("FR-389-AC-13", "FR-389-AC-14")]
fn next_node_id(counter: &AtomicUsize) -> usize {
    counter
        .try_update(
            core::sync::atomic::Ordering::Relaxed,
            core::sync::atomic::Ordering::Relaxed,
            |current| current.checked_add(1),
        )
        .unwrap_or(0)
}

#[implements("FR-389-AC-13", "FR-389-AC-14")]
fn allocate_node_id() -> usize {
    next_node_id(&NEXT_NODE_ID)
}

#[implements("FR-389-AC-13", "FR-389-AC-14")]
fn cache_peer_matches(identity_id: usize, peer_id: usize, other_id: usize) -> bool {
    identity_id != 0 && peer_id != 0 && other_id != 0 && peer_id == other_id
}

/// A structural node identity from an admitted checked package.
///
/// filament:canonical
pub struct NodeKey {
    inner: Arc<NodeData>,
}

impl Clone for NodeKey {
    fn clone(&self) -> Self {
        #[cfg(test)]
        construction_probe::shallow_clone();
        Self {
            inner: self.inner.clone(),
        }
    }
}

struct NodeData {
    /// Process-unique while nonzero; zero disables the equality cache after exhaustion.
    identity_id: usize,
    /// One exact peer whose structural equality was already established.
    equal_peer_id: AtomicUsize,
    package: String,
    path: Vec<FlatSegment>,
    ordinal: u64,
    structural_hash: u64,
    token_count: usize,
    retained_bytes: usize,
    chain_order: Option<ChainOrder>,
    later_chain: Option<LaterChain>,
    drop_frame: Option<Box<DropFrame>>,
}

impl NodeData {
    #[implements("FR-389-AC-13", "FR-389-AC-14")]
    fn is_cached_equal(&self, other: &Self) -> bool {
        let self_peer = self
            .equal_peer_id
            .load(core::sync::atomic::Ordering::Relaxed);
        let other_peer = other
            .equal_peer_id
            .load(core::sync::atomic::Ordering::Relaxed);
        cache_peer_matches(self.identity_id, self_peer, other.identity_id)
            || cache_peer_matches(other.identity_id, other_peer, self.identity_id)
    }

    #[implements("FR-389-AC-13", "FR-389-AC-14")]
    fn remember_equal(&self, other: &Self) {
        if self.identity_id == 0 || other.identity_id == 0 {
            return;
        }
        self.equal_peer_id
            .store(other.identity_id, core::sync::atomic::Ordering::Relaxed);
        other
            .equal_peer_id
            .store(self.identity_id, core::sync::atomic::Ordering::Relaxed);
    }
}

struct CopyFrame<'a> {
    source: &'a NodeKey,
    package: String,
    path: Vec<FlatSegment>,
    next: usize,
}

// One repeated text prefix followed by a nested node. The first wrapper is
// retained so independently built chains can compare their prefixes exactly.
struct ChainOrder {
    depth: usize,
    first_wrapper: Option<Arc<NodeData>>,
    terminal_order: Ordering,
}

/// One repeated prefix followed by a nested node that is not the wrapper's
/// first, as the last branch of a nested conditional is. The prefix may hold
/// nested nodes, which are the same or equal at every level.
struct LaterChain {
    pivot: usize,
    depth: usize,
    terminal_order: Ordering,
}

#[derive(Debug, Eq, Hash, PartialEq)]
enum FlatSegment {
    Text(String),
    Node(NodeKey),
}

impl Clone for FlatSegment {
    fn clone(&self) -> Self {
        #[cfg(test)]
        construction_probe::descendant_copy();
        match self {
            Self::Text(text) => Self::Text(text.clone()),
            Self::Node(node) => Self::Node(node.clone()),
        }
    }
}

type DropFrame = crate::drop_queue::DropFrame<Vec<FlatSegment>>;
static DROP_QUEUE: crate::drop_queue::DropQueue<Vec<FlatSegment>> =
    crate::drop_queue::DropQueue::new();

impl Drop for NodeData {
    #[implements("FR-418-AC-4", "FR-418-AC-5")]
    fn drop(&mut self) {
        let Some(mut frame) = self.drop_frame.take() else {
            return;
        };
        frame.pending = core::mem::take(&mut self.path);
        DROP_QUEUE.enqueue(frame);
    }
}

/// A borrowed structural node identity. Creating or traversing a view does not allocate.
#[derive(Clone, Copy)]
pub struct NodeKeyView<'a> {
    key: &'a NodeKey,
}

impl<'a> NodeKeyView<'a> {
    /// The exact owning package name.
    pub fn package(self) -> &'a str {
        &self.key.inner.package
    }

    /// The ordinal within the owning package and path.
    pub fn ordinal(self) -> u64 {
        self.key.inner.ordinal
    }

    /// Retain this identity as a shallow, shared `NodeKey` clone.
    #[implements("FR-389-AC-20")]
    pub fn to_owned(self) -> NodeKey {
        self.key.clone()
    }

    /// Iterate over direct path segments without copying nested identities.
    pub fn path(self) -> NodePathIter<'a> {
        #[cfg(test)]
        construction_probe::descendant_visit();
        NodePathIter {
            path: self.key.inner.path.iter(),
        }
    }
}

/// One borrowed direct path segment.
#[derive(Clone, Copy)]
pub enum PathSegmentView<'a> {
    /// Exact borrowed UTF-8 text, including an empty string.
    Text(&'a str),
    /// A borrowed nested node identity.
    Node(NodeKeyView<'a>),
}

/// Allocation-free iterator over a node identity's direct path.
pub struct NodePathIter<'a> {
    path: core::slice::Iter<'a, FlatSegment>,
}

impl<'a> Iterator for NodePathIter<'a> {
    type Item = PathSegmentView<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        match self.path.next()? {
            FlatSegment::Text(text) => {
                #[cfg(test)]
                construction_probe::descendant_visit();
                Some(PathSegmentView::Text(text))
            }
            FlatSegment::Node(node) => {
                #[cfg(test)]
                construction_probe::descendant_visit();
                Some(PathSegmentView::Node(node.view()))
            }
        }
    }
}

#[derive(Ord, PartialOrd, Eq, PartialEq)]
enum ComparePart<'a> {
    Package(&'a str),
    PathEnd,
    Text(&'a str),
    NodeStart,
    Ordinal(u64),
    Done,
}

// The inline frames make the common mixed path a single walk without changing
// the zero-allocation comparison contract. Deeper branching uses the existing
// index-based traversal, which has no depth limit.
const COMPARE_INLINE_DEPTH: usize = 1_024;

#[derive(Clone, Copy)]
struct CompareFrame<'a> {
    node: &'a NodeKey,
    index: usize,
    phase: u8,
}

struct CompareCursor<'a> {
    frames: ArrayVec<CompareFrame<'a>, COMPARE_INLINE_DEPTH>,
    pending_child: Option<&'a NodeKey>,
}

impl<'a> CompareCursor<'a> {
    fn new(node: &'a NodeKey) -> Self {
        let mut frames = ArrayVec::new();
        frames.push(CompareFrame {
            node,
            index: 0,
            phase: 0,
        });
        Self {
            frames,
            pending_child: None,
        }
    }

    fn skip_shared_child(&mut self) {
        self.pending_child = None;
    }

    // None means the inline frames filled; the caller restarts the comparison
    // with the index-based traversal.
    #[implements("FR-418-AC-2")]
    fn next_part<E>(
        &mut self,
        _traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Option<(ComparePart<'a>, Option<&'a NodeKey>)>, crate::OperationError<E>> {
        if let Some(child) = self.pending_child.take() {
            if self.frames.is_full() {
                return Ok(None);
            }
            self.frames.push(CompareFrame {
                node: child,
                index: 0,
                phase: 0,
            });
        }

        loop {
            let Some(frame) = self.frames.last_mut() else {
                return Ok(Some((ComparePart::Done, None)));
            };
            match frame.phase {
                0 => {
                    frame.phase = 1;
                    return Ok(Some((
                        ComparePart::Package(&frame.node.inner.package),
                        None,
                    )));
                }
                1 => match frame.node.inner.path.get(frame.index) {
                    Some(FlatSegment::Text(text)) => {
                        frame.index += 1;
                        return Ok(Some((ComparePart::Text(text), None)));
                    }
                    Some(FlatSegment::Node(child)) => {
                        frame.index += 1;
                        self.pending_child = Some(child);
                        return Ok(Some((ComparePart::NodeStart, Some(child))));
                    }
                    None => frame.phase = 2,
                },
                2 => {
                    frame.phase = 3;
                    return Ok(Some((ComparePart::PathEnd, None)));
                }
                3 => {
                    frame.phase = 4;
                    return Ok(Some((ComparePart::Ordinal(frame.node.inner.ordinal), None)));
                }
                _ => {
                    self.frames.pop();
                }
            }
        }
    }
}

#[cfg(test)]
fn compare_streaming(left: &NodeKey, right: &NodeKey) -> Option<Ordering> {
    crate::value_traversal::permitting(|traversal| {
        compare_streaming_with_traversal(left, right, traversal)
    })
}

#[implements("FR-418-AC-2")]
fn compare_streaming_with_traversal<E>(
    left: &NodeKey,
    right: &NodeKey,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<Option<Ordering>, crate::OperationError<E>> {
    let mut a = CompareCursor::new(left);
    let mut b = CompareCursor::new(right);
    let mut index = 0_usize;
    loop {
        traversal.checkpoint(index)?;
        index = index.wrapping_add(1);
        let Some((left_part, left_child)) = a.next_part(traversal)? else {
            return Ok(None);
        };
        let Some((right_part, right_child)) = b.next_part(traversal)? else {
            return Ok(None);
        };
        let order = compare_parts(&left_part, &right_part, traversal)?;
        if !order.is_eq() || left_part == ComparePart::Done {
            return Ok(Some(order));
        }
        if let (Some(left_child), Some(right_child)) = (left_child, right_child) {
            if Arc::ptr_eq(&left_child.inner, &right_child.inner) {
                a.skip_shared_child();
                b.skip_shared_child();
            }
        }
    }
}

#[implements("FR-418-AC-2")]
fn compare_part_at<'a, E>(
    mut node: &'a NodeKey,
    mut index: usize,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<ComparePart<'a>, crate::OperationError<E>> {
    let mut depth = 0_usize;
    loop {
        traversal.checkpoint(depth)?;
        depth = depth.wrapping_add(1);
        if index == 0 {
            return Ok(ComparePart::Package(&node.inner.package));
        }
        index -= 1;
        let mut descended = false;
        for (position, segment) in node.inner.path.iter().enumerate() {
            traversal.checkpoint(position)?;
            match segment {
                FlatSegment::Text(text) => {
                    if index == 0 {
                        return Ok(ComparePart::Text(text));
                    }
                    index -= 1;
                }
                FlatSegment::Node(child) => {
                    if index == 0 {
                        return Ok(ComparePart::NodeStart);
                    }
                    index -= 1;
                    if index < child.inner.token_count {
                        node = child;
                        descended = true;
                        break;
                    }
                    index -= child.inner.token_count;
                }
            }
        }
        if descended {
            continue;
        }
        return Ok(match index {
            0 => ComparePart::PathEnd,
            1 => ComparePart::Ordinal(node.inner.ordinal),
            _ => ComparePart::Done,
        });
    }
}

fn largest_matching_child<'a>(
    left: &'a NodeKey,
    right: &'a NodeKey,
) -> Option<(usize, &'a NodeKey, &'a NodeKey)> {
    crate::value_traversal::permitting(|traversal| {
        largest_matching_child_with_traversal(left, right, traversal)
    })
}

#[implements("FR-418-AC-2")]
fn largest_matching_child_with_traversal<'a, E>(
    left: &'a NodeKey,
    right: &'a NodeKey,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<Option<(usize, &'a NodeKey, &'a NodeKey)>, crate::OperationError<E>> {
    #[cfg(test)]
    construction_probe::compare_visit();
    let mut largest = None;
    for (index, (left_segment, right_segment)) in
        left.inner.path.iter().zip(&right.inner.path).enumerate()
    {
        traversal.checkpoint(index)?;
        if let (FlatSegment::Node(left_child), FlatSegment::Node(right_child)) =
            (left_segment, right_segment)
        {
            let weight = left_child
                .inner
                .token_count
                .max(right_child.inner.token_count);
            if largest.is_none_or(|(_, _, _, previous_weight)| weight > previous_weight) {
                largest = Some((index, left_child, right_child, weight));
            }
        }
    }
    Ok(largest.map(|(index, left_child, right_child, _)| (index, left_child, right_child)))
}

#[implements("FR-418-AC-1", "FR-418-AC-2", "FR-418-AC-5")]
fn compare_indexed_with_traversal<E>(
    left: &NodeKey,
    right: &NodeKey,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<Ordering, crate::OperationError<E>> {
    if Arc::ptr_eq(&left.inner, &right.inner) {
        return Ok(Ordering::Equal);
    }
    let mut index = 0usize;
    loop {
        traversal.checkpoint(index)?;
        let a = compare_part_at(left, index, traversal)?;
        let b = compare_part_at(right, index, traversal)?;
        let order = compare_parts(&a, &b, traversal)?;
        if order.is_ne() || a == ComparePart::Done {
            return Ok(order);
        }
        index = index
            .checked_add(1)
            .ok_or(crate::IdentityCopyError::Capacity {
                requested: usize::MAX,
            })?;
    }
}
#[implements("FR-418-AC-2")]
fn compare_parts<E>(
    a: &ComparePart<'_>,
    b: &ComparePart<'_>,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<Ordering, crate::OperationError<E>> {
    match (a, b) {
        (ComparePart::Package(a), ComparePart::Package(b))
        | (ComparePart::Text(a), ComparePart::Text(b)) => {
            traversal.bytes(a.as_bytes(), b.as_bytes())
        }
        _ => Ok(a.cmp(b)),
    }
}

impl NodeKey {
    /// Compare the original borrowed identity through the caller's work and
    /// native-storage policy, preserving the native order and typed refusal.

    #[implements("FR-418-AC-1", "FR-418-AC-2", "FR-418-AC-5", "FR-418-AC-6")]
    pub(crate) fn compare_with_traversal<E>(
        &self,
        other: &Self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Ordering, crate::OperationError<E>> {
        compare_structural_descent_with_traversal(self, other, true, traversal)
    }
}

#[implements("FR-418-AC-2")]
fn path_segments_order<E>(
    left: &[FlatSegment],
    right: &[FlatSegment],
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<Ordering, crate::OperationError<E>> {
    for (index, (left_segment, right_segment)) in left.iter().zip(right).enumerate() {
        traversal.checkpoint(index)?;
        let order = match (left_segment, right_segment) {
            (FlatSegment::Text(a), FlatSegment::Text(b)) => {
                traversal.bytes(a.as_bytes(), b.as_bytes())?
            }
            (FlatSegment::Text(_), FlatSegment::Node(_)) => Ordering::Less,
            (FlatSegment::Node(_), FlatSegment::Text(_)) => Ordering::Greater,
            (FlatSegment::Node(a), FlatSegment::Node(b)) => {
                compare_indexed_with_traversal(a, b, traversal)?
            }
        };
        if !order.is_eq() {
            return Ok(order);
        }
    }
    Ok(left.len().cmp(&right.len()))
}

fn first_nested(path: &[FlatSegment]) -> Option<(usize, &NodeKey)> {
    path.iter()
        .enumerate()
        .find_map(|(index, segment)| match segment {
            FlatSegment::Node(child) => Some((index, child)),
            FlatSegment::Text(_) => None,
        })
}

fn same_wrapper_prefix(left: &[FlatSegment], right: &[FlatSegment]) -> bool {
    let (Some((left_at, _)), Some((right_at, _))) = (first_nested(left), first_nested(right))
    else {
        return false;
    };
    left_at == right_at
        && left[..left_at]
            .iter()
            .zip(&right[..right_at])
            .all(|(a, b)| matches!((a, b), (FlatSegment::Text(a), FlatSegment::Text(b)) if a == b))
}

// The terminal has no matching wrapper at this level. A difference before
// the wrapper's nested child decides the order without reading that child.
fn terminal_before_nested(
    terminal: &NodeKey,
    package: &str,
    path: &[FlatSegment],
    nested_at: usize,
) -> Option<Ordering> {
    let package_order = terminal.inner.package.as_str().cmp(package);
    if !package_order.is_eq() {
        return Some(package_order);
    }
    for (index, wrapper) in path.iter().enumerate().take(nested_at + 1) {
        let Some(segment) = terminal.inner.path.get(index) else {
            return Some(Ordering::Less);
        };
        let order = match (segment, wrapper) {
            (FlatSegment::Text(a), FlatSegment::Text(b)) => a.cmp(b),
            (FlatSegment::Node(_), FlatSegment::Text(_)) => Ordering::Greater,
            (FlatSegment::Text(_), FlatSegment::Node(_)) => Ordering::Less,
            (FlatSegment::Node(_), FlatSegment::Node(_)) => return None,
        };
        if !order.is_eq() {
            return Some(order);
        }
    }
    None
}

fn chain_order(package: &str, path: &[FlatSegment]) -> Option<ChainOrder> {
    let (nested_at, child) = first_nested(path)?;
    if let Some(child_chain) = &child.inner.chain_order {
        let first = child_chain.first_wrapper.as_deref().unwrap_or(&child.inner);
        if child.inner.package == package && same_wrapper_prefix(path, &first.path) {
            return Some(ChainOrder {
                depth: child_chain.depth.checked_add(1)?,
                first_wrapper: Some(
                    child_chain
                        .first_wrapper
                        .as_ref()
                        .cloned()
                        .unwrap_or_else(|| child.inner.clone()),
                ),
                terminal_order: child_chain.terminal_order,
            });
        }
    }
    let terminal_order = terminal_before_nested(child, package, path, nested_at)?;
    Some(ChainOrder {
        depth: 1,
        first_wrapper: None,
        terminal_order,
    })
}

/// The retained size up to which two nested nodes in a chain's prefix are
/// compared. Larger ones match only when shared or already known equal, so
/// building a chain costs the same whatever its operands hold.
const PREFIX_NODE_BYTES: usize = 4096;

/// How many levels below a new wrapper are read for the end of its chain.
const CHAIN_LOOKAHEAD: usize = 8;

/// The order of two nodes in a prefix, when it is decided within a fixed
/// amount of work.
#[implements("FR-389-AC-13", "FR-389-AC-14")]
fn prefix_node_order(left: &NodeKey, right: &NodeKey) -> Option<Ordering> {
    if Arc::ptr_eq(&left.inner, &right.inner) || left.inner.is_cached_equal(&right.inner) {
        return Some(Ordering::Equal);
    }
    (left.retained_bytes() <= PREFIX_NODE_BYTES && right.retained_bytes() <= PREFIX_NODE_BYTES)
        .then(|| compare_structural_descent(left, right, true))
}

/// What a node is to a wrapper that holds its chain at `pivot`.
enum ChainLevel {
    /// A wrapper with the same package and the same segments before `pivot`.
    Wrapper,
    /// The end of the chain, ordered before `pivot` is read.
    Terminal(Ordering),
    /// A nested node before `pivot` is too large to compare here.
    Undecided,
}

#[implements("FR-389-AC-13", "FR-389-AC-14")]
fn chain_level<E>(
    node: &NodeData,
    package: &str,
    path: &[FlatSegment],
    pivot: usize,
    action: &mut impl FnMut(ConstructionAction) -> Result<(), E>,
) -> Result<ChainLevel, E> {
    let order = controlled_text_order(&node.package, package, action)?;
    if order.is_ne() {
        return Ok(ChainLevel::Terminal(order));
    }
    for (index, wrapper) in path.iter().enumerate().take(pivot + 1) {
        action(ConstructionAction::Poll)?;
        let order = match (node.path.get(index), wrapper) {
            (None, _) => Ordering::Less,
            (Some(FlatSegment::Text(a)), FlatSegment::Text(b)) => {
                controlled_text_order(a, b, action)?
            }
            (Some(FlatSegment::Node(_)), FlatSegment::Text(_)) => Ordering::Greater,
            (Some(FlatSegment::Text(_)), FlatSegment::Node(_)) => Ordering::Less,
            (Some(FlatSegment::Node(_)), FlatSegment::Node(_)) if index == pivot => {
                return Ok(ChainLevel::Wrapper)
            }
            (Some(FlatSegment::Node(a)), FlatSegment::Node(b)) => match prefix_node_order(a, b) {
                Some(order) => order,
                None => return Ok(ChainLevel::Undecided),
            },
        };
        if order.is_ne() {
            return Ok(ChainLevel::Terminal(order));
        }
    }
    Ok(ChainLevel::Undecided)
}

/// The nested operand a later chain follows: the largest after the first. A
/// chain's own operand holds every shared operand beside it, so it is the
/// largest from the second level on.
#[implements("FR-389-AC-14")]
fn later_pivot<'a, E>(
    path: &'a [FlatSegment],
    action: &mut impl FnMut(ConstructionAction) -> Result<(), E>,
) -> Result<Option<(usize, &'a NodeKey)>, E> {
    let mut first = true;
    let mut largest: Option<(usize, &NodeKey)> = None;
    for (index, segment) in path.iter().enumerate() {
        action(ConstructionAction::Poll)?;
        let FlatSegment::Node(child) = segment else {
            continue;
        };
        if core::mem::take(&mut first) {
            continue;
        }
        if largest.is_none_or(|(_, held)| child.inner.token_count > held.inner.token_count) {
            largest = Some((index, child));
        }
    }
    Ok(largest)
}

/// The chain a node of `package` and `path` heads at a nested operand after
/// its first one, or `None` when its end is not found within fixed work.
#[implements("FR-389-AC-13", "FR-389-AC-14")]
fn later_chain<E>(
    package: &str,
    path: &[FlatSegment],
    action: &mut impl FnMut(ConstructionAction) -> Result<(), E>,
) -> Result<Option<LaterChain>, E> {
    let Some((pivot, mut child)) = later_pivot(path, action)? else {
        return Ok(None);
    };
    for depth in 1..=CHAIN_LOOKAHEAD {
        match chain_level(&child.inner, package, path, pivot, action)? {
            ChainLevel::Undecided => return Ok(None),
            ChainLevel::Terminal(terminal_order) => {
                return Ok(Some(LaterChain {
                    pivot,
                    depth,
                    terminal_order,
                }))
            }
            ChainLevel::Wrapper => {}
        }
        if let Some(chain) = &child.inner.later_chain {
            if chain.pivot == pivot {
                return Ok(depth.checked_add(chain.depth).map(|depth| LaterChain {
                    pivot,
                    depth,
                    terminal_order: chain.terminal_order,
                }));
            }
        }
        let Some(FlatSegment::Node(next)) = child.inner.path.get(pivot) else {
            return Ok(None);
        };
        child = next;
    }
    Ok(None)
}

/// The order of two heads of one chain shape at different depths: the shallower
/// chain's end meets a wrapper of the deeper one.
#[implements("FR-389-AC-13", "FR-389-AC-14")]
fn later_chain_order(left: &NodeData, right: &NodeData) -> Option<Ordering> {
    let (Some(a), Some(b)) = (&left.later_chain, &right.later_chain) else {
        return None;
    };
    if a.pivot != b.pivot || a.depth == b.depth {
        return None;
    }
    let Ok(level) = chain_level(left, &right.package, &right.path, a.pivot, &mut |_| {
        Ok::<_, core::convert::Infallible>(())
    });
    matches!(level, ChainLevel::Wrapper).then(|| {
        if a.depth < b.depth {
            a.terminal_order
        } else {
            b.terminal_order.reverse()
        }
    })
}

#[cfg(test)]
fn compare_structural(self_key: &NodeKey, other: &NodeKey) -> Ordering {
    compare_structural_with_cache(self_key, other, false)
}

#[implements("FR-389-AC-13", "FR-389-AC-14")]
fn compare_structural_cached(self_key: &NodeKey, other: &NodeKey) -> Ordering {
    compare_structural_with_cache(self_key, other, true)
}

#[implements("FR-389-AC-13", "FR-389-AC-14")]
fn compare_structural_with_cache(
    self_key: &NodeKey,
    other: &NodeKey,
    use_equal_cache: bool,
) -> Ordering {
    let order = compare_structural_descent(self_key, other, use_equal_cache);
    if use_equal_cache && order.is_eq() {
        remember_descended_equal(self_key, other);
    }
    order
}

/// After an equal result every pair on the descent is equal: leave each in the
/// peer cache so a later comparison of a shallower key ends at the first
/// cached pair instead of walking the chain again. Allocation-free: it follows
/// the same largest-aligned-child steps as the comparison. The top pair is
/// recorded by the caller.
#[implements("FR-389-AC-14")]
fn remember_descended_equal(self_key: &NodeKey, other: &NodeKey) {
    let mut left = self_key;
    let mut right = other;
    while let Some((_, left_child, right_child)) = largest_matching_child(left, right) {
        if Arc::ptr_eq(&left_child.inner, &right_child.inner)
            || left_child.inner.is_cached_equal(&right_child.inner)
        {
            // The comparison stopped here; everything below is already known.
            break;
        }
        left_child.inner.remember_equal(&right_child.inner);
        left = left_child;
        right = right_child;
    }
}

#[implements("FR-389-AC-13", "FR-389-AC-14")]
fn compare_structural_descent(
    self_key: &NodeKey,
    other: &NodeKey,
    use_equal_cache: bool,
) -> Ordering {
    crate::value_traversal::permitting(|traversal| {
        compare_structural_descent_with_traversal(self_key, other, use_equal_cache, traversal)
    })
}

#[implements("FR-418-AC-1", "FR-418-AC-2", "FR-418-AC-5")]
fn compare_structural_descent_with_traversal<E>(
    self_key: &NodeKey,
    other: &NodeKey,
    use_equal_cache: bool,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<Ordering, crate::OperationError<E>> {
    if Arc::ptr_eq(&self_key.inner, &other.inner) {
        return Ok(Ordering::Equal);
    }
    // Descend the largest aligned child as a tail step. Earlier path
    // segments sort before it; later segments and the ordinal sort after
    // it. Only the deepest differing deferred order is retained.
    let mut left = self_key;
    let mut right = other;
    let mut deferred_order = Ordering::Equal;
    let mut depth = 0_usize;
    loop {
        traversal.checkpoint(depth)?;
        depth = depth.wrapping_add(1);
        if use_equal_cache && left.inner.is_cached_equal(&right.inner) {
            return Ok(deferred_order);
        }
        let Some((index, left_child, right_child)) =
            largest_matching_child_with_traversal(left, right, traversal)?
        else {
            break;
        };
        let package_order = traversal.bytes(
            left.inner.package.as_bytes(),
            right.inner.package.as_bytes(),
        )?;
        if !package_order.is_eq() {
            return Ok(package_order);
        }
        let prefix_order = path_segments_order(
            &left.inner.path[..index],
            &right.inner.path[..index],
            traversal,
        )?;
        if !prefix_order.is_eq() {
            return Ok(prefix_order);
        }
        let suffix_order = path_segments_order(
            &left.inner.path[index + 1..],
            &right.inner.path[index + 1..],
            traversal,
        )?;
        let local_order = if suffix_order.is_eq() {
            left.inner.ordinal.cmp(&right.inner.ordinal)
        } else {
            suffix_order
        };
        if !local_order.is_eq() {
            deferred_order = local_order;
        }
        left = left_child;
        right = right_child;
        if Arc::ptr_eq(&left.inner, &right.inner) {
            return Ok(deferred_order);
        }
    }
    if let Some(order) = compare_streaming_with_traversal(left, right, traversal)? {
        return Ok(if order.is_eq() { deferred_order } else { order });
    }
    let order = compare_indexed_with_traversal(left, right, traversal)?;
    Ok(if order.is_eq() { deferred_order } else { order })
}

impl Ord for NodeKey {
    #[implements("FR-389-AC-13", "FR-389-AC-14", "FR-389-AC-20")]
    fn cmp(&self, other: &Self) -> Ordering {
        if Arc::ptr_eq(&self.inner, &other.inner) {
            return Ordering::Equal;
        }
        if self.inner.is_cached_equal(&other.inner) {
            return Ordering::Equal;
        }
        if self.inner.package == other.inner.package {
            if let (Some(left), Some(right)) = (&self.inner.chain_order, &other.inner.chain_order) {
                let left_wrapper = left.first_wrapper.as_deref().unwrap_or(&self.inner);
                let right_wrapper = right.first_wrapper.as_deref().unwrap_or(&other.inner);
                if left.depth != right.depth
                    && same_wrapper_prefix(&left_wrapper.path, &right_wrapper.path)
                {
                    return if left.depth < right.depth {
                        left.terminal_order
                    } else {
                        right.terminal_order.reverse()
                    };
                }
            }
        }
        if let Some(order) = later_chain_order(&self.inner, &other.inner) {
            return order;
        }
        let order = compare_structural_cached(self, other);
        if order.is_eq() {
            self.inner.remember_equal(&other.inner);
        }
        order
    }
}

impl PartialEq for NodeKey {
    #[implements("FR-389-AC-13", "FR-389-AC-14", "FR-389-AC-20")]
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
            || (self.inner.structural_hash == other.inner.structural_hash
                && self.cmp(other).is_eq())
    }
}

impl Eq for NodeKey {}

impl Hash for NodeKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.inner.structural_hash.hash(state);
    }
}

struct StructuralHasher(u64);

impl Hasher for StructuralHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.0 ^= u64::from(*byte);
            self.0 = self.0.wrapping_mul(0x100_0000_01b3);
        }
    }
}

fn structural_hash(package: &str, path: &[FlatSegment], ordinal: u64) -> u64 {
    let mut hasher = StructuralHasher(0xcbf2_9ce4_8422_2325);
    0_u8.hash(&mut hasher);
    package.hash(&mut hasher);
    for segment in path {
        match segment {
            FlatSegment::Text(text) => {
                2_u8.hash(&mut hasher);
                text.hash(&mut hasher);
            }
            FlatSegment::Node(node) => {
                3_u8.hash(&mut hasher);
                node.inner.structural_hash.hash(&mut hasher);
            }
        }
    }
    1_u8.hash(&mut hasher);
    4_u8.hash(&mut hasher);
    ordinal.hash(&mut hasher);
    hasher.finish()
}

/// Every live child has already computed its retained size. Count shared
/// occurrences conservatively, without a later graph walk or scratch allocation.
fn retained_node_bytes(
    package: &String,
    path: &Vec<FlatSegment>,
    chain: Option<&ChainOrder>,
) -> usize {
    let mut bytes = node_arc_bytes()
        .unwrap_or(usize::MAX)
        .saturating_add(package.capacity())
        .saturating_add(
            path.capacity()
                .saturating_mul(core::mem::size_of::<FlatSegment>()),
        )
        .saturating_add(core::mem::size_of::<DropFrame>());
    for segment in path {
        bytes = bytes.saturating_add(match segment {
            FlatSegment::Text(text) => text.capacity(),
            FlatSegment::Node(child) => child.retained_bytes(),
        });
    }
    if let Some(first) = chain.and_then(|order| order.first_wrapper.as_ref()) {
        bytes = bytes.saturating_add(first.retained_bytes);
    }
    bytes
}

impl PartialOrd for NodeKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

enum ConstructionAction {
    Poll,
    Reserve(usize),
}

fn controlled_text_order<E>(
    left: &str,
    right: &str,
    action: &mut impl FnMut(ConstructionAction) -> Result<(), E>,
) -> Result<Ordering, E> {
    for (a, b) in left.bytes().zip(right.bytes()) {
        action(ConstructionAction::Poll)?;
        let order = a.cmp(&b);
        if order.is_ne() {
            return Ok(order);
        }
    }
    Ok(left.len().cmp(&right.len()))
}

fn controlled_chain_order<E>(
    package: &str,
    path: &[FlatSegment],
    action: &mut impl FnMut(ConstructionAction) -> Result<(), E>,
) -> Result<Option<ChainOrder>, E> {
    let mut nested = None;
    for (index, segment) in path.iter().enumerate() {
        action(ConstructionAction::Poll)?;
        if let FlatSegment::Node(child) = segment {
            nested = Some((index, child));
            break;
        }
    }
    let Some((nested_at, child)) = nested else {
        return Ok(None);
    };
    if let Some(chain) = &child.inner.chain_order {
        let first = chain.first_wrapper.as_deref().unwrap_or(&child.inner);
        if controlled_text_order(&child.inner.package, package, action)?.is_eq() {
            let mut matching = true;
            for index in 0..=nested_at {
                action(ConstructionAction::Poll)?;
                match (path.get(index), first.path.get(index)) {
                    (Some(FlatSegment::Text(a)), Some(FlatSegment::Text(b)))
                        if index < nested_at =>
                    {
                        if controlled_text_order(a, b, action)?.is_ne() {
                            matching = false;
                            break;
                        }
                    }
                    (Some(FlatSegment::Node(_)), Some(FlatSegment::Node(_)))
                        if index == nested_at => {}
                    _ => {
                        matching = false;
                        break;
                    }
                }
            }
            if matching {
                return Ok(chain.depth.checked_add(1).map(|depth| ChainOrder {
                    depth,
                    first_wrapper: Some(
                        chain
                            .first_wrapper
                            .as_ref()
                            .cloned()
                            .unwrap_or_else(|| child.inner.clone()),
                    ),
                    terminal_order: chain.terminal_order,
                }));
            }
        }
    }
    let order = controlled_text_order(&child.inner.package, package, action)?;
    if order.is_ne() {
        return Ok(Some(ChainOrder {
            depth: 1,
            first_wrapper: None,
            terminal_order: order,
        }));
    }
    for (index, wrapper) in path.iter().enumerate().take(nested_at + 1) {
        action(ConstructionAction::Poll)?;
        let order = match (child.inner.path.get(index), wrapper) {
            (None, _) => Ordering::Less,
            (Some(FlatSegment::Text(a)), FlatSegment::Text(b)) => {
                controlled_text_order(a, b, action)?
            }
            (Some(FlatSegment::Node(_)), FlatSegment::Text(_)) => Ordering::Greater,
            (Some(FlatSegment::Text(_)), FlatSegment::Node(_)) => Ordering::Less,
            (Some(FlatSegment::Node(_)), FlatSegment::Node(_)) => return Ok(None),
        };
        if order.is_ne() {
            return Ok(Some(ChainOrder {
                depth: 1,
                first_wrapper: None,
                terminal_order: order,
            }));
        }
    }
    Ok(None)
}

struct ControlledHasher<'a, C, E> {
    inner: StructuralHasher,
    action: &'a mut C,
    error: Option<E>,
}

impl<C, E> Hasher for ControlledHasher<'_, C, E>
where
    C: FnMut(ConstructionAction) -> Result<(), E>,
{
    fn finish(&self) -> u64 {
        self.inner.finish()
    }
    fn write(&mut self, bytes: &[u8]) {
        if self.error.is_some() {
            return;
        }
        for byte in bytes {
            if let Err(error) = (self.action)(ConstructionAction::Poll) {
                self.error = Some(error);
                return;
            }
            self.inner.write(core::slice::from_ref(byte));
        }
    }
}

fn controlled_structural_hash<C, E>(
    package: &str,
    path: &[FlatSegment],
    ordinal: u64,
    action: &mut C,
) -> Result<u64, E>
where
    C: FnMut(ConstructionAction) -> Result<(), E>,
{
    let mut hasher = ControlledHasher {
        inner: StructuralHasher(0xcbf2_9ce4_8422_2325),
        action,
        error: None,
    };
    0_u8.hash(&mut hasher);
    package.hash(&mut hasher);
    for segment in path {
        if let Some(error) = hasher.error.take() {
            return Err(error);
        }
        match segment {
            FlatSegment::Text(text) => {
                2_u8.hash(&mut hasher);
                text.hash(&mut hasher);
            }
            FlatSegment::Node(node) => {
                3_u8.hash(&mut hasher);
                node.inner.structural_hash.hash(&mut hasher);
            }
        }
    }
    1_u8.hash(&mut hasher);
    4_u8.hash(&mut hasher);
    ordinal.hash(&mut hasher);
    if let Some(error) = hasher.error.take() {
        return Err(error);
    }
    Ok(hasher.finish())
}

impl NodeKey {
    /// Heap bytes retained by this key and the structural nodes it reaches.
    /// Shared nodes are counted at every occurrence, making this an upper
    /// bound when chains share storage.
    #[implements("FR-379-AC-8")]
    pub(crate) fn retained_bytes(&self) -> usize {
        self.inner.retained_bytes
    }

    /// Carry a node identity already admitted by the caller. This checks its
    /// closed shape, but does not resolve the node against a package.
    pub(crate) fn new(
        package: impl Into<String>,
        path: Vec<PathSegment>,
        ordinal: u64,
    ) -> Result<Self, InvalidNodeKey> {
        Self::try_new(package.into(), path, ordinal)
    }

    /// Carry an already owned structural node identity, refusing failed storage
    /// reservations separately from invalid shape. The caller owns any fallible
    /// copy needed to obtain the package string and path before this call.
    pub(crate) fn try_new(
        package: String,
        path: Vec<PathSegment>,
        ordinal: u64,
    ) -> Result<Self, InvalidNodeKey> {
        Self::try_new_with(package, path, ordinal, &mut |_| {
            Ok::<(), core::convert::Infallible>(())
        })
        .map_err(|error| match error {
            NodeKeyConstructionError::Policy(never) => match never {},
            NodeKeyConstructionError::Construction(error) => error,
        })
    }

    /// Construct a key from already owned components, presenting each internal
    /// reservation's minimum additional payload bytes to `before_reserve` first.
    /// A caller refusal remains distinct from invalid shape and native allocation
    /// failure; package and path input allocations belong to the caller.
    #[implements("FR-418-AC-4", "FR-418-AC-5", "FR-389-AC-1", "FR-389-AC-7")]
    pub(crate) fn try_new_with<PolicyRefusal>(
        package: String,
        path: Vec<PathSegment>,
        ordinal: u64,
        before_reserve: &mut impl FnMut(usize) -> Result<(), PolicyRefusal>,
    ) -> Result<Self, NodeKeyConstructionError<PolicyRefusal>> {
        Self::construct_controlled(package, path, ordinal, &mut |action| match action {
            ConstructionAction::Poll => Ok(()),
            ConstructionAction::Reserve(bytes) => before_reserve(bytes),
        })
    }

    /// Carry the structural identity with byte-owner admission and shared cancellation.
    pub fn construct(
        package: String,
        path: Vec<PathSegment>,
        ordinal: u64,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        bounds.poll()?;
        if package.is_empty() {
            return Err(crate::Stop::Semantic(crate::SemanticStop::NodeKey(
                InvalidNodeKey::EmptyPackage,
            )));
        }
        if path.is_empty() {
            return Err(crate::Stop::Semantic(crate::SemanticStop::NodeKey(
                InvalidNodeKey::EmptyPath,
            )));
        }
        if ordinal > MAX_NODE_ORDINAL {
            return Err(crate::Stop::Semantic(crate::SemanticStop::NodeKey(
                InvalidNodeKey::OrdinalOutOfRange,
            )));
        }
        bounds.check(
            crate::LimitKind::TextInputBytes,
            crate::length_amount(package.len()),
        )?;
        let source = storage.reserve(
            crate::length_amount(path.capacity())
                .checked_mul(core::mem::size_of::<PathSegment>() as u64)
                .ok_or(crate::Stop::Physical(crate::PhysicalStop::Capacity {
                    requested: crate::Needed::Unrepresentable,
                }))?,
        )?;
        let mut lease = storage.reserve(crate::length_amount(package.capacity()))?;
        for segment in &path {
            bounds.poll()?;
            if let PathSegment::Text(text) = segment {
                bounds.check(
                    crate::LimitKind::TextInputBytes,
                    crate::length_amount(text.len()),
                )?;
                let next = storage.reserve(crate::length_amount(text.capacity()))?;
                lease.merge(next).expect("same node storage owner");
            }
        }
        Self::construct_admitted_storage(
            package,
            path,
            ordinal,
            bounds,
            storage,
            Some(source),
            Some(lease),
        )
    }

    pub(crate) fn construct_admitted_storage(
        package: String,
        path: Vec<PathSegment>,
        ordinal: u64,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
        _source: Option<crate::StorageLease>,
        text_storage: Option<crate::StorageLease>,
    ) -> Result<Self, crate::Stop> {
        let mut lease = match text_storage {
            Some(lease) => lease,
            None => storage.reserve(0)?,
        };
        let mut key = Self::construct_controlled(package, path, ordinal, &mut |action| -> Result<
            (),
            crate::Stop,
        > {
            bounds.poll()?;
            if let ConstructionAction::Reserve(bytes) = action {
                let next = storage.reserve(crate::length_amount(bytes))?;
                lease.merge(next).expect("same node storage owner");
            }
            Ok(())
        })
        .map_err(|error| match error {
            NodeKeyConstructionError::Policy(stop) => stop,
            NodeKeyConstructionError::Construction(InvalidNodeKey::Allocation {
                requested: usize::MAX,
            }) => crate::Stop::Physical(crate::PhysicalStop::Capacity {
                requested: crate::Needed::Unrepresentable,
            }),
            NodeKeyConstructionError::Construction(InvalidNodeKey::Allocation { requested }) => {
                crate::Stop::Physical(crate::PhysicalStop::Allocation {
                    requested_bytes: requested,
                })
            }
            NodeKeyConstructionError::Construction(invalid) => {
                crate::Stop::Semantic(crate::SemanticStop::NodeKey(invalid))
            }
        })?;
        let inner = Arc::get_mut(&mut key.inner).expect("new node has one owner");
        inner.drop_frame.as_mut().expect("node frame").storage = Some(lease);
        Ok(key)
    }

    fn construct_controlled<PolicyRefusal>(
        package: String,
        path: Vec<PathSegment>,
        ordinal: u64,
        action: &mut impl FnMut(ConstructionAction) -> Result<(), PolicyRefusal>,
    ) -> Result<Self, NodeKeyConstructionError<PolicyRefusal>> {
        action(ConstructionAction::Poll).map_err(NodeKeyConstructionError::Policy)?;
        if package.is_empty() {
            return Err(NodeKeyConstructionError::Construction(
                InvalidNodeKey::EmptyPackage,
            ));
        }
        if path.is_empty() {
            return Err(NodeKeyConstructionError::Construction(
                InvalidNodeKey::EmptyPath,
            ));
        }
        if ordinal > MAX_NODE_ORDINAL {
            return Err(NodeKeyConstructionError::Construction(
                InvalidNodeKey::OrdinalOutOfRange,
            ));
        }
        let mut token_count = 3_usize;
        for segment in &path {
            action(ConstructionAction::Poll).map_err(NodeKeyConstructionError::Policy)?;
            #[cfg(test)]
            construction_probe::direct_visit();
            let additional = match segment {
                PathSegment::Text(_) => 1,
                PathSegment::Node(node) => nested_token_count(node.inner.token_count)
                    .map_err(NodeKeyConstructionError::Construction)?,
            };
            token_count = token_count.checked_add(additional).ok_or(
                NodeKeyConstructionError::Construction(InvalidNodeKey::Allocation {
                    requested: usize::MAX,
                }),
            )?;
        }
        let requested =
            flat_reservation_bytes(path.len()).map_err(NodeKeyConstructionError::Construction)?;
        action(ConstructionAction::Reserve(requested)).map_err(NodeKeyConstructionError::Policy)?;
        let mut direct = Vec::new();
        direct.try_reserve_exact(path.len()).map_err(|_| {
            NodeKeyConstructionError::Construction(InvalidNodeKey::Allocation { requested })
        })?;
        for segment in path {
            action(ConstructionAction::Poll).map_err(NodeKeyConstructionError::Policy)?;
            #[cfg(test)]
            construction_probe::direct_move();
            direct.push(match segment {
                PathSegment::Text(text) => FlatSegment::Text(text),
                PathSegment::Node(node) => FlatSegment::Node(node),
            });
        }
        let frame_request = core::mem::size_of::<DropFrame>();
        action(ConstructionAction::Reserve(frame_request))
            .map_err(NodeKeyConstructionError::Policy)?;
        let frame = trybox::or_drop(DropFrame {
            pending: Vec::new(),
            next: None,
            storage: None,
        })
        .map_err(|_| {
            NodeKeyConstructionError::Construction(InvalidNodeKey::Allocation {
                requested: frame_request,
            })
        })?;
        let arc_request = node_arc_bytes().map_err(|_| {
            NodeKeyConstructionError::Construction(InvalidNodeKey::Allocation {
                requested: usize::MAX,
            })
        })?;
        action(ConstructionAction::Reserve(arc_request))
            .map_err(NodeKeyConstructionError::Policy)?;
        let structural_hash = controlled_structural_hash(&package, &direct, ordinal, action)
            .map_err(NodeKeyConstructionError::Policy)?;
        let chain_order = controlled_chain_order(&package, &direct, action)
            .map_err(NodeKeyConstructionError::Policy)?;
        let later_chain =
            later_chain(&package, &direct, action).map_err(NodeKeyConstructionError::Policy)?;
        let mut retained_bytes = arc_request
            .saturating_add(package.capacity())
            .saturating_add(
                direct
                    .capacity()
                    .saturating_mul(core::mem::size_of::<FlatSegment>()),
            )
            .saturating_add(frame_request);
        for segment in &direct {
            action(ConstructionAction::Poll).map_err(NodeKeyConstructionError::Policy)?;
            retained_bytes = retained_bytes.saturating_add(match segment {
                FlatSegment::Text(text) => text.capacity(),
                FlatSegment::Node(child) => child.retained_bytes(),
            });
        }
        if let Some(first) = chain_order
            .as_ref()
            .and_then(|order| order.first_wrapper.as_ref())
        {
            retained_bytes = retained_bytes.saturating_add(first.retained_bytes);
        }
        let inner = Arc::try_new(NodeData {
            identity_id: allocate_node_id(),
            equal_peer_id: AtomicUsize::new(0),
            package,
            path: direct,
            ordinal,
            structural_hash,
            token_count,
            retained_bytes,
            chain_order,
            later_chain,
            drop_frame: Some(frame),
        })
        .map_err(|_| {
            NodeKeyConstructionError::Construction(InvalidNodeKey::Allocation {
                requested: arc_request,
            })
        })?;
        Ok(Self { inner })
    }

    /// The exact owning package name.
    pub fn package(&self) -> &str {
        &self.inner.package
    }

    /// The path segments in component order. Nested identities share storage.
    pub(crate) fn path(&self) -> Vec<PathSegment> {
        #[cfg(test)]
        construction_probe::descendant_visit();
        self.inner
            .path
            .iter()
            .map(|segment| match segment {
                FlatSegment::Text(text) => PathSegment::Text(text.clone()),
                FlatSegment::Node(node) => PathSegment::Node(node.clone()),
            })
            .collect()
    }

    /// The ordinal within the owning package and path.
    pub fn ordinal(&self) -> u64 {
        self.inner.ordinal
    }

    /// Borrow the package, ordinal and direct path without constructing an owned path.
    pub fn view(&self) -> NodeKeyView<'_> {
        NodeKeyView { key: self }
    }

    /// Copy this identity with a fallible reservation for every owned string
    /// and flat path token; nested identity depth does not grow the call stack.
    pub(crate) fn try_clone(&self) -> Result<Self, InvalidNodeKey> {
        self.try_clone_legacy_with(&mut |_| Ok(()))
    }

    /// Copy this structural key, presenting each actual additional payload-byte
    /// request to `before_reserve` before attempting its native reservation.
    /// The caller's refusal is returned unchanged inside [`IdentityCopyError::Policy`].
    /// Count and layout incapacity remain distinct from allocator denial.
    pub(crate) fn try_clone_with<E>(
        &self,
        before_reserve: &mut impl FnMut(usize) -> Result<(), E>,
    ) -> Result<Self, IdentityCopyError<E>> {
        self.try_clone_with_native_hook(before_reserve, &mut |_| true)
    }

    #[implements("FR-418-AC-4", "FR-418-AC-5", "FR-389-AC-1", "FR-389-AC-7")]
    fn try_clone_with_native_hook<E>(
        &self,
        before_reserve: &mut impl FnMut(usize) -> Result<(), E>,
        native_reserve: &mut impl FnMut(usize) -> bool,
    ) -> Result<Self, IdentityCopyError<E>> {
        fn make_frame<'a, E>(
            source: &'a NodeKey,
            before_reserve: &mut impl FnMut(usize) -> Result<(), E>,
            native_reserve: &mut impl FnMut(usize) -> bool,
        ) -> Result<CopyFrame<'a>, IdentityCopyError<E>> {
            #[cfg(test)]
            construction_probe::descendant_copy();
            let package = copy_text(&source.inner.package, before_reserve, native_reserve)?;
            let requested = array_bytes::<FlatSegment>(source.inner.path.len()).map_err(retype)?;
            before_reserve(requested).map_err(IdentityCopyError::Policy)?;
            if !native_reserve(requested) {
                return Err(IdentityCopyError::Allocation { requested });
            }
            let mut path = Vec::new();
            path.try_reserve_exact(source.inner.path.len())
                .map_err(|_| IdentityCopyError::Allocation { requested })?;
            Ok(CopyFrame {
                source,
                package,
                path,
                next: 0,
            })
        }

        let mut stack = Vec::new();
        let first = make_frame(self, before_reserve, native_reserve)?;
        let mut pending = Some(first);
        loop {
            if let Some(frame) = pending.take() {
                if stack.len() == stack.capacity() {
                    let requested = array_bytes::<CopyFrame<'_>>(1).map_err(retype)?;
                    before_reserve(requested).map_err(IdentityCopyError::Policy)?;
                    if !native_reserve(requested) {
                        return Err(IdentityCopyError::Allocation { requested });
                    }
                    stack
                        .try_reserve_exact(1)
                        .map_err(|_| IdentityCopyError::Allocation { requested })?;
                }
                stack.push(frame);
            }
            let Some(frame) = stack.last_mut() else {
                unreachable!("copy begins with one frame")
            };
            if let Some(segment) = frame.source.inner.path.get(frame.next) {
                frame.next += 1;
                match segment {
                    FlatSegment::Text(text) => {
                        frame.path.push(FlatSegment::Text(copy_text(
                            text,
                            before_reserve,
                            native_reserve,
                        )?));
                    }
                    FlatSegment::Node(child) => {
                        pending = Some(make_frame(child, before_reserve, native_reserve)?);
                    }
                }
                continue;
            }
            let frame = stack.pop().expect("copy frame exists");
            let frame_request = core::mem::size_of::<DropFrame>();
            before_reserve(frame_request).map_err(IdentityCopyError::Policy)?;
            if !native_reserve(frame_request) {
                return Err(IdentityCopyError::Allocation {
                    requested: frame_request,
                });
            }
            let drop_frame = trybox::or_drop(DropFrame {
                pending: Vec::new(),
                next: None,
                storage: None,
            })
            .map_err(|_| IdentityCopyError::Allocation {
                requested: frame_request,
            })?;
            let arc_request = node_arc_bytes().map_err(|_| IdentityCopyError::Capacity {
                requested: usize::MAX,
            })?;
            before_reserve(arc_request).map_err(IdentityCopyError::Policy)?;
            if !native_reserve(arc_request) {
                return Err(IdentityCopyError::Allocation {
                    requested: arc_request,
                });
            }
            let chain_order = chain_order(&frame.package, &frame.path);
            let Ok(later_chain) = later_chain(&frame.package, &frame.path, &mut |_| {
                Ok::<_, core::convert::Infallible>(())
            });
            let retained_bytes =
                retained_node_bytes(&frame.package, &frame.path, chain_order.as_ref());
            let inner = Arc::try_new(NodeData {
                identity_id: allocate_node_id(),
                equal_peer_id: AtomicUsize::new(0),
                package: frame.package,
                path: frame.path,
                ordinal: frame.source.inner.ordinal,
                structural_hash: frame.source.inner.structural_hash,
                token_count: frame.source.inner.token_count,
                retained_bytes,
                chain_order,
                later_chain,
                drop_frame: Some(drop_frame),
            })
            .map_err(|_| IdentityCopyError::Allocation {
                requested: arc_request,
            })?;
            let copied = Self { inner };
            if let Some(parent) = stack.last_mut() {
                parent.path.push(FlatSegment::Node(copied));
            } else {
                return Ok(copied);
            }
        }
    }

    fn try_clone_legacy_with(
        &self,
        before_reserve: &mut impl FnMut(usize) -> Result<(), InvalidNodeKey>,
    ) -> Result<Self, InvalidNodeKey> {
        self.try_clone_with_native_hook(before_reserve, &mut |_| true)
            .map_err(|error| match error {
                IdentityCopyError::Policy(error) => error,
                IdentityCopyError::Cancelled(_) => {
                    unreachable!("node reconstruction has no cancellation handle")
                }
                IdentityCopyError::Storage(_) => {
                    unreachable!("node reconstruction has no storage owner")
                }
                IdentityCopyError::Allocation { requested } => {
                    InvalidNodeKey::Allocation { requested }
                }
                IdentityCopyError::Capacity { .. } => InvalidNodeKey::Allocation {
                    requested: usize::MAX,
                },
            })
    }

    #[cfg(test)]
    pub(crate) fn fixture(byte: u8) -> Self {
        use alloc::string::ToString;

        Self::new("test", Vec::from([PathSegment::Text(byte.to_string())]), 0)
            .expect("test key has valid structural components")
    }
}

/// The direct path of a [`NodeKey`] as rank-table segments: text is a leaf of
/// kind 0 and a nested node a child, ordered after text.
pub struct NodeKeySegments<'a> {
    path: core::slice::Iter<'a, FlatSegment>,
}

impl<'a> Iterator for NodeKeySegments<'a> {
    type Item = RankedSegment<'a, NodeKey>;

    fn next(&mut self) -> Option<Self::Item> {
        Some(match self.path.next()? {
            FlatSegment::Text(text) => RankedSegment::Leaf {
                kind: 0,
                text,
                number: 0,
            },
            FlatSegment::Node(node) => RankedSegment::Child(node),
        })
    }
}

impl RankedNode for NodeKey {
    const CHILD_KIND: u8 = 1;
    type Segments<'a> = NodeKeySegments<'a>;

    fn package(&self) -> &str {
        &self.inner.package
    }

    fn ordinal(&self) -> u64 {
        self.inner.ordinal
    }

    #[implements("FR-389-AC-16")]
    fn segments(&self) -> NodeKeySegments<'_> {
        NodeKeySegments {
            path: self.inner.path.iter(),
        }
    }

    #[implements("FR-389-AC-16")]
    fn sharing_address(&self) -> *const () {
        core::ptr::from_ref::<NodeData>(&self.inner).cast()
    }
}

#[derive(Clone, Copy)]
enum RenderPart<'a> {
    Node(&'a NodeKey),
    Segment(&'a FlatSegment),
    End(u64),
    CloseSegment,
}

impl NodeKey {
    /// Render the canonical structural spelling with a bounded output owner.
    pub fn to_identity_text(
        &self,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<crate::IdentityText, crate::Stop> {
        crate::identity_render::render_bounded(&DisplayKey(self), bounds, storage)
    }
    /// Render the canonical debugging spelling with a bounded output owner.
    pub fn to_debug_text(
        &self,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<crate::IdentityText, crate::Stop> {
        crate::identity_render::render_bounded(&DebugKey(self), bounds, storage)
    }
    // The one original Display core. Ordinary rendering runs it over the
    // formatter; the builder route runs it over a sink that admits each step.
    fn render_display<S: RenderSink>(&self, sink: &mut S) -> fmt::Result {
        let mut pending = Vec::new();
        sink.push(&mut pending, RenderPart::Node(self))?;
        while let Some(&part) = pending.last() {
            sink.step()?;
            pending.pop();
            match part {
                RenderPart::Node(node) => {
                    write!(sink, "{}:[", node.inner.package)?;
                    sink.push(&mut pending, RenderPart::End(node.inner.ordinal))?;
                    for segment in node.inner.path.iter().rev() {
                        sink.push(&mut pending, RenderPart::Segment(segment))?;
                    }
                }
                RenderPart::Segment(FlatSegment::Text(text)) => {
                    sink.debug_text(text)?;
                    sink.write_str(",")?;
                }
                RenderPart::Segment(FlatSegment::Node(node)) => {
                    sink.write_str("node(")?;
                    sink.push(&mut pending, RenderPart::CloseSegment)?;
                    sink.push(&mut pending, RenderPart::Node(node))?;
                }
                RenderPart::End(ordinal) => write!(sink, "]:{ordinal}")?,
                RenderPart::CloseSegment => sink.write_str("),")?,
            }
        }
        Ok(())
    }

    fn render_debug<S: RenderSink>(&self, sink: &mut S) -> fmt::Result {
        sink.write_str("NodeKey(")?;
        self.render_display(sink)?;
        sink.write_str(")")
    }
}

struct DisplayKey<'a>(&'a NodeKey);
pub(crate) struct DebugKey<'a>(pub(crate) &'a NodeKey);

impl Render for DisplayKey<'_> {
    fn render<S: RenderSink>(&self, sink: &mut S) -> fmt::Result {
        self.0.render_display(sink)
    }
}

impl Render for DebugKey<'_> {
    fn render<S: RenderSink>(&self, sink: &mut S) -> fmt::Result {
        self.0.render_debug(sink)
    }
}

#[cfg(any(test, kani))]
impl fmt::Display for NodeKey {
    #[implements("FR-420-AC-5")]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.render_display(&mut Plain(f))
    }
}

impl fmt::Debug for NodeKey {
    #[implements("FR-420-AC-5")]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        #[cfg(any(test, kani))]
        {
            return self.render_debug(&mut Plain(f));
        }
        #[cfg(not(any(test, kani)))]
        {
            f.debug_struct("NodeKey")
                .field("ordinal", &self.ordinal())
                .field("direct_segments", &self.inner.path.len())
                .finish()
        }
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::ToString;

    use ix_trace_rs::trace;
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    use super::*;

    fn key(package: &str, path: Vec<PathSegment>, ordinal: u64) -> NodeKey {
        NodeKey::new(package, path, ordinal).unwrap()
    }

    #[trace("TC-938", "FR-389-AC-13")]
    #[test]
    fn streaming_comparison_scales_with_compared_prefix_without_allocating() {
        for depth in [0, 8, 64, 512, 1_024, 2_048] {
            let mut left = key("P", vec![PathSegment::Text("leaf".into())], 0);
            let mut right = key("P", vec![PathSegment::Text("leaf".into())], 1);
            for _ in 0..depth {
                left = key(
                    "P",
                    vec![PathSegment::Node(left), PathSegment::Text("tail".into())],
                    0,
                );
                right = key(
                    "P",
                    vec![PathSegment::Node(right), PathSegment::Text("tail".into())],
                    0,
                );
            }
            let started = std::time::Instant::now();
            let allocations = allocation_counter::measure(|| {
                for _ in 0..32 {
                    assert_eq!(
                        std::hint::black_box(&left).cmp(std::hint::black_box(&right)),
                        Ordering::Less
                    );
                    assert_eq!(right.cmp(&left), Ordering::Greater);
                }
            });
            std::println!(
                "depth={depth} comparisons=64 elapsed={:?}",
                started.elapsed()
            );
            assert_eq!(allocations.count_total, 0, "depth={depth}");
        }
        let left = key("A", vec![PathSegment::Text("leaf".into())], 0);
        let right = key("B", vec![PathSegment::Text("leaf".into())], 0);
        for count in [1_000, 10_000, 100_000] {
            let started = std::time::Instant::now();
            let allocations = allocation_counter::measure(|| {
                for _ in 0..count {
                    assert_eq!(
                        compare_streaming(
                            std::hint::black_box(&left),
                            std::hint::black_box(&right)
                        ),
                        Some(Ordering::Less)
                    );
                }
            });
            assert_eq!(allocations.count_total, 0);
            std::println!(
                "early-mismatch comparisons={count} elapsed={:?}",
                started.elapsed()
            );
        }
    }

    /// Trace: FR-389-AC-7, TC-938.
    #[trace("FR-389-AC-7", "TC-938")]
    #[test]
    fn display_closes_only_nested_node_segments() {
        let leaf = key("Leaf", vec![PathSegment::Text("name".into())], 2);
        assert_eq!(alloc::format!("{leaf}"), "Leaf:[\"name\",]:2");
        assert_eq!(alloc::format!("{leaf:?}"), "NodeKey(Leaf:[\"name\",]:2)");

        let root = key(
            "Root",
            vec![PathSegment::Node(leaf), PathSegment::Text("tail".into())],
            3,
        );
        assert_eq!(
            alloc::format!("{root}"),
            "Root:[node(Leaf:[\"name\",]:2),\"tail\",]:3"
        );
        assert_eq!(
            alloc::format!("{root:?}"),
            "NodeKey(Root:[node(Leaf:[\"name\",]:2),\"tail\",]:3)"
        );
    }

    /// Trace: FR-391-AC-3, FR-391-AC-5, TC-940.
    #[trace("FR-391-AC-3", "FR-391-AC-5", "TC-940")]
    #[test]
    fn policy_node_copy_checks_counts_and_retains_legacy_overflow() {
        let token_size = core::mem::size_of::<FlatSegment>();
        let max_tokens = usize::MAX / token_size;
        assert_eq!(
            array_bytes::<FlatSegment>(max_tokens + 1),
            Err(IdentityCopyError::Capacity {
                requested: usize::MAX
            })
        );
        assert_eq!(
            array_bytes::<FlatSegment>(max_tokens),
            Err(IdentityCopyError::Capacity {
                requested: max_tokens * token_size
            })
        );
        assert_eq!(
            flat_reservation_bytes(max_tokens + 1),
            Err(InvalidNodeKey::Allocation {
                requested: usize::MAX
            })
        );
    }

    /// Trace: FR-391-AC-5, TC-940.
    #[trace("FR-391-AC-5", "TC-940")]
    #[test]
    fn policy_node_copy_reports_each_real_request_and_preserves_source() {
        let nested = key("nested", vec![PathSegment::Text("inner".into())], 2);
        let source = key(
            "outer",
            vec![PathSegment::Text("first".into()), PathSegment::Node(nested)],
            1,
        );
        let token_bytes = core::mem::size_of::<FlatSegment>();
        let frame_bytes = core::mem::size_of::<CopyFrame<'_>>();
        let drop_bytes = core::mem::size_of::<DropFrame>();
        let arc_bytes = node_arc_bytes().unwrap();
        let requests = [
            5,
            2 * token_bytes,
            frame_bytes,
            5,
            6,
            token_bytes,
            frame_bytes,
            5,
            drop_bytes,
            arc_bytes,
            drop_bytes,
            arc_bytes,
        ];
        let copied = source
            .try_clone_with(&mut |requested| {
                assert!(requested > 0);
                Ok::<_, ()>(())
            })
            .unwrap();
        assert_eq!(copied, source);
        let mut original_hash = DefaultHasher::new();
        source.hash(&mut original_hash);
        let mut copied_hash = DefaultHasher::new();
        copied.hash(&mut copied_hash);
        assert_eq!(original_hash.finish(), copied_hash.finish());
        assert_eq!(source.try_clone().unwrap(), source);
        for denied_at in 0..requests.len() {
            let mut seen = 0;
            let result = source.try_clone_with(&mut |requested| {
                assert_eq!(requested, requests[seen]);
                let deny = seen == denied_at;
                seen += 1;
                if deny {
                    Err("policy denied")
                } else {
                    Ok(())
                }
            });
            assert_eq!(result, Err(IdentityCopyError::Policy("policy denied")));
            assert_eq!(seen, denied_at + 1);
            let mut native_seen = 0;
            let result =
                source.try_clone_with_native_hook(&mut |_| Ok::<_, ()>(()), &mut |requested| {
                    assert_eq!(requested, requests[native_seen]);
                    let permit = native_seen != denied_at;
                    native_seen += 1;
                    permit
                });
            assert_eq!(
                result,
                Err(IdentityCopyError::Allocation {
                    requested: requests[denied_at]
                })
            );
            assert_eq!(native_seen, denied_at + 1);
            assert_eq!(source, copied);
        }
        let empty_text = key("p", vec![PathSegment::Text(String::new())], 0);
        let mut requests_seen = Vec::new();
        assert_eq!(
            empty_text
                .try_clone_with(&mut |requested| {
                    requests_seen.push(requested);
                    Ok::<_, ()>(())
                })
                .unwrap(),
            empty_text
        );
        assert_eq!(
            requests_seen,
            [1, token_bytes, frame_bytes, drop_bytes, arc_bytes]
        );
    }

    /// Trace: FR-389-AC-1, TC-938.
    #[trace("FR-389-AC-1", "TC-938")]
    #[test]
    fn structural_node_components_determine_equality_hash_and_order() {
        use std::collections::HashSet;

        let path = vec![PathSegment::Text("Type".into())];
        let a = key("Pkg", path.clone(), 0);
        let b = key("Pkg", path.clone(), 0);
        let c = key("Pkg", path, 1);
        assert_eq!(a, b);
        assert_eq!(a.cmp(&b), core::cmp::Ordering::Equal);
        assert_eq!(HashSet::from([a.clone(), b, c.clone()]).len(), 2);
        assert!(a < c);
        assert!(key("A", vec![PathSegment::Text("Type".into())], 9) < a);
        assert_ne!(
            key("owner", vec![PathSegment::Text("Type".into())], 0),
            key("importer", vec![PathSegment::Text("Type".into())], 0)
        );
        assert!(
            key("Pkg", vec![PathSegment::Text("Type".into())], 0)
                < key("Pkg", vec![PathSegment::Node(a.clone())], 0)
        );
        assert!(
            key(
                "Pkg",
                vec![PathSegment::Node(key(
                    "Pkg",
                    vec![PathSegment::Text("A".into())],
                    0,
                ))],
                0,
            ) < key(
                "Pkg",
                vec![PathSegment::Node(key(
                    "Pkg",
                    vec![PathSegment::Text("B".into())],
                    0,
                ))],
                0,
            )
        );
        assert!(
            key(
                "Pkg",
                vec![PathSegment::Node(key(
                    "Pkg",
                    vec![PathSegment::Text("A".into())],
                    0,
                ))],
                0,
            ) < key(
                "Pkg",
                vec![PathSegment::Node(key(
                    "Pkg",
                    vec![PathSegment::Text("A".into())],
                    1,
                ))],
                0,
            )
        );
        assert!(
            a < key(
                "Pkg",
                vec![
                    PathSegment::Text("Type".into()),
                    PathSegment::Text("".into())
                ],
                0
            )
        );
        let nested = PathSegment::Node(key("Pkg", vec![PathSegment::Text("child".into())], 0));
        assert!(
            key(
                "Pkg",
                vec![nested.clone(), PathSegment::Text("a".into())],
                0
            ) < key("Pkg", vec![nested, PathSegment::Text("b".into())], 0)
        );
    }

    fn assert_unallocated_order(left: &NodeKey, right: &NodeKey, expected: Ordering) {
        let mut actual = None;
        let allocations = allocation_counter::measure(|| actual = Some(left.cmp(right)));
        assert_eq!(allocations.count_total, 0);
        assert_eq!(allocations.bytes_total, 0);
        assert_eq!(actual, Some(expected));

        let mut partial = None;
        let allocations = allocation_counter::measure(|| partial = left.partial_cmp(right));
        assert_eq!(allocations.count_total, 0);
        assert_eq!(allocations.bytes_total, 0);
        assert_eq!(partial, Some(expected));
    }

    /// Trace: FR-389-AC-13, TC-938.
    #[trace("FR-389-AC-13", "TC-938")]
    #[test]
    fn ordered_deep_chain_insertion_has_bounded_comparison_work() {
        use std::collections::BTreeSet;

        for shape in 0..3 {
            for count in [1_000, 2_000, 4_000, 8_000] {
                let base = if shape == 2 {
                    vec![
                        PathSegment::Text("expression".into()),
                        PathSegment::Text("literal".into()),
                    ]
                } else {
                    vec![PathSegment::Text("x".into())]
                };
                let mut chain = key("p", base, 0);
                let mut keys = Vec::with_capacity(count);
                for _ in 0..count {
                    let path = match shape {
                        0 => vec![PathSegment::Node(chain)],
                        1 => vec![PathSegment::Text("add".into()), PathSegment::Node(chain)],
                        _ => vec![
                            PathSegment::Text("expression".into()),
                            PathSegment::Text("binary".into()),
                            PathSegment::Text("add".into()),
                            PathSegment::Node(chain),
                            PathSegment::Text("type".into()),
                        ],
                    };
                    chain = key("p", path, 0);
                    keys.push(chain.clone());
                }
                construction_probe::reset();
                let ordered: BTreeSet<_> = keys.into_iter().collect();
                let visits = construction_probe::snapshot().compare_visits;
                std::println!("shape {shape}, count {count}, deep visits {visits}");
                assert_eq!(ordered.len(), count);
                assert!(
                    visits <= count * 32,
                    "shape {shape}, {count} keys needed {visits} deep comparison visits"
                );
            }
        }
    }

    /// `if condition then branch else chain`, the chain last.
    fn conditional(condition: &NodeKey, branch: &NodeKey, chain: NodeKey) -> NodeKey {
        key(
            "p",
            vec![
                PathSegment::Text("expression".into()),
                PathSegment::Text("if".into()),
                PathSegment::Node(condition.clone()),
                PathSegment::Node(branch.clone()),
                PathSegment::Node(chain),
            ],
            0,
        )
    }

    fn leaf(text: &str) -> NodeKey {
        key(
            "p",
            vec![
                PathSegment::Text("expression".into()),
                PathSegment::Text(text.into()),
            ],
            0,
        )
    }

    /// Trace: FR-389-AC-13, TC-938.
    #[trace("FR-389-AC-13", "TC-938")]
    #[test]
    fn ordered_deep_else_chain_insertion_has_bounded_comparison_work() {
        use std::collections::BTreeSet;

        let large = (0..32).fold(leaf("seed"), |held, _| {
            conditional(&leaf("c"), &leaf("d"), held)
        });
        for (shape, branch, shared) in [
            ("shared condition", leaf("one"), true),
            ("condition built per level", leaf("one"), false),
            ("large then branch", large, true),
        ] {
            for count in [1_000, 2_000, 4_000] {
                let condition = leaf("a");
                let mut chain = leaf("zero");
                let mut keys = Vec::with_capacity(count);
                for _ in 0..count {
                    let own = leaf("a");
                    chain = conditional(if shared { &condition } else { &own }, &branch, chain);
                    keys.push(chain.clone());
                }
                construction_probe::reset();
                let ordered: BTreeSet<_> = keys.into_iter().collect();
                let visits = construction_probe::snapshot().compare_visits;
                assert_eq!(ordered.len(), count);
                assert!(
                    visits <= count * 32,
                    "{shape}: {count} keys needed {visits} deep comparison visits"
                );
            }
        }
    }

    /// Trace: FR-389-AC-13, TC-938.
    #[trace("FR-389-AC-13", "TC-938")]
    #[test]
    fn later_chain_order_matches_structural_comparator() {
        let large = |text: &str| {
            (0..64).fold(leaf(text), |held, _| {
                key("p", vec![PathSegment::Node(held)], 0)
            })
        };
        assert!(large("a").retained_bytes() > PREFIX_NODE_BYTES);
        let shared_large = large("a");
        let mut samples = vec![leaf("a"), leaf("b"), leaf("if"), leaf("z")];
        // Ends that differ before the chain, at it, and by a missing segment.
        let ends = [
            leaf("alpha"),
            leaf("if"),
            key("a", vec![PathSegment::Text("expression".into())], 0),
            key("z", vec![PathSegment::Text("expression".into())], 0),
            key(
                "p",
                vec![
                    PathSegment::Text("expression".into()),
                    PathSegment::Text("if".into()),
                    PathSegment::Node(leaf("a")),
                    PathSegment::Node(leaf("one")),
                    PathSegment::Text("else".into()),
                ],
                0,
            ),
        ];
        // Every level alike, the condition or branch changing on the way, and
        // operands too large to compare, both shared and built apart.
        type Level = (NodeKey, NodeKey);
        let levels: [&dyn Fn(usize) -> Level; 6] = [
            &|_| (leaf("a"), leaf("one")),
            &|_| (leaf("b"), leaf("one")),
            &|level| (leaf(if level < 7 { "b" } else { "a" }), leaf("one")),
            &|level| (leaf("a"), leaf(if level % 5 == 4 { "two" } else { "one" })),
            &|_| (shared_large.clone(), leaf("one")),
            &|_| (leaf("a"), large("b")),
        ];
        for end in &ends {
            for level in levels {
                let mut chain = end.clone();
                for depth in 1_usize..=20 {
                    let (condition, branch) = level(depth);
                    chain = conditional(&condition, &branch, chain);
                    if depth <= 3 || depth % 6 == 0 {
                        samples.push(chain.clone());
                    }
                }
            }
        }
        // A chain on the right of a sum, whose first operand also nests, and
        // text and ordinals after the chain.
        for (left, ordinal) in [(leaf("x"), 0), (samples[8].clone(), 3)] {
            let mut chain = leaf("y");
            for depth in 1_usize..=20 {
                chain = key(
                    "p",
                    vec![
                        PathSegment::Text("expression".into()),
                        PathSegment::Text("add".into()),
                        PathSegment::Node(left.clone()),
                        PathSegment::Node(chain),
                        PathSegment::Text((depth % 2).to_string()),
                    ],
                    (depth % 3) as u64 * ordinal,
                );
                if depth <= 3 || depth % 6 == 0 {
                    samples.push(chain.clone());
                }
            }
        }
        let shortcuts = samples
            .iter()
            .flat_map(|left| samples.iter().map(move |right| (left, right)))
            .filter(|(left, right)| {
                let expected = compare_structural(left, right);
                assert_eq!(left.cmp(right), expected);
                match later_chain_order(&left.inner, &right.inner) {
                    Some(order) => {
                        assert_eq!(order, expected);
                        true
                    }
                    None => false,
                }
            })
            .count();
        assert!(shortcuts > 100, "{shortcuts} pairs used the chain order");
        let (shallow, deep) = (&samples[4], &samples[8]);
        assert_unallocated_order(shallow, deep, compare_structural(shallow, deep));
    }

    /// Trace: FR-389-AC-13, TC-938.
    #[trace("FR-389-AC-13", "TC-938")]
    #[test]
    fn cached_chain_order_matches_structural_comparator() {
        let mut samples = Vec::new();
        for package in ["a", "b"] {
            for text in ["", "leaf", "z"] {
                let mut chain = key(package, vec![PathSegment::Text(text.into())], 0);
                samples.push(chain.clone());
                for depth in 1_usize..=64 {
                    chain = key(
                        package,
                        vec![
                            PathSegment::Node(chain),
                            PathSegment::Text(alloc::format!("{}", depth % 3)),
                        ],
                        (depth % 7) as u64,
                    );
                    if depth.is_multiple_of(8) || depth == 1 {
                        samples.push(chain.clone());
                    }
                }
            }
        }
        samples.push(key("a", vec![PathSegment::Node(samples[0].clone())], 1));
        samples.push(key("other", vec![PathSegment::Node(samples[0].clone())], 0));
        for (prefix, base) in [
            (vec!["add"], vec!["x"]),
            (
                vec!["expression", "binary", "add"],
                vec!["expression", "literal"],
            ),
            (
                vec!["expression", "binary", "add"],
                vec!["expression", "alpha"],
            ),
        ] {
            for package in ["a", "b"] {
                let mut chain = key(
                    package,
                    base.iter()
                        .map(|text| PathSegment::Text((*text).into()))
                        .collect(),
                    0,
                );
                samples.push(chain.clone());
                for depth in 1_usize..=32 {
                    let mut path: Vec<_> = prefix
                        .iter()
                        .map(|text| PathSegment::Text((*text).into()))
                        .collect();
                    path.push(PathSegment::Node(chain));
                    path.push(PathSegment::Text(alloc::format!("{}", depth % 2)));
                    chain = key(package, path, (depth % 5) as u64);
                    if depth % 4 == 0 || depth == 1 {
                        samples.push(chain.clone());
                    }
                }
            }
        }
        for left in &samples {
            for right in &samples {
                assert_eq!(left.cmp(right), compare_structural(left, right));
            }
        }
    }

    /// Trace: FR-389-AC-14, TC-938.
    #[trace("FR-389-AC-14", "TC-938")]
    #[test]
    fn independent_sum_key_prefixes_use_exact_cached_child_pairs() {
        fn base() -> NodeKey {
            key(
                "P",
                vec![
                    PathSegment::Text("expression".into()),
                    PathSegment::Text("literal".into()),
                    PathSegment::Text("0".into()),
                ],
                0,
            )
        }

        fn wrapped(previous: NodeKey, term: usize, result_type: NodeKey) -> NodeKey {
            let literal = key(
                "P",
                vec![
                    PathSegment::Text("expression".into()),
                    PathSegment::Text("literal".into()),
                    PathSegment::Text(term.to_string()),
                ],
                0,
            );
            key(
                "P",
                vec![
                    PathSegment::Text("expression".into()),
                    PathSegment::Text("binary".into()),
                    PathSegment::Text("add".into()),
                    PathSegment::Node(previous),
                    PathSegment::Text("right".into()),
                    PathSegment::Node(literal),
                    PathSegment::Text("type".into()),
                    PathSegment::Node(result_type),
                ],
                0,
            )
        }

        const KEY_COUNT: usize = 8_192;
        let mut left = base();
        let mut right = base();
        let left_type = key("P", vec![PathSegment::Text("integer".into())], 0);
        let right_type = key("P", vec![PathSegment::Text("integer".into())], 0);
        let mut left_keys = Vec::with_capacity(KEY_COUNT + 1);
        let mut right_keys = Vec::with_capacity(KEY_COUNT + 1);
        left_keys.push(left.clone());
        right_keys.push(right.clone());
        for term in 1..=KEY_COUNT {
            left = wrapped(left, term, left_type.clone());
            right = wrapped(right, term, right_type.clone());
            left_keys.push(left.clone());
            right_keys.push(right.clone());
        }

        construction_probe::reset();
        for (index, (left, right)) in left_keys.iter().zip(&right_keys).enumerate() {
            assert!(left == right, "independent key prefix {index} differs");
        }
        let visits = construction_probe::snapshot().compare_visits;
        assert!(
            visits <= (KEY_COUNT + 1) * 2,
            "{KEY_COUNT} equal sum-shaped key prefixes needed {visits} structural visits"
        );

        let left = left_keys.last().expect("the deepest key is retained");
        let right = right_keys.last().expect("the deepest key is retained");
        assert_eq!(left.cmp(right), Ordering::Equal);
        assert_eq!(right.cmp(left), Ordering::Equal);
        assert_eq!(left.partial_cmp(right), Some(Ordering::Equal));
        let mut left_hash = DefaultHasher::new();
        let mut right_hash = DefaultHasher::new();
        left.hash(&mut left_hash);
        right.hash(&mut right_hash);
        assert_eq!(left_hash.finish(), right_hash.finish());

        let mut unequal = base();
        for term in 1..=KEY_COUNT {
            unequal = wrapped(unequal, term, left_type.clone());
        }
        let mut different = base();
        for term in 1..KEY_COUNT {
            different = wrapped(different, term, right_type.clone());
        }
        different = wrapped(
            different,
            KEY_COUNT,
            key("P", vec![PathSegment::Text("other-type".into())], 0),
        );
        assert_ne!(unequal, different);
        assert_eq!(
            unequal.cmp(&different),
            compare_structural(&unequal, &different)
        );
        assert_eq!(
            different.cmp(&unequal),
            compare_structural(&different, &unequal)
        );
    }

    /// Trace: FR-389-AC-14, TC-938.
    #[trace("FR-389-AC-14", "TC-938")]
    #[test]
    fn independent_sum_key_prefixes_compared_deepest_first_use_cached_child_pairs() {
        fn sum_key(previous: Option<NodeKey>, term: usize, result_type: NodeKey) -> NodeKey {
            let literal = key(
                "P",
                vec![
                    PathSegment::Text("expression".into()),
                    PathSegment::Text("literal".into()),
                    PathSegment::Text(term.to_string()),
                ],
                0,
            );
            let mut path = vec![
                PathSegment::Text("expression".into()),
                PathSegment::Text("binary".into()),
                PathSegment::Text("add".into()),
            ];
            if let Some(previous) = previous {
                path.push(PathSegment::Node(previous));
            }
            path.push(PathSegment::Text("right".into()));
            path.push(PathSegment::Node(literal));
            path.push(PathSegment::Text("type".into()));
            path.push(PathSegment::Node(result_type));
            key("P", path, 0)
        }

        const KEY_COUNT: usize = 2_048;
        let left_type = key("P", vec![PathSegment::Text("integer".into())], 0);
        let right_type = key("P", vec![PathSegment::Text("integer".into())], 0);
        let mut left_keys: Vec<NodeKey> = Vec::with_capacity(KEY_COUNT);
        let mut right_keys: Vec<NodeKey> = Vec::with_capacity(KEY_COUNT);
        for term in 0..KEY_COUNT {
            let left = sum_key(left_keys.last().cloned(), term, left_type.clone());
            let right = sum_key(right_keys.last().cloned(), term, right_type.clone());
            left_keys.push(left);
            right_keys.push(right);
        }

        // Deepest key first: the first comparison walks the whole chain and
        // must leave every equal child pair behind for the shallower keys.
        construction_probe::reset();
        for (index, (left, right)) in left_keys.iter().zip(&right_keys).enumerate().rev() {
            assert!(left == right, "independent key prefix {index} differs");
        }
        let visits = construction_probe::snapshot().compare_visits;
        assert!(
            visits <= (KEY_COUNT + 1) * 4,
            "{KEY_COUNT} equal sum-shaped key prefixes compared deepest first needed {visits} structural visits"
        );
    }

    /// Trace: FR-389-AC-14, TC-938.
    #[trace("FR-389-AC-14", "TC-938")]
    #[test]
    fn equal_peer_cache_replacement_is_safe_in_both_directions() {
        fn chain() -> NodeKey {
            let mut node = key("P", vec![PathSegment::Text("leaf".into())], 0);
            for depth in 0_usize..256 {
                let sibling = key("P", vec![PathSegment::Text(depth.to_string())], 0);
                node = key(
                    "P",
                    vec![
                        PathSegment::Text("expression".into()),
                        PathSegment::Node(node),
                        PathSegment::Node(sibling),
                    ],
                    0,
                );
            }
            node
        }

        let left = chain();
        let first_peer = chain();
        let second_peer = chain();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                for _ in 0..64 {
                    assert_eq!(left.cmp(&first_peer), Ordering::Equal);
                    assert!(left == first_peer);
                }
            });
            scope.spawn(|| {
                for _ in 0..64 {
                    assert_eq!(second_peer.cmp(&left), Ordering::Equal);
                    assert!(second_peer == left);
                }
            });
        });
        assert_eq!(left.cmp(&first_peer), Ordering::Equal);
        assert_eq!(first_peer.cmp(&left), Ordering::Equal);
        assert_eq!(left.cmp(&second_peer), Ordering::Equal);
        assert_eq!(second_peer.cmp(&left), Ordering::Equal);
        assert_eq!(left, first_peer);
        assert_eq!(left, second_peer);
    }

    /// Trace: FR-389-AC-14, TC-938.
    #[trace("FR-389-AC-14", "TC-938")]
    #[test]
    fn exhausted_node_ids_disable_equal_peer_cache_without_wrapping() {
        let counter = AtomicUsize::new(usize::MAX - 1);
        assert_eq!(next_node_id(&counter), usize::MAX - 1);
        assert_eq!(next_node_id(&counter), 0);
        assert_eq!(next_node_id(&counter), 0);

        let mut disabled = key("P", vec![PathSegment::Text("same".into())], 0);
        let peer = key("P", vec![PathSegment::Text("same".into())], 0);
        let disabled_data = Arc::get_mut(&mut disabled.inner).expect("the key has one owner");
        disabled_data.identity_id = 0;
        disabled_data.equal_peer_id.store(
            peer.inner.identity_id,
            core::sync::atomic::Ordering::Relaxed,
        );
        assert!(!disabled.inner.is_cached_equal(&peer.inner));

        let mut second_disabled = key("P", vec![PathSegment::Text("same".into())], 0);
        Arc::get_mut(&mut second_disabled.inner)
            .expect("the second key has one owner")
            .identity_id = 0;
        assert!(!disabled.inner.is_cached_equal(&second_disabled.inner));
    }

    /// Trace: FR-389-AC-13, TC-938.
    #[trace("FR-389-AC-13", "TC-938")]
    #[test]
    fn structural_order_uses_no_heap_or_depth_dependent_stack() {
        let text = |value: &str| PathSegment::Text(value.into());
        let base = key("p", vec![text("a")], 0);
        let equal = key("p", vec![text("a")], 0);
        let pairs = [
            (base.clone(), equal, Ordering::Equal),
            (base.clone(), key("q", vec![text("a")], 0), Ordering::Less),
            (base.clone(), key("p", vec![text("b")], 0), Ordering::Less),
            (
                base.clone(),
                key("p", vec![PathSegment::Node(base.clone())], 0),
                Ordering::Less,
            ),
            (
                base.clone(),
                key("p", vec![text("a"), text("b")], 0),
                Ordering::Less,
            ),
            (base.clone(), key("p", vec![text("a")], 1), Ordering::Less),
            (
                key(
                    "p",
                    vec![PathSegment::Node(key("a", vec![text("x")], 0))],
                    0,
                ),
                key(
                    "p",
                    vec![PathSegment::Node(key("b", vec![text("x")], 0))],
                    0,
                ),
                Ordering::Less,
            ),
            (
                key(
                    "p",
                    vec![PathSegment::Node(key("a", vec![text("a")], 0))],
                    0,
                ),
                key(
                    "p",
                    vec![PathSegment::Node(key("a", vec![text("b")], 0))],
                    0,
                ),
                Ordering::Less,
            ),
            (
                key(
                    "p",
                    vec![PathSegment::Node(key("a", vec![text("a")], 0))],
                    0,
                ),
                key(
                    "p",
                    vec![PathSegment::Node(key("a", vec![text("a"), text("b")], 0))],
                    0,
                ),
                Ordering::Less,
            ),
            (
                key(
                    "p",
                    vec![PathSegment::Node(key("a", vec![text("a")], 0))],
                    0,
                ),
                key(
                    "p",
                    vec![PathSegment::Node(key("a", vec![text("a")], 1))],
                    0,
                ),
                Ordering::Less,
            ),
            (
                key(
                    "p",
                    vec![PathSegment::Node(key("a", vec![text("a")], 0)), text("a")],
                    0,
                ),
                key(
                    "p",
                    vec![PathSegment::Node(key("a", vec![text("a")], 0)), text("b")],
                    0,
                ),
                Ordering::Less,
            ),
        ];
        for (left, right, expected) in &pairs {
            let before_left = left.clone();
            let before_right = right.clone();
            assert_unallocated_order(left, right, *expected);
            assert_unallocated_order(right, left, expected.reverse());
            assert_eq!(left, &before_left);
            assert_eq!(right, &before_right);
            if expected.is_eq() {
                assert_eq!(left, right);
                let mut left_hash = DefaultHasher::new();
                let mut right_hash = DefaultHasher::new();
                left.hash(&mut left_hash);
                right.hash(&mut right_hash);
                assert_eq!(left_hash.finish(), right_hash.finish());
            }
            let rebuilt = key(left.package(), left.path(), left.ordinal());
            assert_eq!(rebuilt, *left);
            assert_unallocated_order(&rebuilt, left, Ordering::Equal);
        }

        std::thread::Builder::new()
            .stack_size(512 * 1024)
            .spawn(|| {
                let mut left = key("leaf", vec![PathSegment::Text("a".into())], 0);
                let mut equal = key("leaf", vec![PathSegment::Text("a".into())], 0);
                let mut differing = key("leaf", vec![PathSegment::Text("b".into())], 0);
                for _ in 0..10_000 {
                    left = key("outer", vec![PathSegment::Node(left)], 0);
                    equal = key("outer", vec![PathSegment::Node(equal)], 0);
                    differing = key("outer", vec![PathSegment::Node(differing)], 0);
                }
                assert_unallocated_order(&left, &equal, Ordering::Equal);
                assert_unallocated_order(&equal, &left, Ordering::Equal);
                assert_unallocated_order(&left, &differing, Ordering::Less);
                assert_unallocated_order(&differing, &left, Ordering::Greater);
                assert_eq!(left, equal);
                let mut left_hash = DefaultHasher::new();
                let mut equal_hash = DefaultHasher::new();
                left.hash(&mut left_hash);
                equal.hash(&mut equal_hash);
                assert_eq!(left_hash.finish(), equal_hash.finish());
                assert_ne!(left, differing);
                let rebuilt = key(left.package(), left.path(), left.ordinal());
                assert_eq!(rebuilt, left);
                assert_unallocated_order(&rebuilt, &left, Ordering::Equal);
            })
            .unwrap()
            .join()
            .unwrap();
    }

    /// Trace: FR-389-AC-13, FR-389-AC-14, TC-938.
    #[trace("FR-389-AC-13", "FR-389-AC-14", "TC-938")]
    #[test]
    fn mixed_path_comparison_preserves_order_past_inline_depth() {
        let nested = |leaf: &str, depth: usize| {
            let mut node = key("leaf", vec![PathSegment::Text(leaf.into())], 0);
            for _ in 0..depth {
                node = key(
                    "outer",
                    vec![PathSegment::Node(node), PathSegment::Text("tail".into())],
                    0,
                );
            }
            node
        };

        let depth = COMPARE_INLINE_DEPTH + 1;
        let left = nested("a", depth);
        let equal = nested("a", depth);
        let greater = nested("b", depth);
        assert_unallocated_order(&left, &equal, Ordering::Equal);
        assert_unallocated_order(&left, &greater, Ordering::Less);
        assert_eq!(left, equal);
        assert_ne!(left, greater);

        let mut suffix_left = key("leaf", vec![PathSegment::Text("same".into())], 0);
        let mut suffix_right = key("leaf", vec![PathSegment::Text("same".into())], 0);
        for level in 0..depth {
            let (left_tail, right_tail) = if level == 0 { ("a", "b") } else { ("z", "a") };
            suffix_left = key(
                "outer",
                vec![
                    PathSegment::Node(suffix_left),
                    PathSegment::Text(left_tail.into()),
                ],
                0,
            );
            suffix_right = key(
                "outer",
                vec![
                    PathSegment::Node(suffix_right),
                    PathSegment::Text(right_tail.into()),
                ],
                0,
            );
        }
        assert_unallocated_order(&suffix_left, &suffix_right, Ordering::Less);

        let sibling = key("sibling", vec![PathSegment::Text("same".into())], 0);
        let branching = |leaf: &str| {
            let mut node = key("leaf", vec![PathSegment::Text(leaf.into())], 0);
            for _ in 0..depth {
                node = key(
                    "outer",
                    vec![PathSegment::Node(node), PathSegment::Node(sibling.clone())],
                    0,
                );
            }
            node
        };
        let branching_left = branching("a");
        let branching_equal = branching("a");
        let branching_greater = branching("b");
        assert_unallocated_order(&branching_left, &branching_equal, Ordering::Equal);
        assert_unallocated_order(&branching_left, &branching_greater, Ordering::Less);

        let first = key("first", vec![PathSegment::Text("same".into())], 0);
        let second_left = key(
            "owner",
            vec![
                PathSegment::Node(first.clone()),
                PathSegment::Node(nested("a", depth)),
            ],
            0,
        );
        let second_equal = key(
            "owner",
            vec![
                PathSegment::Node(first.clone()),
                PathSegment::Node(nested("a", depth)),
            ],
            0,
        );
        let second_greater = key(
            "owner",
            vec![
                PathSegment::Node(first),
                PathSegment::Node(nested("b", depth)),
            ],
            0,
        );
        assert_unallocated_order(&second_left, &second_equal, Ordering::Equal);
        assert_unallocated_order(&second_left, &second_greater, Ordering::Less);
        let earlier_left = key(
            "owner",
            vec![
                PathSegment::Node(key("first", vec![PathSegment::Text("a".into())], 0)),
                PathSegment::Node(nested("b", depth)),
            ],
            0,
        );
        let earlier_right = key(
            "owner",
            vec![
                PathSegment::Node(key("first", vec![PathSegment::Text("b".into())], 0)),
                PathSegment::Node(nested("a", depth)),
            ],
            0,
        );
        assert_unallocated_order(&earlier_left, &earlier_right, Ordering::Less);

        let mut sibling_left = key("leaf", vec![PathSegment::Text("same".into())], 0);
        let mut sibling_right = key("leaf", vec![PathSegment::Text("same".into())], 0);
        for level in 0..depth {
            let (left_name, right_name) = if level == 0 { ("a", "b") } else { ("z", "a") };
            let left_sibling = key("sibling", vec![PathSegment::Text(left_name.into())], 0);
            let right_sibling = key("sibling", vec![PathSegment::Text(right_name.into())], 0);
            sibling_left = key(
                "outer",
                vec![
                    PathSegment::Node(sibling_left),
                    PathSegment::Node(left_sibling),
                ],
                0,
            );
            sibling_right = key(
                "outer",
                vec![
                    PathSegment::Node(sibling_right),
                    PathSegment::Node(right_sibling),
                ],
                0,
            );
        }
        assert_unallocated_order(&sibling_left, &sibling_right, Ordering::Less);

        let prefixed = |prefix: &str, leaf: &str| {
            let mut node = key("leaf", vec![PathSegment::Text(leaf.into())], 0);
            for _ in 0..depth {
                node = key(
                    "outer",
                    vec![
                        PathSegment::Text(prefix.into()),
                        PathSegment::Node(node),
                        PathSegment::Text("tail".into()),
                    ],
                    0,
                );
            }
            node
        };
        let prefixed_left = prefixed("a", "b");
        let prefixed_equal = prefixed("a", "b");
        let prefixed_greater = prefixed("a", "c");
        let prefix_greater = prefixed("b", "a");
        assert_unallocated_order(&prefixed_left, &prefixed_equal, Ordering::Equal);
        assert_unallocated_order(&prefixed_left, &prefixed_greater, Ordering::Less);
        assert_unallocated_order(&prefixed_left, &prefix_greater, Ordering::Less);

        std::thread::Builder::new()
            .stack_size(512 * 1024)
            .spawn(move || {
                let left = nested("a", 10_000);
                let equal = nested("a", 10_000);
                let greater = nested("b", 10_000);
                assert_unallocated_order(&left, &equal, Ordering::Equal);
                assert_unallocated_order(&left, &greater, Ordering::Less);
            })
            .unwrap()
            .join()
            .unwrap();

        let shared = nested("a", COMPARE_INLINE_DEPTH);
        let left = key(
            "owner",
            vec![
                PathSegment::Node(shared.clone()),
                PathSegment::Text("a".into()),
            ],
            0,
        );
        let right = key(
            "owner",
            vec![PathSegment::Node(shared), PathSegment::Text("b".into())],
            0,
        );
        assert_unallocated_order(&left, &right, Ordering::Less);
    }

    /// Trace: FR-389-AC-13, TC-938.
    #[trace("FR-389-AC-13", "TC-938")]
    #[test]
    #[ignore = "bounded performance lane; run on a quiet host"]
    fn mixed_path_comparison_has_bounded_time_past_inline_depth() {
        use std::time::{Duration, Instant};

        let mut left = key("leaf", vec![PathSegment::Text("a".into())], 0);
        let mut right = key("leaf", vec![PathSegment::Text("a".into())], 0);
        for _ in 0..4_000 {
            left = key(
                "outer",
                vec![PathSegment::Node(left), PathSegment::Text("tail".into())],
                0,
            );
            right = key(
                "outer",
                vec![PathSegment::Node(right), PathSegment::Text("tail".into())],
                0,
            );
        }
        let mut prefixed_left = key("leaf", vec![PathSegment::Text("a".into())], 0);
        let mut prefixed_right = key("leaf", vec![PathSegment::Text("a".into())], 0);
        for _ in 0..4_000 {
            prefixed_left = key(
                "outer",
                vec![
                    PathSegment::Text("prefix".into()),
                    PathSegment::Node(prefixed_left),
                    PathSegment::Text("tail".into()),
                ],
                0,
            );
            prefixed_right = key(
                "outer",
                vec![
                    PathSegment::Text("prefix".into()),
                    PathSegment::Node(prefixed_right),
                    PathSegment::Text("tail".into()),
                ],
                0,
            );
        }
        let sibling = key("sibling", vec![PathSegment::Text("same".into())], 0);
        let mut branching_left = key("leaf", vec![PathSegment::Text("a".into())], 0);
        let mut branching_right = key("leaf", vec![PathSegment::Text("a".into())], 0);
        for _ in 0..4_000 {
            branching_left = key(
                "outer",
                vec![
                    PathSegment::Node(branching_left),
                    PathSegment::Node(sibling.clone()),
                ],
                0,
            );
            branching_right = key(
                "outer",
                vec![
                    PathSegment::Node(branching_right),
                    PathSegment::Node(sibling.clone()),
                ],
                0,
            );
        }
        let first = key("first", vec![PathSegment::Text("same".into())], 0);
        let second_left = key(
            "owner",
            vec![
                PathSegment::Node(first.clone()),
                PathSegment::Node(left.clone()),
            ],
            0,
        );
        let second_right = key(
            "owner",
            vec![PathSegment::Node(first), PathSegment::Node(right.clone())],
            0,
        );
        let start = Instant::now();
        for _ in 0..100 {
            assert_eq!(left.cmp(&right), Ordering::Equal);
            assert_eq!(prefixed_left.cmp(&prefixed_right), Ordering::Equal);
            assert_eq!(branching_left.cmp(&branching_right), Ordering::Equal);
            assert_eq!(second_left.cmp(&second_right), Ordering::Equal);
        }
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "400 depth-4000 comparisons exceeded the bounded performance lane"
        );
    }

    /// Trace: FR-389-AC-2, TC-938.
    #[trace("FR-389-AC-2", "TC-938")]
    #[test]
    fn malformed_structural_node_shape_refuses() {
        let path = vec![PathSegment::Text(String::new())];
        assert_eq!(
            NodeKey::new("", path.clone(), 0),
            Err(InvalidNodeKey::EmptyPackage)
        );
        assert_eq!(
            NodeKey::new("Pkg", vec![], 0),
            Err(InvalidNodeKey::EmptyPath)
        );
        assert_eq!(
            NodeKey::new("Pkg", path.clone(), MAX_NODE_ORDINAL + 1),
            Err(InvalidNodeKey::OrdinalOutOfRange)
        );
        assert_eq!(
            key("Pkg", path, MAX_NODE_ORDINAL).ordinal(),
            MAX_NODE_ORDINAL
        );
    }

    /// Trace: FR-389-AC-9, FR-389-AC-10, TC-938.
    #[trace("FR-389-AC-9", "FR-389-AC-10", "TC-938")]
    #[test]
    fn borrowed_path_preserves_direct_components_at_depth() {
        let child = key("nested", vec![PathSegment::Text("leaf".into())], 7);
        let parent = key(
            "owner",
            vec![
                PathSegment::Text(String::new()),
                PathSegment::Node(child),
                PathSegment::Text("tail".into()),
            ],
            9,
        );
        let view = parent.view();
        assert_eq!((view.package(), view.ordinal()), ("owner", 9));
        let mut path = view.path();
        assert!(matches!(path.next(), Some(PathSegmentView::Text(""))));
        let Some(PathSegmentView::Node(nested)) = path.next() else {
            panic!("second direct segment is nested");
        };
        assert_eq!((nested.package(), nested.ordinal()), ("nested", 7));
        assert!(matches!(
            nested.path().next(),
            Some(PathSegmentView::Text("leaf"))
        ));
        assert!(matches!(path.next(), Some(PathSegmentView::Text("tail"))));
        assert!(path.next().is_none());
        let allocations = allocation_counter::measure(|| {
            let mut segments = 0;
            for segment in parent.view().path() {
                segments += 1;
                if let PathSegmentView::Node(child) = segment {
                    assert_eq!(child.path().count(), 1);
                }
            }
            assert_eq!(segments, 3);
        });
        assert_eq!(allocations.count_total, 0);

        std::thread::Builder::new()
            .stack_size(512 * 1024)
            .spawn(|| {
                let mut node = key("root-owner", vec![PathSegment::Text("root".into())], 17);
                for depth in 0..10_000 {
                    let package = if depth % 2 == 0 { "even" } else { "odd" };
                    node = key(package, vec![PathSegment::Node(node)], depth);
                }
                let copy = node.try_clone().unwrap();
                assert_eq!(copy, node);
                let segment = PathSegment::Node(copy);
                assert_eq!(segment.try_clone().unwrap(), segment);
                let mut pending = Vec::new();
                pending.try_reserve(1).unwrap();
                pending.push((node.view(), 10_000));
                let mut nodes = 0;
                while let Some((view, depth)) = pending.pop() {
                    nodes += 1;
                    let mut path = view.path();
                    if depth == 0 {
                        assert_eq!((view.package(), view.ordinal()), ("root-owner", 17));
                        assert!(matches!(path.next(), Some(PathSegmentView::Text("root"))));
                    } else {
                        let source_depth = depth - 1;
                        let expected_package = if source_depth % 2 == 0 { "even" } else { "odd" };
                        assert_eq!(
                            (view.package(), view.ordinal()),
                            (expected_package, source_depth)
                        );
                        let Some(PathSegmentView::Node(child)) = path.next() else {
                            panic!("depth {depth} must contain its nested child");
                        };
                        pending.try_reserve(1).unwrap();
                        pending.push((child, source_depth));
                    }
                    assert!(
                        path.next().is_none(),
                        "depth {depth} has an extra path segment"
                    );
                }
                assert_eq!(nodes, 10_001);
            })
            .unwrap()
            .join()
            .unwrap();
    }

    /// Trace: FR-389-AC-10, TC-938.
    #[trace("FR-389-AC-10", "TC-938")]
    #[test]
    fn borrowed_consumer_refuses_failed_stack_or_output_reservation() {
        #[derive(Debug, Eq, PartialEq)]
        enum ConsumerAllocation {
            Stack,
            Output,
        }

        fn collect<'a>(
            view: NodeKeyView<'a>,
            fail_stack: bool,
            fail_output: bool,
        ) -> Result<Vec<&'a str>, ConsumerAllocation> {
            let mut stack = Vec::new();
            stack
                .try_reserve(if fail_stack { usize::MAX } else { 1 })
                .map_err(|_| ConsumerAllocation::Stack)?;
            stack.push(view);
            let mut output = Vec::new();
            while let Some(view) = stack.pop() {
                for segment in view.path() {
                    match segment {
                        PathSegmentView::Text(text) => {
                            output
                                .try_reserve(if fail_output { usize::MAX } else { 1 })
                                .map_err(|_| ConsumerAllocation::Output)?;
                            output.push(text);
                        }
                        PathSegmentView::Node(child) => {
                            stack
                                .try_reserve(1)
                                .map_err(|_| ConsumerAllocation::Stack)?;
                            stack.push(child);
                        }
                    }
                }
            }
            Ok(output)
        }

        let node = key("owner", vec![PathSegment::Text("name".into())], 0);
        assert_eq!(collect(node.view(), false, false), Ok(vec!["name"]));
        assert_eq!(
            collect(node.view(), true, false),
            Err(ConsumerAllocation::Stack)
        );
        assert_eq!(
            collect(node.view(), false, true),
            Err(ConsumerAllocation::Output)
        );
        assert_eq!(node.view().path().count(), 1);
    }

    /// Trace: FR-389-AC-11, FR-389-AC-12, TC-938.
    #[trace("FR-389-AC-11", "FR-389-AC-12", "TC-938")]
    #[test]
    fn fallible_structural_construction_and_copy_preserve_identity() {
        let segment = PathSegment::Node(key(
            "child",
            vec![PathSegment::Text("text".into())],
            MAX_NODE_ORDINAL,
        ));
        let node = NodeKey::try_new(
            "owner".into(),
            vec![PathSegment::Text("".into()), segment.try_clone().unwrap()],
            0,
        )
        .unwrap();
        let infallible = NodeKey::new(
            "owner",
            vec![PathSegment::Text("".into()), segment.try_clone().unwrap()],
            0,
        )
        .unwrap();
        assert_eq!(node, infallible);
        let upper = NodeKey::try_new(
            "owner".into(),
            vec![segment.try_clone().unwrap()],
            MAX_NODE_ORDINAL,
        )
        .unwrap();
        assert_eq!(upper.ordinal(), MAX_NODE_ORDINAL);
        let copied = node.try_clone().unwrap();
        assert_eq!(copied, node);
        assert_eq!(copied.cmp(&node), Ordering::Equal);
        assert_eq!(segment.try_clone().unwrap(), segment);
        let text = PathSegment::Text("text".into());
        assert_eq!(text.try_clone().unwrap(), text);
        let hash = |key: &NodeKey| {
            let mut hasher = DefaultHasher::new();
            key.hash(&mut hasher);
            hasher.finish()
        };
        assert_eq!(hash(&copied), hash(&node));
        assert_eq!(
            NodeKey::try_new(String::new(), vec![segment.try_clone().unwrap()], 0),
            Err(InvalidNodeKey::EmptyPackage)
        );
        assert_eq!(
            NodeKey::try_new("owner".into(), Vec::new(), 0),
            Err(InvalidNodeKey::EmptyPath)
        );
        assert_eq!(
            NodeKey::try_new("owner".into(), vec![segment], MAX_NODE_ORDINAL + 1),
            Err(InvalidNodeKey::OrdinalOutOfRange)
        );
    }

    /// Trace: FR-389-AC-11, FR-389-AC-12, TC-938.
    #[trace("FR-389-AC-11", "FR-389-AC-12", "TC-938")]
    #[test]
    fn each_fallible_reservation_refuses_without_changing_source() {
        let child = key("child", vec![PathSegment::Text("text".into())], 0);
        let source = key(
            "owner",
            vec![
                PathSegment::Text(String::new()),
                PathSegment::Node(child.clone()),
            ],
            0,
        );
        let original = source.clone();
        let token_bytes = core::mem::size_of::<FlatSegment>();
        let frame_bytes = core::mem::size_of::<CopyFrame<'_>>();
        let drop_bytes = core::mem::size_of::<DropFrame>();
        let arc_bytes = node_arc_bytes().unwrap();
        let new_requests = [2 * token_bytes, drop_bytes, arc_bytes];
        for fail_at in 0..new_requests.len() {
            let mut call = 0;
            let result = NodeKey::try_new_with(
                "owner".into(),
                vec![
                    PathSegment::Text(String::new()),
                    PathSegment::Node(child.clone()),
                ],
                0,
                &mut |requested| {
                    assert_eq!(requested, new_requests[call]);
                    let reject = call == fail_at;
                    call += 1;
                    if reject {
                        Err(InvalidNodeKey::Allocation { requested })
                    } else {
                        Ok(())
                    }
                },
            );
            assert_eq!(
                result,
                Err(NodeKeyConstructionError::Policy(
                    InvalidNodeKey::Allocation {
                        requested: new_requests[fail_at]
                    }
                ))
            );
            assert_eq!(call, fail_at + 1);
        }
        let clone_requests = [
            5,
            2 * token_bytes,
            frame_bytes,
            5,
            token_bytes,
            frame_bytes,
            4,
            drop_bytes,
            arc_bytes,
            drop_bytes,
            arc_bytes,
        ];
        for fail_at in 0..clone_requests.len() {
            let mut call = 0;
            let result = source.try_clone_legacy_with(&mut |requested| {
                assert_eq!(requested, clone_requests[call]);
                let reject = call == fail_at;
                call += 1;
                if reject {
                    Err(InvalidNodeKey::Allocation { requested })
                } else {
                    Ok(())
                }
            });
            assert_eq!(
                result,
                Err(InvalidNodeKey::Allocation {
                    requested: clone_requests[fail_at]
                })
            );
            assert_eq!(call, fail_at + 1);
            assert_eq!(source, original);
        }
        let segment = PathSegment::Node(source.clone());
        for fail_at in 0..clone_requests.len() {
            let mut call = 0;
            let result = segment.try_clone_legacy_with(&mut |requested| {
                assert_eq!(requested, clone_requests[call]);
                let reject = call == fail_at;
                call += 1;
                if reject {
                    Err(InvalidNodeKey::Allocation { requested })
                } else {
                    Ok(())
                }
            });
            assert_eq!(
                result,
                Err(InvalidNodeKey::Allocation {
                    requested: clone_requests[fail_at]
                })
            );
            assert_eq!(call, fail_at + 1);
            assert_eq!(segment, PathSegment::Node(original.clone()));
        }
        let text = PathSegment::Text("text".into());
        assert_eq!(
            text.try_clone_legacy_with(&mut |requested| {
                assert_eq!(requested, 4);
                Err(InvalidNodeKey::Allocation { requested })
            }),
            Err(InvalidNodeKey::Allocation { requested: 4 })
        );
        assert_eq!(text, PathSegment::Text("text".into()));
        let empty = PathSegment::Text(String::new());
        assert_eq!(
            empty.try_clone_legacy_with(&mut |_| panic!("empty text never reserves")),
            Ok(empty)
        );
        let max_tokens = usize::MAX / token_bytes;
        assert_eq!(
            flat_reservation_bytes(max_tokens),
            Ok(max_tokens * token_bytes)
        );
        assert_eq!(
            flat_reservation_bytes(max_tokens + 1),
            Err(InvalidNodeKey::Allocation {
                requested: usize::MAX
            })
        );
        assert_eq!(
            nested_token_count(usize::MAX),
            Err(InvalidNodeKey::Allocation {
                requested: usize::MAX
            })
        );
        assert_eq!(
            NodeKey::try_new_with(
                String::new(),
                vec![PathSegment::Text("x".into())],
                0,
                &mut |_| { panic!("shape refusal precedes reservation") }
            ),
            Err(NodeKeyConstructionError::<()>::Construction(
                InvalidNodeKey::EmptyPackage
            ))
        );
        assert_eq!(
            NodeKey::try_new_with("owner".into(), Vec::new(), 0, &mut |_| {
                panic!("shape refusal precedes reservation")
            }),
            Err(NodeKeyConstructionError::<()>::Construction(
                InvalidNodeKey::EmptyPath
            ))
        );
        assert_eq!(
            NodeKey::try_new_with(
                "owner".into(),
                vec![PathSegment::Text("x".into())],
                MAX_NODE_ORDINAL + 1,
                &mut |_| panic!("shape refusal precedes reservation")
            ),
            Err(NodeKeyConstructionError::<()>::Construction(
                InvalidNodeKey::OrdinalOutOfRange
            ))
        );
    }

    /// Trace: FR-389-AC-15, TC-938.
    #[trace("FR-389-AC-15", "TC-938")]
    #[test]
    fn policy_aware_construction_charges_before_reserve_and_preserves_value() {
        #[derive(Debug, Eq, PartialEq)]
        struct Denied;

        let child = key("child", vec![PathSegment::Text("leaf".into())], 2);
        let path = || {
            vec![
                PathSegment::Text("segment".into()),
                PathSegment::Node(child.clone()),
            ]
        };
        let ordinary = NodeKey::try_new("owner".into(), path(), 7).unwrap();
        let mut requests = Vec::new();
        let charged = NodeKey::try_new_with("owner".into(), path(), 7, &mut |requested| {
            requests.push(requested);
            Ok::<(), Denied>(())
        })
        .unwrap();
        assert_eq!(
            requests,
            [
                2 * core::mem::size_of::<FlatSegment>(),
                core::mem::size_of::<DropFrame>(),
                node_arc_bytes().unwrap(),
            ]
        );
        assert_eq!(charged, ordinary);
        assert_eq!(charged.cmp(&ordinary), Ordering::Equal);
        let hash = |key: &NodeKey| {
            let mut hasher = DefaultHasher::new();
            key.hash(&mut hasher);
            hasher.finish()
        };
        assert_eq!(hash(&charged), hash(&ordinary));

        let package = String::from("owner");
        let owned_path = path();
        let mut observed = None;
        let allocations = allocation_counter::measure(|| {
            observed = Some(NodeKey::try_new_with(package, owned_path, 7, &mut |_| {
                Err(Denied)
            }));
        });
        assert_eq!(
            observed,
            Some(Err(NodeKeyConstructionError::Policy(Denied)))
        );
        assert_eq!(allocations.count_total, 0);
        assert_eq!(allocations.bytes_total, 0);

        for (package, path, ordinal, expected) in [
            (String::new(), path(), 7, InvalidNodeKey::EmptyPackage),
            (
                String::from("owner"),
                Vec::new(),
                7,
                InvalidNodeKey::EmptyPath,
            ),
            (
                String::from("owner"),
                path(),
                MAX_NODE_ORDINAL + 1,
                InvalidNodeKey::OrdinalOutOfRange,
            ),
        ] {
            let result = NodeKey::try_new_with(package, path, ordinal, &mut |_| {
                panic!("invalid shape must refuse before policy callback")
            });
            assert_eq!(
                result,
                Err(NodeKeyConstructionError::<Denied>::Construction(expected))
            );
        }
    }

    #[trace("TC-938", "FR-389-AC-1", "FR-389-AC-7")]
    #[test]
    fn deep_nested_path_clones_compares_hashes_formats_and_drops_on_small_stack() {
        std::thread::Builder::new()
            .stack_size(512 * 1024)
            .spawn(|| {
                let mut node = key("Pkg", vec![PathSegment::Text("root".into())], 0);
                for _ in 0..10_000 {
                    node = key("Pkg", vec![PathSegment::Node(node)], 0);
                }
                let copy = node.clone();
                assert_eq!(node, copy);
                assert_eq!(node.cmp(&copy), core::cmp::Ordering::Equal);
                let mut changed = key("Pkg", vec![PathSegment::Text("root2".into())], 0);
                for _ in 0..10_000 {
                    changed = key("Pkg", vec![PathSegment::Node(changed)], 0);
                }
                assert!(node < changed);
                let hash = |value: &NodeKey| {
                    let mut hasher = DefaultHasher::new();
                    value.hash(&mut hasher);
                    hasher.finish()
                };
                assert_eq!(hash(&node), hash(&copy));
                assert!(alloc::format!("{node:?}").starts_with("NodeKey("));
                let rebuilt = key(node.package(), node.path(), node.ordinal());
                assert_eq!(rebuilt, node);
                let [PathSegment::Node(parent)] =
                    <[PathSegment; 1]>::try_from(node.path()).unwrap()
                else {
                    panic!("one nested path segment")
                };
                assert_eq!(parent.path().len(), 1);
                drop(parent);
                drop(copy);
                drop(changed);
                drop(rebuilt);
                drop(node);
            })
            .expect("spawn small stack")
            .join()
            .expect("deep path operations complete");
    }

    /// Trace: FR-389-AC-1, FR-389-AC-11, FR-389-AC-12, FR-389-AC-14, TC-938.
    #[trace(
        "FR-389-AC-1",
        "FR-389-AC-11",
        "FR-389-AC-12",
        "FR-389-AC-14",
        "TC-938"
    )]
    #[test]
    fn deep_structural_hash_writes_one_word_for_shared_and_independent_keys() {
        struct CountingHasher {
            bytes: usize,
        }

        impl Hasher for CountingHasher {
            fn finish(&self) -> u64 {
                self.bytes as u64
            }

            fn write(&mut self, bytes: &[u8]) {
                self.bytes += bytes.len();
            }
        }

        fn chain(depth: usize) -> NodeKey {
            let mut node = key("leaf", vec![PathSegment::Text("x".into())], 0);
            for _ in 0..depth {
                node = key("owner", vec![PathSegment::Node(node)], 0);
            }
            node
        }

        fn hash_once(key: &NodeKey) -> (usize, u64) {
            let mut counted = CountingHasher { bytes: 0 };
            let allocations = allocation_counter::measure(|| key.hash(&mut counted));
            assert_eq!(allocations.count_total, 0, "hash must not allocate");
            let mut hasher = DefaultHasher::new();
            key.hash(&mut hasher);
            (counted.bytes, hasher.finish())
        }

        std::thread::Builder::new()
            .stack_size(512 * 1024)
            .spawn(|| {
                for depth in [1_000, 10_000] {
                    let shared = chain(depth);
                    let same = chain(depth);
                    let copied = shared.try_clone().expect("fallible copy of deep key");
                    assert_eq!(shared, same, "independent keys at depth {depth}");
                    assert_eq!(shared, copied, "copied key at depth {depth}");
                    let (written, expected_hash) = hash_once(&shared);
                    assert_eq!(
                        written,
                        core::mem::size_of::<u64>(),
                        "hash work at depth {depth}"
                    );
                    assert_eq!(hash_once(&same), (written, expected_hash));
                    assert_eq!(hash_once(&copied), (written, expected_hash));
                }
            })
            .expect("spawn small stack")
            .join()
            .expect("deep hash operations complete");
    }

    /// Trace: FR-389-AC-20, TC-938.
    #[trace("FR-389-AC-20", "TC-938")]
    #[test]
    fn retaining_a_view_is_shallow_and_shared_equality_is_constant_work() {
        fn chain(depth: usize) -> NodeKey {
            let mut node = key("leaf", vec![PathSegment::Text("x".into())], 0);
            for _ in 0..depth {
                node = key("owner", vec![PathSegment::Node(node)], 0);
            }
            node
        }

        std::thread::Builder::new()
            .stack_size(512 * 1024)
            .spawn(|| {
                let deep = chain(10_000);

                construction_probe::reset();
                let retained = deep.view().to_owned();
                let counts = construction_probe::snapshot();
                assert_eq!(counts.shallow_clones, 1, "retaining a view clones one Arc");
                assert_eq!(
                    counts.descendant_visits, 0,
                    "retention does not walk children"
                );
                assert_eq!(
                    counts.descendant_copies, 0,
                    "retention does not copy children"
                );

                construction_probe::reset();
                assert_eq!(retained.cmp(&deep), Ordering::Equal);
                assert_eq!(retained, deep);
                assert_eq!(
                    construction_probe::snapshot().compare_visits,
                    0,
                    "a retained identity compares without structural descent"
                );

                let left = key(
                    "owner",
                    vec![PathSegment::Node(key(
                        "leaf",
                        vec![PathSegment::Text("x".into())],
                        0,
                    ))],
                    0,
                );
                let equal = key(
                    "owner",
                    vec![PathSegment::Node(key(
                        "leaf",
                        vec![PathSegment::Text("x".into())],
                        0,
                    ))],
                    0,
                );
                let greater = key(
                    "owner",
                    vec![PathSegment::Node(key(
                        "leaf",
                        vec![PathSegment::Text("x".into())],
                        1,
                    ))],
                    0,
                );
                assert_eq!(left, equal);
                assert_eq!(left.cmp(&equal), Ordering::Equal);
                assert!(left < greater);
                let mut left_hash = DefaultHasher::new();
                let mut equal_hash = DefaultHasher::new();
                left.hash(&mut left_hash);
                equal.hash(&mut equal_hash);
                assert_eq!(left_hash.finish(), equal_hash.finish());
            })
            .expect("spawn small stack")
            .join()
            .expect("view retention and comparison complete");
    }

    /// Trace: FR-389-AC-14, TC-938.
    #[trace("FR-389-AC-14", "TC-938")]
    #[test]
    fn shared_operand_construction_clone_and_concurrent_drop_are_depth_independent() {
        fn chain(depth: usize) -> NodeKey {
            let mut key = NodeKey::new("leaf", vec![PathSegment::Text("x".into())], 0).unwrap();
            for _ in 0..depth {
                key = NodeKey::new("owner", vec![PathSegment::Node(key)], 0).unwrap();
            }
            key
        }

        fn measured_derived(operand: NodeKey) -> (NodeKey, u64, u64, construction_probe::Counts) {
            let package = String::from("derived");
            let path = vec![PathSegment::Node(operand)];
            let mut result = None;
            construction_probe::reset();
            let allocations = allocation_counter::measure(|| {
                result = Some(NodeKey::new(package, path, 0).unwrap());
            });
            let counts = construction_probe::snapshot();
            (
                result.expect("derived key was constructed"),
                allocations.count_total,
                allocations.bytes_total,
                counts,
            )
        }

        fn write_json_string(output: &mut String, value: &str) {
            use core::fmt::Write;

            output.push('"');
            for character in value.chars() {
                match character {
                    '"' => output.push_str("\\\""),
                    '\\' => output.push_str("\\\\"),
                    '\u{0000}'..='\u{001f}' => {
                        write!(output, "\\u{:04x}", u32::from(character)).unwrap();
                    }
                    other => output.push(other),
                }
            }
            output.push('"');
        }

        fn encode_borrowed_node(view: NodeKeyView<'_>) -> String {
            use core::fmt::Write;

            enum Frame<'a> {
                Node(NodeKeyView<'a>),
                Path(NodePathIter<'a>, u64, bool),
            }

            let mut output = String::new();
            let mut stack = vec![Frame::Node(view)];
            while let Some(frame) = stack.pop() {
                match frame {
                    Frame::Node(node) => {
                        output.push_str("{\"package\":");
                        write_json_string(&mut output, node.package());
                        output.push_str(",\"path\":[");
                        stack.push(Frame::Path(node.path(), node.ordinal(), false));
                    }
                    Frame::Path(mut path, ordinal, already_wrote_segment) => {
                        if let Some(segment) = path.next() {
                            if already_wrote_segment {
                                output.push(',');
                            }
                            stack.push(Frame::Path(path, ordinal, true));
                            match segment {
                                PathSegmentView::Text(text) => {
                                    write_json_string(&mut output, text);
                                }
                                PathSegmentView::Node(child) => stack.push(Frame::Node(child)),
                            }
                        } else {
                            write!(output, "],\"ordinal\":{ordinal}}}").unwrap();
                        }
                    }
                }
            }
            output
        }

        std::thread::Builder::new()
            .stack_size(512 * 1024)
            .spawn(|| {
                let (shallow, shallow_count, shallow_bytes, shallow_visits) =
                    measured_derived(chain(1_000));
                let (deep, deep_count, deep_bytes, deep_visits) = measured_derived(chain(10_000));
                assert_eq!((shallow_count, shallow_bytes), (deep_count, deep_bytes));
                assert_eq!(deep_count, 3, "direct path, drop frame, shared payload");
                for visits in [shallow_visits, deep_visits] {
                    assert_eq!(visits.direct_visits, 1);
                    assert_eq!(visits.direct_moves, 1);
                    assert_eq!(visits.descendant_visits, 0);
                    assert_eq!(visits.descendant_copies, 0);
                }

                for source in [&shallow, &deep] {
                    let mut copied = None;
                    construction_probe::reset();
                    let allocations =
                        allocation_counter::measure(|| copied = Some((*source).clone()));
                    let visits = construction_probe::snapshot();
                    assert_eq!((allocations.count_total, allocations.bytes_total), (0, 0));
                    assert_eq!(visits.shallow_clones, 1);
                    assert_eq!(visits.descendant_visits, 0);
                    assert_eq!(visits.descendant_copies, 0);
                    assert!(Arc::ptr_eq(&source.inner, &copied.unwrap().inner));
                }
                let copied = deep.clone();
                assert!(Arc::ptr_eq(&deep.inner, &copied.inner));
                assert_eq!(deep, copied);

                let encoded = encode_borrowed_node(deep.view());
                let expected = [
                    "{\"package\":\"derived\",\"path\":[",
                    &"{\"package\":\"owner\",\"path\":[".repeat(10_000),
                    "{\"package\":\"leaf\",\"path\":[\"x\"],\"ordinal\":0}",
                    &"],\"ordinal\":0}".repeat(10_001),
                ]
                .concat();
                assert_eq!(encoded, expected);

                let barrier = std::sync::Arc::new(std::sync::Barrier::new(3));
                let workers: Vec<_> = [deep.clone(), copied]
                    .into_iter()
                    .map(|key| {
                        let barrier = barrier.clone();
                        std::thread::Builder::new()
                            .stack_size(512 * 1024)
                            .spawn(move || {
                                barrier.wait();
                                drop(key);
                            })
                            .unwrap()
                    })
                    .collect();
                barrier.wait();
                drop(deep);
                for worker in workers {
                    worker.join().unwrap();
                }
                drop(shallow);
            })
            .unwrap()
            .join()
            .unwrap();
    }

    /// A name that is not `^[A-Za-z_][A-Za-z0-9_]*$` is refused at
    /// `Identifier::new`.
    #[test]
    fn a_non_identifier_name_is_refused() {
        for invalid in ["not an id!", "", "1starts_with_digit", "has-a-dash"] {
            assert_eq!(
                Identifier::new(invalid),
                Err(InvalidIdentifier),
                "{invalid:?} must be refused"
            );
        }
    }

    /// The positive complement of the refusal above.
    #[test]
    fn ordinary_identifiers_are_accepted() {
        for valid in [
            "quantity",
            "source",
            "totalPrice",
            "add",
            "_leading_underscore",
        ] {
            assert!(Identifier::new(valid).is_ok(), "{valid:?} must be accepted");
        }
    }
}
