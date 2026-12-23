// SPDX-License-Identifier: AGPL-3.0-or-later
//! Dense structural ranks for node identities.
//!
//! A rank table orders every structural identity reachable from its inputs in
//! QSpec FR-322's componentwise order. A node enters the table after its
//! nested nodes, so comparing it with an entry reads the nested nodes' order
//! from the table instead of descending into them. Entries sit in a
//! height-balanced tree and nodes are found by sharing address in a second
//! one, so every search is logarithmic in the worst case, whatever order the
//! inputs come in. Every reservation is presented to the caller's policy first
//! with its kind and minimum byte amount.

use alloc::vec::Vec;
use core::{cmp::Ordering, marker::PhantomData};

use arrayvec::ArrayVec;
use ix_trace_rs::implements;

use crate::identity_copy::{array_bytes, retype, IdentityCopyError};

/// A rank table failed at the caller's policy or at a native reservation.
pub(crate) type RankError<PolicyRefusal> = IdentityCopyError<PolicyRefusal>;

/// The storage a rank-table reservation grows.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum RankReservation {
    /// The entry list: one entry per distinct structural identity.
    Entries,
    /// The sharing-address index: one record per pointer-distinct node.
    Addresses,
    /// The traversal worklist of nodes waiting for their nested nodes.
    Worklist,
    Poll,
    ReleaseEntries,
    ReleaseAddresses,
    ReleaseWorklist,
}

/// One reservation a rank table is about to make.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct RankRequest {
    /// The storage the reservation grows.
    pub kind: RankReservation,
    /// The minimum additional bytes of the reservation.
    pub bytes: usize,
}

/// One direct path segment of a [`RankedNode`].
#[derive(Clone, Copy, Debug)]
pub enum RankedSegment<'a, N: ?Sized> {
    /// A segment holding no nested node. Leaves order by `kind`, then `text`
    /// by UTF-8 bytes, then `number`.
    Leaf {
        /// The segment kind's position among the node type's segment kinds.
        kind: u8,
        /// The segment's text, or the empty string for a kind without text.
        text: &'a str,
        /// The segment's number, or zero for a kind without a number.
        number: u64,
    },
    /// A nested node, ordered by its own rank. It orders against a leaf as a
    /// segment of kind [`RankedNode::CHILD_KIND`], after a leaf of that kind.
    Child(&'a N),
}

/// A structural node identity that a rank table can order.
///
/// Two nodes order by package UTF-8 bytes, then direct segments in order (a
/// proper prefix first), then ordinal. The segments a node yields and its
/// sharing address must not change while the node is borrowed, and two
/// borrowed nodes with one sharing address must be the same node.
///
/// Implementors supply identities already admitted under the caller's value
/// and raw-input bounds. Nested identities must form a finite acyclic graph,
/// and segment iterators must be finite and yield promptly. A root iterator
/// supplied to a build obeys the same finite, promptly yielding contract.
pub trait RankedNode {
    /// The kind position of a nested node among the leaf kinds.
    const CHILD_KIND: u8;

    /// The iterator over a node's direct segments.
    type Segments<'a>: Iterator<Item = RankedSegment<'a, Self>>
    where
        Self: 'a;

    /// The owning package name.
    fn package(&self) -> &str;

    /// The ordinal among nodes sharing the package and path.
    fn ordinal(&self) -> u64;

    /// The direct path segments in component order.
    fn segments(&self) -> Self::Segments<'_>;

    /// The address of the node's shared storage: every handle to one stored
    /// node returns the same address.
    fn sharing_address(&self) -> *const ();
}

/// The dense ranks of every structural identity reachable from a list of
/// nodes, borrowed for `'k`. Equal nodes, whichever caller built them, share
/// one rank index.
///
/// A node whose shared storage is in the table is ranked without allocating;
/// any other node is ranked as a bounded probe:
///
/// ```
/// use filament_exact::{Bounds, Cancel, NodeKey, NodeRankTable, PathSegment, StorageBudget, StorageClass, ValueLimits};
/// let bounds = Bounds::new(ValueLimits { integer_bits:128, decimal_digits:40, scale_expansion:40, text_input_bytes:128, text_scalars:128, normalized_scalars:128, unit_edges:128, value_occurrences:128 }, Cancel::new());
/// let storage = StorageBudget::new(StorageClass::Workspace, 4096);
/// let leaf = |text: &str| NodeKey::construct("p".into(), vec![PathSegment::Text(text.into())], 0, &bounds, &storage).unwrap();
/// let (a, c) = (leaf("a"), leaf("c"));
/// let table = NodeRankTable::build_bounded([&c, &a], 2, &bounds, &storage).unwrap();
/// assert_eq!(table.rank_index(&c.clone()), Some(1));
/// assert_eq!(table.rank_probe_bounded(&leaf("c"), &bounds, &storage), Ok(Some(1)));
/// assert_eq!(table.rank_index(&leaf("b")), None);
/// assert_eq!(table.rank_probe_bounded(&leaf("b"), &bounds, &storage), Ok(None));
/// ```
///
/// A table, and each probe, holds at most 2³² − 1 pointer-distinct nodes; a
/// larger one is refused with `Capacity { requested: usize::MAX }`.
pub struct NodeRankTable<'k, N: ?Sized> {
    entries: Vec<Entry<'k, N>>,
    addresses: Vec<AddressRecord>,
    root: Index,
    address_root: Index,
    head: Index,
    _storage: Option<crate::StorageLease>,
}

/// A dense rank, usable only with the table view that produced it.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Rank<'t> {
    index: usize,
    brand: PhantomData<&'t mut &'t ()>,
}

impl Rank<'_> {
    /// The rank's position among the table's distinct identities, from zero.
    pub fn index(self) -> usize {
        self.index
    }
}

/// A branded view of a [`NodeRankTable`]: its ranks carry the brand `'t` of
/// the scope that lent the view, so ranks of two views cannot be compared:
///
/// ```compile_fail
/// use filament_exact::{Bounds, Cancel, NodeKey, NodeRankTable, PathSegment, StorageBudget, StorageClass, ValueLimits};
/// let limits = ValueLimits { integer_bits:64, decimal_digits:64, scale_expansion:64, text_input_bytes:64, text_scalars:64, normalized_scalars:64, unit_edges:64, value_occurrences:64 };
/// let bounds = Bounds::new(limits, Cancel::new());
/// let storage = StorageBudget::new(StorageClass::Workspace, 4096);
/// let key = NodeKey::construct("p".into(), vec![PathSegment::Text("a".into())], 0, &bounds, &storage).unwrap();
/// let table = NodeRankTable::build_bounded([&key], 1, &bounds, &storage).unwrap();
/// table.with_ranks(|outer| {
///     let x = outer.rank(&key).unwrap();
///     table.with_ranks(|inner| {
///         let y = inner.rank(&key).unwrap();
///         x < y
///     })
/// });
/// ```
pub struct NodeRanks<'r, 't, N: ?Sized> {
    table: &'r NodeRankTable<'r, N>,
    brand: PhantomData<&'t mut &'t ()>,
}

/// Build the rank table of `inputs` and every node reachable from them, and
/// lend a branded view of it, with `policy`, to `use_ranks`. `capacity` nodes
/// are reserved up front. `policy` sees each reservation's kind and minimum
/// additional bytes before it is made; its refusal is returned unchanged, and
/// no table is built.
///

#[implements("FR-389-AC-16")]
pub(crate) fn with_node_ranks<'k, N, P, E, R>(
    inputs: impl IntoIterator<Item = &'k N>,
    capacity: usize,
    policy: &mut P,
    use_ranks: impl for<'r, 't> FnOnce(NodeRanks<'r, 't, N>, &mut P) -> R,
) -> Result<R, RankError<E>>
where
    N: RankedNode + ?Sized + 'k,
    P: FnMut(RankRequest) -> Result<(), E>,
{
    let table = NodeRankTable::build(inputs, capacity, policy)?;
    Ok(table.with_ranks(|ranks| use_ranks(ranks, policy)))
}

impl<'k, N: RankedNode + ?Sized> NodeRankTable<'k, N> {
    /// Build the rank table of `inputs` and every node reachable from them,
    /// reserving room for `capacity` nodes up front. `policy` sees each
    /// reservation's kind and minimum additional bytes before it is made; its
    /// refusal is returned unchanged, and no table is built.
    #[implements("FR-389-AC-16")]
    pub(crate) fn build<P, E>(
        inputs: impl IntoIterator<Item = &'k N>,
        capacity: usize,
        policy: &mut P,
    ) -> Result<Self, RankError<E>>
    where
        P: FnMut(RankRequest) -> Result<(), E>,
    {
        Self::build_with_native_hook(inputs, capacity, policy, &mut |_| true)
    }

    /// The number of distinct structural identities in the table.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the table holds no identity.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The rank index of a node whose shared storage is in the table, found
    /// by sharing address without allocating or comparing nodes; `None` for
    /// any other node.
    #[implements("FR-389-AC-16")]
    pub fn rank_index(&self, node: &N) -> Option<usize> {
        let entry = find_address(&self.addresses, self.address_root, address(node))?;
        self.rank_of(entry)
    }

    /// The rank index of the table identity equal to `probe`, or `None` when
    /// no identity equals it. Only the probe's nodes whose storage is not in
    /// the table are visited; `policy` sees each reservation first.
    #[implements("FR-389-AC-16")]
    pub(crate) fn rank_probe_index<P, E>(
        &self,
        probe: &N,
        policy: &mut P,
    ) -> Result<Option<usize>, RankError<E>>
    where
        P: FnMut(RankRequest) -> Result<(), E>,
    {
        self.rank_probe_with_native_hook(probe, policy, &mut |_| true)
    }

    /// Lend a branded view of this table to `use_ranks`.
    #[implements("FR-389-AC-17")]
    pub fn with_ranks<R>(
        &self,
        use_ranks: impl for<'r, 't> FnOnce(NodeRanks<'r, 't, N>) -> R,
    ) -> R {
        use_ranks(NodeRanks {
            table: self,
            brand: PhantomData,
        })
    }
}

impl<'t, N: RankedNode + ?Sized> NodeRanks<'_, 't, N> {
    /// The unbranded table this view lends.
    pub fn table(&self) -> &NodeRankTable<'_, N> {
        self.table
    }

    /// The number of distinct structural identities in the table.
    pub fn len(&self) -> usize {
        self.table.len()
    }

    /// Whether the table holds no identity.
    pub fn is_empty(&self) -> bool {
        self.table.is_empty()
    }

    /// The rank of a node whose shared storage is in the table, found without
    /// allocating or comparing nodes; `None` for any other node.
    #[implements("FR-389-AC-17")]
    pub fn rank(&self, node: &N) -> Option<Rank<'t>> {
        self.table.rank_index(node).map(brand)
    }

    /// The rank of the table identity equal to `probe`, or `None` when no
    /// identity equals it. See [`NodeRankTable::rank_probe_index`].
    #[implements("FR-389-AC-17")]
    pub(crate) fn rank_probe<P, E>(
        &self,
        probe: &N,
        policy: &mut P,
    ) -> Result<Option<Rank<'t>>, RankError<E>>
    where
        P: FnMut(RankRequest) -> Result<(), E>,
    {
        Ok(self.table.rank_probe_index(probe, policy)?.map(brand))
    }
}

fn brand<'t>(index: usize) -> Rank<'t> {
    Rank {
        index,
        brand: PhantomData,
    }
}

const NONE: Index = Index::MAX;
/// The most pointer-distinct nodes a table or probe holds: record links are
/// 32-bit indices below the `NONE` marker, so 2³² − 1 records. A larger build
/// or probe returns `Capacity { requested: usize::MAX }`.
#[cfg(test)]
const MAX_NODES: usize = Index::MAX as usize;
/// Labels lie in `1..LABEL_END`; zero and `LABEL_END` bound the order list.
const LABEL_END: u64 = 1 << 63;
const MINIMUM_CAPACITY: usize = 4;

fn address<N: RankedNode + ?Sized>(node: &N) -> usize {
    node.sharing_address().addr()
}

#[cfg(test)]
pub(crate) mod work_probe {
    use std::cell::Cell;

    std::thread_local! {
        static WORK: Cell<usize> = const { Cell::new(0) };
    }

    pub(crate) fn reset() {
        WORK.with(|work| work.set(0));
    }

    pub(crate) fn snapshot() -> usize {
        WORK.with(Cell::get)
    }

    pub(super) fn add(steps: usize) {
        WORK.with(|work| work.set(work.get() + steps));
    }
}

/// Count `steps` units of work: a tree level, a segment pair, a compared
/// byte, a relabelled entry or a traversal visit.
fn work(steps: usize) {
    #[cfg(test)]
    work_probe::add(steps);
    #[cfg(not(test))]
    let _ = steps;
}

/// Compare two strings, counting the bytes a comparison may read.
fn compare_text(left: &str, right: &str, poll: &mut impl FnMut() -> bool) -> Option<Ordering> {
    work(left.len().min(right.len()));
    for (a, b) in left.bytes().zip(right.bytes()) {
        if !poll() {
            return None;
        }
        let order = a.cmp(&b);
        if order.is_ne() {
            return Some(order);
        }
    }
    Some(left.len().cmp(&right.len()))
}

fn checkpoint<E>(
    policy: &mut impl FnMut(RankRequest) -> Result<(), E>,
) -> Result<(), RankError<E>> {
    policy(RankRequest {
        kind: RankReservation::Poll,
        bytes: 0,
    })
    .map_err(IdentityCopyError::Policy)
}

fn release_kind(kind: RankReservation) -> RankReservation {
    match kind {
        RankReservation::Entries => RankReservation::ReleaseEntries,
        RankReservation::Addresses => RankReservation::ReleaseAddresses,
        RankReservation::Worklist => RankReservation::ReleaseWorklist,
        other => other,
    }
}

#[implements("FR-389-AC-16")]
fn reserve<T, E>(
    list: &mut Vec<T>,
    kind: RankReservation,
    additional: usize,
    policy: &mut impl FnMut(RankRequest) -> Result<(), E>,
    native: &mut impl FnMut(usize) -> bool,
) -> Result<(), RankError<E>> {
    checkpoint(policy)?;
    let capacity = list.len().checked_add(additional).ok_or_else(too_many)?;
    let bytes = array_bytes::<T>(capacity).map_err(retype)?;
    let old_bytes = array_bytes::<T>(list.capacity()).map_err(retype)?;
    policy(RankRequest { kind, bytes }).map_err(IdentityCopyError::Policy)?;
    if !native(bytes) {
        return Err(IdentityCopyError::Allocation { requested: bytes });
    }
    let mut replacement = Vec::new();
    replacement
        .try_reserve_exact(capacity)
        .map_err(|_| IdentityCopyError::Allocation { requested: bytes })?;
    for item in core::mem::take(list) {
        checkpoint(policy)?;
        replacement.push(item);
    }
    *list = replacement;
    if old_bytes != 0 {
        policy(RankRequest {
            kind: release_kind(kind),
            bytes: old_bytes,
        })
        .map_err(IdentityCopyError::Policy)?;
    }
    Ok(())
}

fn push<T, E>(
    list: &mut Vec<T>,
    kind: RankReservation,
    item: T,
    policy: &mut impl FnMut(RankRequest) -> Result<(), E>,
    native: &mut impl FnMut(usize) -> bool,
) -> Result<(), RankError<E>> {
    checkpoint(policy)?;
    if list.len() == list.capacity() {
        let additional = list.capacity().max(MINIMUM_CAPACITY);
        reserve(list, kind, additional, policy, native)?;
    }
    list.push(item);
    Ok(())
}

/// A record index; `NONE` marks an absent link.
type Index = u32;

/// The capacity error for a table or probe past `MAX_NODES` records.
fn too_many<E>() -> RankError<E> {
    IdentityCopyError::Capacity {
        requested: usize::MAX,
    }
}

/// The index the next record of `list` takes, or `None` past `MAX_NODES`.
fn next_index(len: usize) -> Option<Index> {
    Index::try_from(len).ok().filter(|index| *index != NONE)
}

fn at(index: Index) -> usize {
    index as usize
}

/// Height-balanced tree links stored in each record. A record holds no
/// parent link: insertion keeps its search path on the call stack.
#[derive(Clone, Copy)]
struct Links {
    left: Index,
    right: Index,
    height: u8,
}

const LEAF: Links = Links {
    left: NONE,
    right: NONE,
    height: 1,
};

/// The deepest tree of `MAX_NODES` records under the height-balance rule
/// is below 1.45 log₂(2³²) < 48 levels.
const MAX_PATH: usize = 64;

/// The ancestors of a new leaf, from the root, with the side taken at each.
type Path = ArrayVec<(Index, bool), MAX_PATH>;

trait Linked {
    fn links(&self) -> &Links;
    fn links_mut(&mut self) -> &mut Links;
}

fn height<T: Linked>(nodes: &[T], index: Index) -> u8 {
    // `NONE` is past the end of any record list.
    nodes.get(at(index)).map_or(0, |node| node.links().height)
}

fn links_of<T: Linked>(nodes: &[T], index: Index) -> Option<Links> {
    nodes.get(at(index)).map(|node| *node.links())
}

fn links_of_mut<T: Linked>(nodes: &mut [T], index: Index) -> Option<&mut Links> {
    nodes.get_mut(at(index)).map(Linked::links_mut)
}

fn update_height<T: Linked>(nodes: &mut [T], index: Index) -> Option<()> {
    let links = links_of(nodes, index)?;
    let taller = height(nodes, links.left).max(height(nodes, links.right));
    links_of_mut(nodes, index)?.height = taller.saturating_add(1);
    Some(())
}

/// Rotate the subtree at `top` toward `left` and return its new top.
fn rotate<T: Linked>(nodes: &mut [T], top: Index, left: bool) -> Option<Index> {
    let links = links_of(nodes, top)?;
    let lifted = if left { links.right } else { links.left };
    let below = links_of(nodes, lifted)?;
    if left {
        links_of_mut(nodes, top)?.right = below.left;
        links_of_mut(nodes, lifted)?.left = top;
    } else {
        links_of_mut(nodes, top)?.left = below.right;
        links_of_mut(nodes, lifted)?.right = top;
    }
    update_height(nodes, top)?;
    update_height(nodes, lifted)?;
    Some(lifted)
}

/// Restore the height balance of the subtree at `index` and return its top.
fn balance<T: Linked>(nodes: &mut [T], index: Index) -> Option<Index> {
    update_height(nodes, index)?;
    let links = links_of(nodes, index)?;
    let (low, high) = (height(nodes, links.left), height(nodes, links.right));
    if low > high.saturating_add(1) {
        let inner = links_of(nodes, links.left)?;
        if height(nodes, inner.left) < height(nodes, inner.right) {
            let child = rotate(nodes, links.left, true)?;
            links_of_mut(nodes, index)?.left = child;
        }
        rotate(nodes, index, false)
    } else if high > low.saturating_add(1) {
        let inner = links_of(nodes, links.right)?;
        if height(nodes, inner.right) < height(nodes, inner.left) {
            let child = rotate(nodes, links.right, false)?;
            links_of_mut(nodes, index)?.right = child;
        }
        rotate(nodes, index, true)
    } else {
        Some(index)
    }
}

/// Attach the leaf `new` below the last record of `path` and restore balance
/// up to the root. The tree's height stays within 1.45 log₂ of its size.
/// `None` when a link names no record.
#[implements("FR-389-AC-16")]
fn attach<T: Linked>(nodes: &mut [T], root: &mut Index, path: &Path, new: Index) -> Option<()> {
    *links_of_mut(nodes, new)? = LEAF;
    let Some(&(parent, left)) = path.last() else {
        *root = new;
        return Some(());
    };
    if left {
        links_of_mut(nodes, parent)?.left = new;
    } else {
        links_of_mut(nodes, parent)?.right = new;
    }
    for (depth, &(index, _)) in path.iter().enumerate().rev() {
        work(1);
        let top = balance(nodes, index)?;
        if top != index {
            match depth.checked_sub(1).and_then(|above| path.get(above)) {
                None => *root = top,
                Some(&(above, true)) => links_of_mut(nodes, above)?.left = top,
                Some(&(above, false)) => links_of_mut(nodes, above)?.right = top,
            }
        }
    }
    Some(())
}

/// One sharing address and the entry (or probe result) it maps to.
struct AddressRecord {
    address: usize,
    value: Index,
    links: Links,
}

impl Linked for AddressRecord {
    fn links(&self) -> &Links {
        &self.links
    }
    fn links_mut(&mut self) -> &mut Links {
        &mut self.links
    }
}

fn find_address(records: &[AddressRecord], root: Index, address: usize) -> Option<Index> {
    let mut index = root;
    while index != NONE {
        work(1);
        let record = records.get(at(index))?;
        index = match address.cmp(&record.address) {
            Ordering::Equal => return Some(record.value),
            Ordering::Less => record.links.left,
            Ordering::Greater => record.links.right,
        };
    }
    None
}

/// Record an address known to be absent.
fn insert_address<E>(
    records: &mut Vec<AddressRecord>,
    root: &mut Index,
    address: usize,
    value: Index,
    policy: &mut impl FnMut(RankRequest) -> Result<(), E>,
    native: &mut impl FnMut(usize) -> bool,
) -> Result<(), RankError<E>> {
    let mut path = Path::new();
    let mut index = *root;
    while index != NONE {
        work(1);
        let record = records.get(at(index)).ok_or_else(too_many)?;
        let left = address < record.address;
        path.try_push((index, left)).map_err(|_| too_many())?;
        index = if left {
            record.links.left
        } else {
            record.links.right
        };
    }
    let new = next_index(records.len()).ok_or_else(too_many)?;
    push(
        records,
        RankReservation::Addresses,
        AddressRecord {
            address,
            value,
            links: LEAF,
        },
        policy,
        native,
    )?;
    attach(records, root, &path, new).ok_or_else(too_many)
}

struct Entry<'k, N: ?Sized> {
    node: &'k N,
    /// Order-maintenance label while the table is built (labels increase in
    /// rank order), then the entry's dense rank.
    label: u64,
    links: Links,
    /// The neighbours in rank order.
    previous: Index,
    next: Index,
}

impl<N: ?Sized> Linked for Entry<'_, N> {
    fn links(&self) -> &Links {
        &self.links
    }
    fn links_mut(&mut self) -> &mut Links {
        &mut self.links
    }
}

/// Where a node absent from the order tree would be attached.
struct Slot {
    path: Path,
    previous: Index,
    next: Index,
}

impl<'k, N: RankedNode + ?Sized> NodeRankTable<'k, N> {
    fn build_with_native_hook<E>(
        inputs: impl IntoIterator<Item = &'k N>,
        capacity: usize,
        policy: &mut impl FnMut(RankRequest) -> Result<(), E>,
        native: &mut impl FnMut(usize) -> bool,
    ) -> Result<Self, RankError<E>> {
        Self::build_controlled(
            inputs,
            capacity,
            &mut |request| match request.kind {
                RankReservation::Poll
                | RankReservation::ReleaseEntries
                | RankReservation::ReleaseAddresses
                | RankReservation::ReleaseWorklist => Ok(()),
                _ => policy(request),
            },
            native,
        )
    }

    fn build_controlled<E>(
        inputs: impl IntoIterator<Item = &'k N>,
        capacity: usize,
        policy: &mut impl FnMut(RankRequest) -> Result<(), E>,
        native: &mut impl FnMut(usize) -> bool,
    ) -> Result<Self, RankError<E>> {
        let mut table = Self {
            entries: Vec::new(),
            addresses: Vec::new(),
            root: NONE,
            address_root: NONE,
            head: NONE,
            _storage: None,
        };
        // At most 2³² − 1 records: a capacity that does not fit an index.
        if Index::try_from(capacity).is_err() {
            return Err(too_many());
        }
        if capacity > 0 {
            reserve(
                &mut table.addresses,
                RankReservation::Addresses,
                capacity,
                policy,
                native,
            )?;
            reserve(
                &mut table.entries,
                RankReservation::Entries,
                capacity,
                policy,
                native,
            )?;
        }
        let mut pending: Vec<(&'k N, bool)> = Vec::new();
        for input in inputs {
            checkpoint(policy)?;
            if table.find(input).is_some() {
                continue;
            }
            push(
                &mut pending,
                RankReservation::Worklist,
                (input, false),
                policy,
                native,
            )?;
            while let Some((node, finish)) = pending.pop() {
                checkpoint(policy)?;
                if table.find(node).is_some() {
                    continue;
                }
                if finish {
                    let entry = table.insert(node, policy, native)?;
                    insert_address(
                        &mut table.addresses,
                        &mut table.address_root,
                        address(node),
                        entry,
                        policy,
                        native,
                    )?;
                    continue;
                }
                push(
                    &mut pending,
                    RankReservation::Worklist,
                    (node, true),
                    policy,
                    native,
                )?;
                for segment in node.segments() {
                    checkpoint(policy)?;
                    work(1);
                    if let RankedSegment::Child(child) = segment {
                        if table.find(child).is_none() {
                            push(
                                &mut pending,
                                RankReservation::Worklist,
                                (child, false),
                                policy,
                                native,
                            )?;
                        }
                    }
                }
            }
        }
        // Dense ranks replace the labels; they keep the same order.
        let (mut index, mut rank) = (table.head, 0);
        while index != NONE {
            checkpoint(policy)?;
            work(1);
            let entry = table.entries.get_mut(at(index)).ok_or_else(too_many)?;
            entry.label = rank;
            rank += 1;
            index = entry.next;
        }
        Ok(table)
    }

    /// The entry of a node already in the table, by sharing address.
    fn find(&self, node: &N) -> Option<Index> {
        find_address(&self.addresses, self.address_root, address(node))
    }

    fn entry(&self, index: Index) -> Option<&Entry<'k, N>> {
        self.entries.get(at(index))
    }

    fn entry_mut(&mut self, index: Index) -> Option<&mut Entry<'k, N>> {
        self.entries.get_mut(at(index))
    }

    fn label_of(&self, node: &N) -> Option<u64> {
        self.entry(self.find(node)?).map(|entry| entry.label)
    }

    /// The order of `node` against entry `index`. A nested node of `node` is
    /// resolved to a label by `resolve`; `None` when one has no identity in
    /// the table.
    #[implements("FR-389-AC-16")]
    fn compare(
        &self,
        node: &N,
        index: Index,
        resolve: &impl Fn(&N) -> Option<u64>,
        poll: &mut impl FnMut() -> bool,
    ) -> Option<Ordering> {
        if !poll() {
            return None;
        }
        work(1);
        let other = self.entry(index)?.node;
        let package = compare_text(node.package(), other.package(), poll)?;
        if package.is_ne() {
            return Some(package);
        }
        let (mut left, mut right) = (node.segments(), other.segments());
        loop {
            if !poll() {
                return None;
            }
            work(1);
            let order = match (left.next(), right.next()) {
                (None, None) => return Some(node.ordinal().cmp(&other.ordinal())),
                (None, Some(_)) => return Some(Ordering::Less),
                (Some(_), None) => return Some(Ordering::Greater),
                (Some(a), Some(b)) => match (a, b) {
                    (
                        RankedSegment::Leaf {
                            kind: a,
                            text: x,
                            number: m,
                        },
                        RankedSegment::Leaf {
                            kind: b,
                            text: y,
                            number: n,
                        },
                    ) => {
                        let kind = a.cmp(&b);
                        if kind.is_ne() {
                            kind
                        } else {
                            compare_text(x, y, poll)?.then(m.cmp(&n))
                        }
                    }
                    (RankedSegment::Leaf { kind, .. }, RankedSegment::Child(_)) => {
                        kind.cmp(&N::CHILD_KIND).then(Ordering::Less)
                    }
                    (RankedSegment::Child(_), RankedSegment::Leaf { kind, .. }) => {
                        N::CHILD_KIND.cmp(&kind).then(Ordering::Greater)
                    }
                    (RankedSegment::Child(a), RankedSegment::Child(b)) => {
                        resolve(a)?.cmp(&self.label_of(b)?)
                    }
                },
            };
            if order.is_ne() {
                return Some(order);
            }
        }
    }

    /// The entry equal to `node`, or the place it belongs in the order tree.
    /// `None` when a nested node has no identity in the table, a link names no
    /// entry, or the path outgrows [`MAX_PATH`], which a balanced tree never does.
    fn search(
        &self,
        node: &N,
        resolve: &impl Fn(&N) -> Option<u64>,
        poll: &mut impl FnMut() -> bool,
    ) -> Option<Result<Index, Slot>> {
        let mut slot = Slot {
            path: Path::new(),
            previous: NONE,
            next: NONE,
        };
        let mut index = self.root;
        while index != NONE {
            let left = match self.compare(node, index, resolve, poll)? {
                Ordering::Equal => return Some(Ok(index)),
                Ordering::Less => {
                    slot.next = index;
                    true
                }
                Ordering::Greater => {
                    slot.previous = index;
                    false
                }
            };
            slot.path.try_push((index, left)).ok()?;
            let links = self.entry(index)?.links;
            index = if left { links.left } else { links.right };
        }
        Some(Err(slot))
    }

    /// The entry of `node`, whose nested nodes are already in the table.
    #[implements("FR-389-AC-16")]
    fn insert<E>(
        &mut self,
        node: &'k N,
        policy: &mut impl FnMut(RankRequest) -> Result<(), E>,
        native: &mut impl FnMut(usize) -> bool,
    ) -> Result<Index, RankError<E>> {
        let mut failure = None;
        let found = self.search(
            node,
            &|child| self.label_of(child),
            &mut || match checkpoint(policy) {
                Ok(()) => true,
                Err(error) => {
                    failure = Some(error);
                    false
                }
            },
        );
        if let Some(error) = failure {
            return Err(error);
        }
        // A node enters the table after its nested nodes, so a search that
        // cannot finish has outgrown the table's records.
        let found = found.ok_or_else(too_many)?;
        let slot = match found {
            Ok(entry) => return Ok(entry),
            Err(slot) => slot,
        };
        let entry = next_index(self.entries.len()).ok_or_else(too_many)?;
        push(
            &mut self.entries,
            RankReservation::Entries,
            Entry {
                node,
                label: 0,
                links: LEAF,
                previous: slot.previous,
                next: slot.next,
            },
            policy,
            native,
        )?;
        if slot.previous == NONE {
            self.head = entry;
        } else {
            self.entry_mut(slot.previous).ok_or_else(too_many)?.next = entry;
        }
        if slot.next != NONE {
            self.entry_mut(slot.next).ok_or_else(too_many)?.previous = entry;
        }
        let mut failure = None;
        let labelled = self.label(entry, &mut || match checkpoint(policy) {
            Ok(()) => true,
            Err(error) => {
                failure = Some(error);
                false
            }
        });
        if let Some(error) = failure {
            return Err(error);
        }
        if labelled.is_none() {
            return Err(too_many());
        }
        attach(&mut self.entries, &mut self.root, &slot.path, entry).ok_or_else(too_many)?;
        Ok(entry)
    }

    /// Give a newly linked entry a label between its neighbours, spreading
    /// the labels of the smallest sparse enclosing range when they touch.
    /// `None` when the label space is exhausted or a link names no entry.
    #[implements("FR-389-AC-16")]
    fn label(&mut self, entry: Index, poll: &mut impl FnMut() -> bool) -> Option<()> {
        let previous = self.entry(entry)?.previous;
        let next = self.entry(entry)?.next;
        let low = if previous == NONE {
            0
        } else {
            self.entry(previous)?.label
        };
        let high = if next == NONE {
            LABEL_END
        } else {
            self.entry(next)?.label
        };
        if high - low >= 2 {
            self.entry_mut(entry)?.label = low + (high - low) / 2;
            return Some(());
        }
        let (mut first, mut last, mut count) = (entry, entry, 1_u64);
        // The density allowed in a range of 2^bits labels is 1.6^bits, held
        // in 32.32 fixed point.
        let mut density: u128 = 1 << 32;
        for bits in 1..=63_u32 {
            if !poll() {
                return None;
            }
            density = density * 8 / 5;
            let size = 1_u64 << bits;
            let base = low & !(size - 1);
            let (start, end) = (base.max(1), base + size);
            loop {
                if !poll() {
                    return None;
                }
                let before = self.entry(first)?.previous;
                if before == NONE || self.entry(before)?.label < start {
                    break;
                }
                work(1);
                first = before;
                count += 1;
            }
            loop {
                if !poll() {
                    return None;
                }
                let after = self.entry(last)?.next;
                if after == NONE || self.entry(after)?.label >= end {
                    break;
                }
                work(1);
                last = after;
                count += 1;
            }
            let span = end - start;
            if u128::from(count) <= density >> 32 && count <= span {
                let spacing = span.checked_div(count)?;
                let (mut index, mut label) = (first, start);
                loop {
                    if !poll() {
                        return None;
                    }
                    work(1);
                    self.entry_mut(index)?.label = label;
                    if index == last {
                        return Some(());
                    }
                    label += spacing;
                    index = self.entry(index)?.next;
                }
            }
        }
        None
    }

    /// The entry equal to `probe`, visiting only probe nodes whose storage is
    /// not in the table.
    #[implements("FR-389-AC-16")]
    fn probe<'p, E>(
        &self,
        probe: &'p N,
        policy: &mut impl FnMut(RankRequest) -> Result<(), E>,
        native: &mut impl FnMut(usize) -> bool,
    ) -> Result<Option<Index>, RankError<E>> {
        if let Some(entry) = self.find(probe) {
            return Ok(Some(entry));
        }
        let mut local: Vec<AddressRecord> = Vec::new();
        let mut local_root = NONE;
        let mut pending: Vec<(&'p N, bool)> = Vec::new();
        push(
            &mut pending,
            RankReservation::Worklist,
            (probe, false),
            policy,
            native,
        )?;
        while let Some((node, finish)) = pending.pop() {
            checkpoint(policy)?;
            let here = address(node);
            if self.find(node).is_some() || find_address(&local, local_root, here).is_some() {
                continue;
            }
            if finish {
                let resolve = |child: &N| {
                    let entry = match self.find(child) {
                        Some(entry) => entry,
                        None => find_address(&local, local_root, address(child))
                            .filter(|entry| *entry != NONE)?,
                    };
                    self.entry(entry).map(|entry| entry.label)
                };
                let mut failure = None;
                let found = self.search(node, &resolve, &mut || match checkpoint(policy) {
                    Ok(()) => true,
                    Err(error) => {
                        failure = Some(error);
                        false
                    }
                });
                if let Some(error) = failure {
                    return Err(error);
                }
                let entry = match found {
                    Some(Ok(entry)) => entry,
                    Some(Err(_)) | None => NONE,
                };
                insert_address(&mut local, &mut local_root, here, entry, policy, native)?;
                continue;
            }
            push(
                &mut pending,
                RankReservation::Worklist,
                (node, true),
                policy,
                native,
            )?;
            for segment in node.segments() {
                checkpoint(policy)?;
                work(1);
                if let RankedSegment::Child(child) = segment {
                    if self.find(child).is_none()
                        && find_address(&local, local_root, address(child)).is_none()
                    {
                        push(
                            &mut pending,
                            RankReservation::Worklist,
                            (child, false),
                            policy,
                            native,
                        )?;
                    }
                }
            }
        }
        Ok(find_address(&local, local_root, address(probe)).filter(|entry| *entry != NONE))
    }

    fn rank_probe_with_native_hook<E>(
        &self,
        probe: &N,
        policy: &mut impl FnMut(RankRequest) -> Result<(), E>,
        native: &mut impl FnMut(usize) -> bool,
    ) -> Result<Option<usize>, RankError<E>> {
        self.probe(
            probe,
            &mut |request| match request.kind {
                RankReservation::Poll
                | RankReservation::ReleaseEntries
                | RankReservation::ReleaseAddresses
                | RankReservation::ReleaseWorklist => Ok(()),
                _ => policy(request),
            },
            native,
        )?
        .map(|entry| self.rank_of(entry).ok_or_else(too_many))
        .transpose()
    }

    fn rank_of(&self, entry: Index) -> Option<usize> {
        // Ranks are below `MAX_NODES`, so they fit `usize` on every target.
        self.entry(entry).map(|entry| entry.label as usize)
    }
}

struct RankStorage<'a> {
    bounds: &'a crate::Bounds,
    storage: &'a crate::StorageBudget,
    leases: [Option<crate::StorageLease>; 3],
}
impl<'a> RankStorage<'a> {
    fn new(bounds: &'a crate::Bounds, storage: &'a crate::StorageBudget) -> Self {
        Self {
            bounds,
            storage,
            leases: [None, None, None],
        }
    }
    fn apply(&mut self, request: RankRequest) -> Result<(), crate::Stop> {
        self.bounds.poll()?;
        let [entries, addresses, worklist] = &mut self.leases;
        let (held, release) = match request.kind {
            RankReservation::Entries => (entries, false),
            RankReservation::Addresses => (addresses, false),
            RankReservation::Worklist => (worklist, false),
            RankReservation::ReleaseEntries => (entries, true),
            RankReservation::ReleaseAddresses => (addresses, true),
            RankReservation::ReleaseWorklist => (worklist, true),
            RankReservation::Poll => return Ok(()),
        };
        let bytes = crate::length_amount(request.bytes);
        if release {
            // A block is released only after it was admitted.
            let Some(lease) = held.as_mut() else {
                return Ok(());
            };
            return lease.resize(lease.bytes().saturating_sub(bytes));
        }
        let next = self.storage.reserve(bytes)?;
        match held.as_mut() {
            Some(existing) => join(existing, next)?,
            None => *held = Some(next),
        }
        Ok(())
    }
    fn retained(&mut self) -> Result<Option<crate::StorageLease>, crate::Stop> {
        let [entries, addresses, _] = &mut self.leases;
        let mut retained = entries.take();
        if let Some(addresses) = addresses.take() {
            match retained.as_mut() {
                Some(existing) => join(existing, addresses)?,
                None => retained = Some(addresses),
            }
        }
        Ok(retained)
    }
}

/// Merge two leases of one owner. `merge` refuses only another owner or a
/// byte total past `u64`, neither of which one rank table's leases reach.
fn join(held: &mut crate::StorageLease, next: crate::StorageLease) -> Result<(), crate::Stop> {
    held.merge(next).map_err(|_| {
        crate::Stop::Physical(crate::PhysicalStop::Capacity {
            requested: crate::Needed::Unrepresentable,
        })
    })
}

fn rank_stop(error: RankError<crate::Stop>) -> crate::Stop {
    match error {
        IdentityCopyError::Policy(stop) => stop,
        IdentityCopyError::Cancelled(cause) => crate::Stop::Cancelled { cause },
        IdentityCopyError::Storage(cause) => crate::Stop::Physical(cause),
        IdentityCopyError::Allocation { requested } => {
            crate::Stop::Physical(crate::PhysicalStop::Allocation {
                requested_bytes: requested,
            })
        }
        IdentityCopyError::Capacity { requested } => {
            crate::Stop::Physical(crate::PhysicalStop::Capacity {
                requested: crate::Needed::from_size(requested as u128),
            })
        }
    }
}

impl<'k, N: RankedNode + ?Sized> NodeRankTable<'k, N> {
    /// Rank reachable structural nodes under live storage and cancellation.
    ///
    /// Consumes a finite iterator directly. The caller supplies admitted
    /// acyclic identities as specified by [`RankedNode`]. Room for
    /// `capacity` nodes is reserved up front, and the retained table owns
    /// its reservation until drop.
    #[implements("FR-389-AC-16", "FR-389-AC-18")]
    pub fn build_bounded(
        inputs: impl IntoIterator<Item = &'k N>,
        capacity: usize,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        bounds.poll()?;
        let mut owner = RankStorage::new(bounds, storage);
        let mut result = Self::build_controlled(
            inputs,
            capacity,
            &mut |request| owner.apply(request),
            &mut |_| true,
        )
        .map_err(rank_stop)?;
        bounds.poll()?;
        result._storage = owner.retained()?;
        Ok(result)
    }
    /// Find the dense rank of an independently built probe, with temporary traversal storage.
    #[implements("FR-389-AC-16", "FR-389-AC-18")]
    pub fn rank_probe_bounded(
        &self,
        probe: &N,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Option<usize>, crate::Stop> {
        bounds.poll()?;
        let mut owner = RankStorage::new(bounds, storage);
        let index = self
            .probe(probe, &mut |request| owner.apply(request), &mut |_| true)
            .map_err(rank_stop)?;
        bounds.poll()?;
        index
            .map(|entry| self.rank_of(entry).ok_or_else(too_many))
            .transpose()
            .map_err(rank_stop)
    }
}

impl<'t, N: RankedNode + ?Sized> NodeRanks<'_, 't, N> {
    /// Find a probe's rank in this branded scope using a bounded owner.
    #[implements("FR-389-AC-17", "FR-389-AC-18")]
    pub fn rank_probe_bounded(
        &self,
        probe: &N,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Option<Rank<'t>>, crate::Stop> {
        self.table
            .rank_probe_bounded(probe, bounds, storage)
            .map(|index| {
                index.map(|index| Rank {
                    index,
                    brand: PhantomData,
                })
            })
    }
}

#[cfg(test)]
mod tests {
    use alloc::{format, string::ToString, vec::Vec};
    use std::collections::hash_map::DefaultHasher;
    use std::collections::HashSet;
    use std::hash::{Hash, Hasher};

    use ix_trace_rs::trace;

    use super::*;
    use crate::node::{construction_probe, NodeKey, PathSegment};

    #[test]
    #[trace("FR-389-AC-16", "FR-389-AC-17", "FR-418-AC-15", "FR-421-AC-1")]
    fn bounded_rank_storage_and_cancellation() {
        use std::sync::{
            atomic::{AtomicU64, Ordering as AtomicOrdering},
            Arc, OnceLock,
        };
        let package = "a".repeat(2048);
        let first = key(&package, vec![text("a")], 0);
        let second = key(&package, vec![text("b")], 0);
        let equal = key(&package, vec![text("a")], 0);
        let missing = key(&package, vec![text("c")], 0);
        let limits = crate::ValueLimits {
            integer_bits: 64,
            decimal_digits: 64,
            scale_expansion: 64,
            text_input_bytes: 4096,
            text_scalars: 4096,
            normalized_scalars: 4096,
            unit_edges: 64,
            value_occurrences: 3,
        };
        let owner = crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 20);
        let peak = Arc::new(AtomicU64::new(0));
        let measured = peak.clone();
        let measured_owner = owner.clone();
        let bounds = crate::Bounds::new(
            limits,
            crate::Cancel::observing(move || {
                measured.fetch_max(measured_owner.live(), AtomicOrdering::Relaxed);
            }),
        );
        let roots = [&second, &first];
        let table = NodeRankTable::build_bounded(roots, 2, &bounds, &owner).unwrap();
        assert_eq!(table.rank_index(&first), Some(0));
        assert_eq!(table.rank_index(&second), Some(1));
        let maximum = peak.load(AtomicOrdering::Relaxed).max(owner.live());
        assert!(maximum > 0);
        let probe_owner = crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 20);
        assert_eq!(
            table
                .rank_probe_bounded(&equal, &bounds, &probe_owner)
                .unwrap(),
            Some(0)
        );
        assert_eq!(
            table
                .rank_probe_bounded(&missing, &bounds, &probe_owner)
                .unwrap(),
            None
        );
        assert_eq!(probe_owner.live(), 0);
        drop(table);
        assert_eq!(owner.live(), 0);
        let exact = crate::StorageBudget::new(crate::StorageClass::Workspace, maximum);
        let ordinary = crate::Bounds::new(limits, crate::Cancel::new());
        drop(NodeRankTable::build_bounded(roots, 2, &ordinary, &exact).unwrap());
        assert_eq!(exact.live(), 0);
        let short = crate::StorageBudget::new(crate::StorageClass::Workspace, maximum - 1);
        assert!(matches!(
            NodeRankTable::build_bounded(roots, 2, &ordinary, &short),
            Err(crate::Stop::Physical(
                crate::PhysicalStop::WorkspaceLimit { .. }
            ))
        ));
        assert_eq!(short.live(), 0);
        work_probe::reset();
        let slot = Arc::new(OnceLock::<crate::Cancel>::new());
        let observed = slot.clone();
        let cancel = crate::Cancel::observing(move || {
            if work_probe::snapshot() > 100 {
                observed
                    .get()
                    .unwrap()
                    .cancel(crate::CancelCause::Requested);
            }
        });
        slot.set(cancel.clone()).unwrap();
        assert!(matches!(
            NodeRankTable::build_bounded(roots, 2, &crate::Bounds::new(limits, cancel), &owner),
            Err(crate::Stop::Cancelled {
                cause: crate::CancelCause::Requested
            })
        ));
        assert_eq!(owner.live(), 0);
    }

    /// The constant of FR-389-AC-16's linear work bound in the counted units
    /// described in TC-967.
    const WORK_FACTOR: usize = 8;

    fn key(package: &str, path: Vec<PathSegment>, ordinal: u64) -> NodeKey {
        NodeKey::new(package, path, ordinal).unwrap()
    }

    fn text(value: &str) -> PathSegment {
        PathSegment::Text(value.to_string())
    }

    fn log_bound(nodes: usize) -> usize {
        (usize::BITS - nodes.leading_zeros()) as usize
    }

    fn accept(_: RankRequest) -> Result<(), ()> {
        Ok(())
    }

    fn hash(key: &NodeKey) -> u64 {
        let mut hasher = DefaultHasher::new();
        key.hash(&mut hasher);
        hasher.finish()
    }

    /// The pointer-distinct nodes reachable from `roots` and not in `known`,
    /// and their summed weight (1 + direct segments + package and text bytes).
    fn weight(roots: &[&NodeKey], known: &HashSet<usize>) -> (HashSet<usize>, usize) {
        let mut seen = HashSet::new();
        let mut pending: Vec<&NodeKey> = roots.to_vec();
        let mut total = 0;
        while let Some(node) = pending.pop() {
            let at = address(node);
            if known.contains(&at) || !seen.insert(at) {
                continue;
            }
            total += 1 + node.package().len();
            for segment in node.segments() {
                total += 1;
                match segment {
                    RankedSegment::Leaf { text, .. } => total += text.len(),
                    RankedSegment::Child(child) => pending.push(child),
                }
            }
        }
        (seen, total)
    }

    fn assert_build_within_bound(inputs: &[&NodeKey], label: &str) {
        let (nodes, total) = weight(inputs, &HashSet::new());
        work_probe::reset();
        let table = NodeRankTable::build(inputs.iter().copied(), 0, &mut accept).unwrap();
        let work = work_probe::snapshot();
        let bound = WORK_FACTOR * total * log_bound(nodes.len());
        assert!(work <= bound, "{label}: build work {work} above {bound}");
        assert_eq!(table.len(), nodes.len());
    }

    /// Keys from several packages, texts, ordinals and prefixes, with nested
    /// operands both shared and rebuilt independently.
    fn corpus() -> Vec<NodeKey> {
        let mut random = 0x2545_f491_4f6c_dd1d_u64;
        let mut next = move |bound: usize| {
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            (random % bound as u64) as usize
        };
        let packages = ["a", "ab", "b"];
        let texts = ["", "x", "xy", "y"];
        let mut keys: Vec<NodeKey> = Vec::new();
        for package in packages {
            for value in texts {
                keys.push(key(package, vec![text(value)], 0));
                keys.push(key(package, vec![text(value), text("x")], 1));
            }
        }
        for _ in 0..240 {
            let length = 1 + next(3);
            let mut path = Vec::new();
            for _ in 0..length {
                path.push(match next(4) {
                    0 => text(texts[next(texts.len())]),
                    1 => PathSegment::Node(keys[next(keys.len())].clone()),
                    _ => PathSegment::Node(keys[next(keys.len())].try_clone().unwrap()),
                });
            }
            let ordinal = next(3) as u64;
            let package = packages[next(packages.len())];
            keys.push(key(package, path, ordinal));
            if next(4) == 0 {
                let copy = keys[next(keys.len())].try_clone().unwrap();
                keys.push(copy);
            }
        }
        keys
    }

    #[trace("FR-389-AC-16", "TC-967")]
    #[test]
    fn ranks_are_dense_and_agree_with_node_key_order() {
        let keys = corpus();
        let table = NodeRankTable::build(&keys, 0, &mut accept).unwrap();
        let indices: Vec<usize> = keys
            .iter()
            .map(|key| table.rank_index(key).expect("every input is ranked"))
            .collect();
        for (left, left_rank) in keys.iter().zip(&indices) {
            for (right, right_rank) in keys.iter().zip(&indices) {
                assert_eq!(
                    left_rank.cmp(right_rank),
                    left.cmp(right),
                    "{left} against {right}"
                );
            }
        }
        let mut distinct = keys.clone();
        distinct.sort();
        distinct.dedup();
        let mut seen = indices.clone();
        seen.sort_unstable();
        seen.dedup();
        assert!(seen.iter().copied().eq(0..distinct.len()));
        // Nested operands that are not inputs are ranked too.
        assert!(table.len() >= distinct.len());
    }

    #[trace("FR-389-AC-16", "TC-967")]
    #[test]
    fn ranking_compares_no_node_key_structurally() {
        let keys = corpus();
        let probes: Vec<NodeKey> = keys.iter().map(|key| key.try_clone().unwrap()).collect();
        construction_probe::reset();
        let table = NodeRankTable::build(&keys, 0, &mut accept).unwrap();
        let matched = probes.iter().zip(&keys).all(|(probe, key)| {
            table.rank_probe_index(probe, &mut accept).unwrap() == table.rank_index(key)
        });
        assert!(matched);
        assert_eq!(construction_probe::snapshot().compare_visits, 0);
    }

    #[trace("FR-389-AC-16", "TC-967")]
    #[test]
    fn deep_chains_rank_within_the_work_bound_on_a_small_stack() {
        std::thread::Builder::new()
            .stack_size(512 * 1024)
            .spawn(|| {
                let chain = || {
                    let mut node = key("leaf", vec![text("a")], 0);
                    for _ in 0..10_000 {
                        node = key("outer", vec![text("w"), PathSegment::Node(node)], 0);
                    }
                    node
                };
                let (first, second) = (chain(), chain());
                let shared = key("top", vec![PathSegment::Node(first.clone())], 0);
                let inputs = [&first, &second, &shared];
                let (nodes, total) = weight(&inputs, &HashSet::new());
                assert_eq!(nodes.len(), 2 * 10_001 + 1);
                work_probe::reset();
                let table = NodeRankTable::build(inputs, 0, &mut accept).unwrap();
                let work = work_probe::snapshot();
                assert_eq!(table.len(), 10_002);
                let bound = WORK_FACTOR * total * log_bound(nodes.len());
                assert!(work <= bound, "build work {work} above {bound}");
                assert_eq!(table.rank_index(&first), table.rank_index(&second));
                assert!(table.rank_index(&first) < table.rank_index(&shared));

                // A key sharing a table node is found without allocating.
                let member = shared.clone();
                let mut found = None;
                let allocations = allocation_counter::measure(|| {
                    found = Some(table.rank_probe_index(&member, &mut accept).unwrap());
                });
                assert_eq!(allocations.count_total, 0);
                assert_eq!(found, Some(table.rank_index(&shared)));

                // A new top over a shared operand visits only the top.
                let derived = key("top", vec![PathSegment::Node(first.clone())], 0);
                let (new, total) = weight(&[&derived], &nodes);
                assert_eq!(new.len(), 1);
                work_probe::reset();
                let mut found = None;
                let allocations = allocation_counter::measure(|| {
                    found = Some(table.rank_probe_index(&derived, &mut accept).unwrap());
                });
                let work = work_probe::snapshot();
                let bound = WORK_FACTOR * total * log_bound(nodes.len() + 1);
                assert!(work <= bound, "derived probe work {work} above {bound}");
                assert!(allocations.bytes_total <= 1024);
                assert_eq!(found, Some(table.rank_index(&shared)));

                // An independently built probe chain is visited whole.
                let probe = chain();
                let (new, total) = weight(&[&probe], &nodes);
                work_probe::reset();
                let found = table.rank_probe_index(&probe, &mut accept).unwrap();
                let work = work_probe::snapshot();
                let bound = WORK_FACTOR * total * log_bound(nodes.len() + new.len());
                assert!(work <= bound, "independent probe work {work} above {bound}");
                assert_eq!(found, table.rank_index(&first));

                let absent = key("outer", vec![text("w"), PathSegment::Node(probe)], 0);
                assert_eq!(table.rank_probe_index(&absent, &mut accept), Ok(None));
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[trace("FR-389-AC-16", "TC-967")]
    #[test]
    fn adversarial_input_orders_stay_within_the_work_bound() {
        let sorted: Vec<NodeKey> = (0..4_096)
            .map(|at| key("p", vec![text(&format!("{at:05}"))], 0))
            .collect();
        let reversed: Vec<&NodeKey> = sorted.iter().rev().collect();
        let mut alternating = Vec::new();
        let (mut low, mut high) = (0, sorted.len());
        while low < high {
            alternating.push(&sorted[low]);
            low += 1;
            if low < high {
                high -= 1;
                alternating.push(&sorted[high]);
            }
        }
        let in_order: Vec<&NodeKey> = sorted.iter().collect();
        for (label, inputs) in [
            ("sorted", in_order),
            ("reverse-sorted", reversed),
            ("alternating", alternating),
        ] {
            assert_build_within_bound(&inputs, label);
            let table = NodeRankTable::build(inputs.iter().copied(), 0, &mut accept).unwrap();
            assert!(inputs
                .iter()
                .all(|key| table.rank_index(key) == sorted.binary_search(key).ok()));
        }
    }

    fn refusal_corpus() -> Vec<NodeKey> {
        let mut keys = corpus();
        let mut node = key("leaf", vec![text("a")], 0);
        for _ in 0..40 {
            node = key("outer", vec![text("w"), PathSegment::Node(node)], 0);
        }
        keys.push(node);
        keys
    }

    #[trace("FR-389-AC-16", "TC-967")]
    #[test]
    fn each_reservation_refusal_returns_no_table_and_leaves_inputs_unchanged() {
        let keys = refusal_corpus();
        let copies: Vec<NodeKey> = keys.iter().map(|key| key.try_clone().unwrap()).collect();
        let hashes: Vec<u64> = keys.iter().map(hash).collect();
        for capacity in [0, 16] {
            let mut requests = Vec::new();
            NodeRankTable::build(&keys, capacity, &mut |request| {
                requests.push(request);
                Ok::<(), ()>(())
            })
            .unwrap();
            for kind in [
                RankReservation::Addresses,
                RankReservation::Entries,
                RankReservation::Worklist,
            ] {
                assert!(requests.iter().any(|request| request.kind == kind));
            }
            assert!(requests.iter().all(|request| request.bytes > 0));
            if capacity > 0 {
                assert_eq!(
                    requests[..2],
                    [
                        RankRequest {
                            kind: RankReservation::Addresses,
                            bytes: capacity * core::mem::size_of::<AddressRecord>(),
                        },
                        RankRequest {
                            kind: RankReservation::Entries,
                            bytes: capacity * core::mem::size_of::<Entry<'_, NodeKey>>(),
                        },
                    ]
                );
            }

            for (refused, recorded) in requests.iter().copied().enumerate() {
                let mut seen = Vec::new();
                let result = NodeRankTable::build(&keys, capacity, &mut |request| {
                    seen.push(request);
                    if seen.len() > refused {
                        Err(refused)
                    } else {
                        Ok(())
                    }
                });
                assert_eq!(result.err(), Some(IdentityCopyError::Policy(refused)));
                assert_eq!(seen, requests[..=refused]);

                let mut calls = 0;
                let result = NodeRankTable::build_with_native_hook(
                    &keys,
                    capacity,
                    &mut accept,
                    &mut |_| {
                        calls += 1;
                        calls <= refused
                    },
                );
                assert_eq!(
                    result.err(),
                    Some(IdentityCopyError::Allocation {
                        requested: recorded.bytes
                    })
                );
            }
            let mut built = false;
            let result = with_node_ranks(&keys, capacity, &mut |_| Err(()), |_, _| built = true);
            assert_eq!(result, Err(IdentityCopyError::Policy(())));
            assert!(!built);
        }
        for ((key, copy), hashed) in keys.iter().zip(&copies).zip(&hashes) {
            assert_eq!(key, copy);
            assert_eq!(hash(key), *hashed);
        }

        let mut called = false;
        let result = reserve::<u64, ()>(
            &mut Vec::new(),
            RankReservation::Entries,
            usize::MAX,
            &mut |request| {
                called |= request.bytes != 0;
                Ok(())
            },
            &mut |_| true,
        );
        assert_eq!(
            result,
            Err(IdentityCopyError::Capacity {
                requested: usize::MAX
            })
        );
        assert!(!called);
    }

    #[trace("FR-389-AC-16", "TC-967")]
    #[test]
    fn each_probe_reservation_refusal_returns_the_caller_error() {
        let keys = refusal_corpus();
        let probe = keys.last().unwrap().try_clone().unwrap();
        let table = NodeRankTable::build(&keys, 0, &mut accept).unwrap();
        let mut requests = Vec::new();
        let found = table
            .rank_probe_index(&probe, &mut |request| {
                requests.push(request);
                Ok::<(), usize>(())
            })
            .unwrap();
        assert_eq!(found, table.rank_index(keys.last().unwrap()));
        assert!(!requests.is_empty());
        for (refused, recorded) in requests.iter().copied().enumerate() {
            let mut seen = 0;
            let result = table.rank_probe_index(&probe, &mut |_| {
                seen += 1;
                if seen > refused {
                    Err(refused)
                } else {
                    Ok(())
                }
            });
            assert_eq!(result, Err(IdentityCopyError::Policy(refused)));
            let mut calls = 0;
            let result = table.rank_probe_with_native_hook(&probe, &mut accept, &mut |_| {
                calls += 1;
                calls <= refused
            });
            assert_eq!(
                result,
                Err(IdentityCopyError::Allocation {
                    requested: recorded.bytes
                })
            );
        }
    }

    /// The worklist entries a build may push: one per input, and per
    /// pointer-distinct node one for its finish plus one per nested segment.
    fn worklist_pushes(roots: &[&NodeKey]) -> usize {
        let mut seen = HashSet::new();
        let mut pending: Vec<&NodeKey> = roots.to_vec();
        let mut pushes = roots.len();
        while let Some(node) = pending.pop() {
            if !seen.insert(address(node)) {
                continue;
            }
            pushes += 1;
            for segment in node.segments() {
                if let RankedSegment::Child(child) = segment {
                    pushes += 1;
                    pending.push(child);
                }
            }
        }
        pushes
    }

    /// Build with an up-front node count, measuring live record and worklist bytes.
    fn assert_request_bound(inputs: &[&NodeKey]) -> (usize, usize) {
        let (nodes, _) = weight(inputs, &HashSet::new());
        use std::sync::{
            atomic::{AtomicU64, Ordering as AtomicOrdering},
            Arc,
        };
        let owner = crate::StorageBudget::new(crate::StorageClass::Workspace, u64::MAX);
        let peak = Arc::new(AtomicU64::new(0));
        let measured = peak.clone();
        let measured_owner = owner.clone();
        let bounds = crate::Bounds::new(
            crate::ValueLimits {
                integer_bits: 64,
                decimal_digits: 64,
                scale_expansion: 64,
                text_input_bytes: u64::MAX,
                text_scalars: u64::MAX,
                normalized_scalars: u64::MAX,
                unit_edges: u64::MAX,
                value_occurrences: u64::MAX,
            },
            crate::Cancel::observing(move || {
                measured.fetch_max(measured_owner.live(), AtomicOrdering::Relaxed);
            }),
        );
        let table =
            NodeRankTable::build_bounded(inputs.iter().copied(), nodes.len(), &bounds, &owner)
                .unwrap();
        assert!(table.len() <= nodes.len());
        let records = owner.live() as usize;
        let maximum = peak.load(AtomicOrdering::Relaxed).max(owner.live()) as usize;
        let worklist = maximum - records;
        drop(table);
        assert_eq!(owner.live(), 0);
        let record_bytes =
            core::mem::size_of::<AddressRecord>() + core::mem::size_of::<Entry<'_, NodeKey>>();
        #[cfg(target_pointer_width = "64")]
        assert_eq!(record_bytes, 64);
        assert_eq!(records, record_bytes * nodes.len());
        let entry = core::mem::size_of::<(&NodeKey, bool)>();
        let bound = entry * (3 * worklist_pushes(inputs)).max(MINIMUM_CAPACITY);
        assert!(worklist <= bound, "worklist {worklist} above {bound}");
        (records + worklist, nodes.len())
    }

    /// contract-ir's `StructuralOrder` (`checked_package/v2/node_index.rs`)
    /// requests, per listed key, a 16-byte pointer-table slot
    /// `(*const CheckedNodeId, usize)`, a 72-byte `OrderEntry` (key; parent,
    /// left and right as `Option<usize>`; size; priority) and an 8-byte
    /// position, besides its worklist and in-order stack.
    const STRUCTURAL_ORDER_BYTES_PER_NODE: usize = 16 + 72 + 8;

    #[trace("FR-389-AC-16", "TC-967")]
    #[test]
    fn a_counted_build_requests_within_the_record_and_worklist_bound() {
        let mut keys: Vec<NodeKey> = (0..3_072)
            .map(|at| key("p", vec![text(&format!("{at:05}"))], 0))
            .collect();
        let mut chain = key("leaf", vec![text("a")], 0);
        for _ in 0..1_023 {
            chain = key("outer", vec![text("w"), PathSegment::Node(chain)], 0);
        }
        keys.push(chain);
        let inputs: Vec<&NodeKey> = keys.iter().collect();
        let (total, nodes) = assert_request_bound(&inputs);
        assert_eq!(nodes, 4_096);
        // One nested segment per node: within StructuralOrder's per-node bytes.
        assert!(
            total <= STRUCTURAL_ORDER_BYTES_PER_NODE * nodes,
            "{total} bytes"
        );

        // One child repeated 100 times: the worklist grows per segment.
        let child = key("c", vec![text("x")], 0);
        let repeated = key("r", vec![PathSegment::Node(child.clone()); 100], 0);
        assert_request_bound(&[&repeated]);

        // A diamond: two parents share one operand under a common top.
        let shared = key("a", vec![text("x")], 0);
        let left = key("b", vec![PathSegment::Node(shared.clone())], 0);
        let right = key("b", vec![PathSegment::Node(shared)], 1);
        let top = key(
            "d",
            vec![PathSegment::Node(left), PathSegment::Node(right)],
            0,
        );
        assert_request_bound(&[&top]);
    }

    #[trace("FR-389-AC-16", "TC-967")]
    #[test]
    fn the_node_limit_is_two_to_the_thirty_two_minus_one() {
        assert_eq!(MAX_NODES, (1_usize << 32) - 1);
        assert_eq!(next_index(MAX_NODES - 1), Some(Index::MAX - 1));
        assert_eq!(next_index(MAX_NODES), None);
        let key = key("p", vec![text("a")], 0);
        let mut requests = Vec::new();
        let result = NodeRankTable::build([&key], MAX_NODES + 1, &mut |request| {
            requests.push(request);
            Ok::<(), ()>(())
        });
        assert_eq!(
            result.err(),
            Some(IdentityCopyError::Capacity {
                requested: usize::MAX
            })
        );
        assert!(requests.is_empty());
        let result = NodeRankTable::build([&key], MAX_NODES, &mut |request| {
            requests.push(request);
            Err(())
        });
        assert_eq!(result.err(), Some(IdentityCopyError::Policy(())));
        assert_eq!(
            requests,
            [RankRequest {
                kind: RankReservation::Addresses,
                bytes: MAX_NODES * core::mem::size_of::<AddressRecord>(),
            }]
        );
    }

    struct Holder<'k> {
        table: NodeRankTable<'k, NodeKey>,
    }

    /// The `NodeRanks` compile-fail example differs from the branded part of
    /// this test only in comparing the branded ranks instead of their indices.
    #[trace("FR-389-AC-17", "TC-967")]
    #[test]
    fn a_stored_table_and_branded_views_give_the_same_indices() {
        let keys = corpus();
        let copies: Vec<NodeKey> = keys.iter().map(|key| key.try_clone().unwrap()).collect();
        let mut requests = 0;
        let holder = Holder {
            table: NodeRankTable::build(&keys, 0, &mut |_| {
                requests += 1;
                Ok::<(), ()>(())
            })
            .unwrap(),
        };
        // The policy borrow ended with the build.
        requests += 1;
        assert!(requests > 1);
        let stored: Vec<Option<usize>> = keys
            .iter()
            .map(|key| holder.table.rank_index(key))
            .collect();
        let viewed = with_node_ranks(&keys, 0, &mut accept, |outer, accept| {
            with_node_ranks(&copies, 0, accept, |inner, _| {
                keys.iter()
                    .zip(&copies)
                    .map(|(key, copy)| {
                        let (x, y) = (outer.rank(key).unwrap(), inner.rank(copy).unwrap());
                        assert_eq!(x.index(), y.index());
                        Some(x.index())
                    })
                    .collect::<Vec<_>>()
            })
        })
        .unwrap()
        .unwrap();
        assert_eq!(stored, viewed);
        holder.table.with_ranks(|ranks| {
            assert!(keys
                .iter()
                .zip(&stored)
                .all(|(key, index)| ranks.rank(key).map(Rank::index) == *index));
        });
    }
}
