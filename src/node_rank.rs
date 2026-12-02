// SPDX-License-Identifier: AGPL-3.0-or-later
//! Dense structural ranks for node identities.
//!
//! A rank table orders every structural identity reachable from its inputs in
//! QSpec FR-322's componentwise order. A node enters the table after its
//! nested nodes, so comparing it with an entry reads the nested nodes' order
//! from the table instead of descending into them. Nodes are found by their
//! sharing address, so a node whose storage is already in the table costs one
//! lookup however deep it is. Every table and worklist reservation is
//! presented to the caller's policy first.

use alloc::vec::Vec;
use core::{cmp::Ordering, marker::PhantomData};

use ix_trace_rs::implements;

use crate::identity_copy::{array_bytes, retype, IdentityCopyError};

/// A rank table failed at the caller's policy or at a native reservation.
pub type RankError<PolicyRefusal> = IdentityCopyError<PolicyRefusal>;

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

/// A dense rank, usable only with the table that produced it.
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

/// The ranks of every structural identity reachable from a list of nodes.
///
/// Equal nodes, whichever caller built them, share one rank. The table borrows
/// its input nodes for `'k`; its ranks carry the brand `'t` of the scope that
/// built it, so ranks of two tables cannot be compared:
///
/// ```compile_fail
/// use filament_exact::{with_node_ranks, NodeKey, PathSegment};
/// let key = NodeKey::new("p", vec![PathSegment::Text("a".into())], 0).unwrap();
/// let mut accept = |_: usize| Ok::<(), ()>(());
/// let _ = with_node_ranks([&key], &mut accept, |outer, accept| {
///     let x = outer.rank(&key).unwrap();
///     with_node_ranks([&key], accept, |inner, _| {
///         let y = inner.rank(&key).unwrap();
///         x < y
///     })
/// });
/// ```
pub struct NodeRanks<'k, 't, N: ?Sized> {
    table: Table<'k, N>,
    brand: PhantomData<&'t mut &'t ()>,
}

/// Build the rank table of `inputs` and every node reachable from them, and
/// lend it, with `policy`, to `use_ranks`. `policy` sees each internal
/// reservation's minimum additional byte request before it is made; its
/// refusal is returned unchanged, and no table is built.
///
/// ```
/// use filament_exact::{with_node_ranks, NodeKey, PathSegment};
/// let leaf = |text: &str| NodeKey::new("p", vec![PathSegment::Text(text.into())], 0).unwrap();
/// let (a, b) = (leaf("a"), leaf("b"));
/// let derived = NodeKey::new("p", vec![PathSegment::Node(b.clone())], 0).unwrap();
/// let mut accept = |_: usize| Ok::<(), ()>(());
/// let indices = with_node_ranks([&derived, &a], &mut accept, |ranks, accept| {
///     // An independently built equal key is ranked as a probe.
///     let probe = ranks.rank_probe(&leaf("b"), accept).unwrap();
///     assert_eq!(probe, ranks.rank(&b));
///     [&a, &b, &derived].map(|key| ranks.rank(key).unwrap().index())
/// })
/// .unwrap();
/// assert_eq!(indices, [0, 1, 2]);
/// ```
#[implements("FR-389-AC-16")]
pub fn with_node_ranks<'k, N, P, E, R>(
    inputs: impl IntoIterator<Item = &'k N>,
    policy: &mut P,
    use_ranks: impl for<'t> FnOnce(NodeRanks<'k, 't, N>, &mut P) -> R,
) -> Result<R, RankError<E>>
where
    N: RankedNode + ?Sized + 'k,
    P: FnMut(usize) -> Result<(), E>,
{
    let table = Table::build(inputs, policy, &mut |_| true)?;
    Ok(use_ranks(
        NodeRanks {
            table,
            brand: PhantomData,
        },
        policy,
    ))
}

impl<'k, 't, N: RankedNode + ?Sized> NodeRanks<'k, 't, N> {
    /// The number of distinct structural identities in the table.
    pub fn len(&self) -> usize {
        self.table.entries.len()
    }

    /// Whether the table holds no identity.
    pub fn is_empty(&self) -> bool {
        self.table.entries.is_empty()
    }

    /// The rank of a node whose shared storage is in the table, found without
    /// allocating or comparing; `None` for any other node.
    #[implements("FR-389-AC-16")]
    pub fn rank(&self, node: &N) -> Option<Rank<'t>> {
        let entry = self.table.addresses.get(address(node))?;
        Some(self.brand(entry))
    }

    /// The rank of the table identity equal to `probe`, or `None` when no
    /// identity equals it. Only the probe's nodes whose storage is not in the
    /// table are visited; `policy` sees each reservation first.
    #[implements("FR-389-AC-16")]
    pub fn rank_probe<P, E>(
        &self,
        probe: &N,
        policy: &mut P,
    ) -> Result<Option<Rank<'t>>, RankError<E>>
    where
        P: FnMut(usize) -> Result<(), E>,
    {
        self.rank_probe_with_native_hook(probe, policy, &mut |_| true)
    }

    fn rank_probe_with_native_hook<P, E>(
        &self,
        probe: &N,
        policy: &mut P,
        native: &mut impl FnMut(usize) -> bool,
    ) -> Result<Option<Rank<'t>>, RankError<E>>
    where
        P: FnMut(usize) -> Result<(), E>,
    {
        Ok(self
            .table
            .probe(probe, policy, native)?
            .map(|entry| self.brand(entry)))
    }

    fn brand(&self, entry: usize) -> Rank<'t> {
        Rank {
            index: self.table.entries[entry].rank,
            brand: PhantomData,
        }
    }
}

const NONE: usize = usize::MAX;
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

    pub(super) fn step() {
        WORK.with(|work| work.set(work.get() + 1));
    }
}

fn step() {
    #[cfg(test)]
    work_probe::step();
}

/// Reserve `additional` items in `list`, presenting the byte request first.
#[implements("FR-389-AC-16")]
fn reserve<T, E>(
    list: &mut Vec<T>,
    additional: usize,
    policy: &mut impl FnMut(usize) -> Result<(), E>,
    native: &mut impl FnMut(usize) -> bool,
) -> Result<(), RankError<E>> {
    let requested = array_bytes::<T>(additional).map_err(retype)?;
    policy(requested).map_err(IdentityCopyError::Policy)?;
    if !native(requested) {
        return Err(IdentityCopyError::Allocation { requested });
    }
    list.try_reserve_exact(additional)
        .map_err(|_| IdentityCopyError::Allocation { requested })
}

/// Push `item`, doubling the reservation from four when the list is full.
fn push<T, E>(
    list: &mut Vec<T>,
    item: T,
    policy: &mut impl FnMut(usize) -> Result<(), E>,
    native: &mut impl FnMut(usize) -> bool,
) -> Result<(), RankError<E>> {
    if list.len() == list.capacity() {
        let additional = list.capacity().max(MINIMUM_CAPACITY);
        reserve(list, additional, policy, native)?;
    }
    list.push(item);
    Ok(())
}

/// An open-addressing map from sharing address to an entry index.
struct AddressTable {
    slots: Vec<Option<(usize, usize)>>,
    len: usize,
}

impl AddressTable {
    const fn new() -> Self {
        Self {
            slots: Vec::new(),
            len: 0,
        }
    }

    fn home(address: usize, mask: usize) -> usize {
        let mixed = (address as u64 >> 3).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        (mixed >> 32) as usize & mask
    }

    fn get(&self, address: usize) -> Option<usize> {
        let mask = self.slots.len().checked_sub(1)?;
        let mut at = Self::home(address, mask);
        loop {
            match self.slots[at] {
                None => return None,
                Some((key, value)) if key == address => return Some(value),
                Some(_) => at = (at + 1) & mask,
            }
        }
    }

    /// Insert an address known to be absent, growing at half load.
    fn insert<E>(
        &mut self,
        address: usize,
        value: usize,
        policy: &mut impl FnMut(usize) -> Result<(), E>,
        native: &mut impl FnMut(usize) -> bool,
    ) -> Result<(), RankError<E>> {
        let needed = self.len.checked_add(1).and_then(|len| len.checked_mul(2));
        if needed.is_none_or(|needed| needed > self.slots.len()) {
            let capacity = self
                .slots
                .len()
                .checked_mul(2)
                .ok_or(IdentityCopyError::Capacity {
                    requested: usize::MAX,
                })?
                .max(16);
            let mut slots = Vec::new();
            reserve(&mut slots, capacity, policy, native)?;
            slots.resize(capacity, None);
            for (key, value) in core::mem::take(&mut self.slots).into_iter().flatten() {
                Self::place(&mut slots, key, value);
            }
            self.slots = slots;
        }
        Self::place(&mut self.slots, address, value);
        self.len += 1;
        Ok(())
    }

    fn place(slots: &mut [Option<(usize, usize)>], address: usize, value: usize) {
        let mask = slots.len() - 1;
        let mut at = Self::home(address, mask);
        while slots[at].is_some() {
            at = (at + 1) & mask;
        }
        slots[at] = Some((address, value));
    }
}

struct Entry<'k, N: ?Sized> {
    node: &'k N,
    left: usize,
    right: usize,
    parent: usize,
    /// The neighbours in rank order.
    previous: usize,
    next: usize,
    priority: u64,
    /// Order-maintenance label: entries' labels increase in rank order.
    label: u64,
    rank: usize,
}

/// A treap of distinct identities in rank order, with an order list whose
/// labels compare two entries in constant time while entries are inserted.
struct Table<'k, N: ?Sized> {
    entries: Vec<Entry<'k, N>>,
    addresses: AddressTable,
    root: usize,
    head: usize,
    random: u64,
}

impl<'k, N: RankedNode + ?Sized> Table<'k, N> {
    #[implements("FR-389-AC-16")]
    fn build<E>(
        inputs: impl IntoIterator<Item = &'k N>,
        policy: &mut impl FnMut(usize) -> Result<(), E>,
        native: &mut impl FnMut(usize) -> bool,
    ) -> Result<Self, RankError<E>> {
        let mut table = Self {
            entries: Vec::new(),
            addresses: AddressTable::new(),
            root: NONE,
            head: NONE,
            random: 0x9e37_79b9_7f4a_7c15,
        };
        let mut pending: Vec<(&'k N, bool)> = Vec::new();
        for input in inputs {
            if table.addresses.get(address(input)).is_some() {
                continue;
            }
            push(&mut pending, (input, false), policy, native)?;
            while let Some((node, finish)) = pending.pop() {
                let at = address(node);
                if table.addresses.get(at).is_some() {
                    continue;
                }
                if finish {
                    let entry = table.insert(node, policy, native)?;
                    table.addresses.insert(at, entry, policy, native)?;
                    continue;
                }
                push(&mut pending, (node, true), policy, native)?;
                for segment in node.segments() {
                    step();
                    if let RankedSegment::Child(child) = segment {
                        if table.addresses.get(address(child)).is_none() {
                            push(&mut pending, (child, false), policy, native)?;
                        }
                    }
                }
            }
        }
        let (mut at, mut rank) = (table.head, 0);
        while at != NONE {
            step();
            table.entries[at].rank = rank;
            rank += 1;
            at = table.entries[at].next;
        }
        Ok(table)
    }

    /// The order label of a node already in the table, by sharing address.
    fn label_of(&self, node: &N) -> Option<u64> {
        let entry = self.addresses.get(address(node))?;
        Some(self.entries[entry].label)
    }

    /// The order of `node` against entry `at`. A nested node of `node` is
    /// resolved by `resolve`; `None` when one has no table identity.
    #[implements("FR-389-AC-16")]
    fn compare(
        &self,
        node: &N,
        at: usize,
        resolve: &impl Fn(&N) -> Option<u64>,
    ) -> Option<Ordering> {
        let other = self.entries[at].node;
        let package = node.package().cmp(other.package());
        if package.is_ne() {
            return Some(package);
        }
        let (mut left, mut right) = (node.segments(), other.segments());
        loop {
            step();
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
                    ) => a.cmp(&b).then_with(|| x.cmp(y)).then(m.cmp(&n)),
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

    /// The entry equal to `node`, or the in-order neighbours where it belongs.
    fn search(
        &self,
        node: &N,
        resolve: &impl Fn(&N) -> Option<u64>,
    ) -> Option<Result<usize, Slot>> {
        let mut slot = Slot {
            parent: NONE,
            left: false,
            previous: NONE,
            next: NONE,
        };
        let mut at = self.root;
        while at != NONE {
            slot.parent = at;
            match self.compare(node, at, resolve)? {
                Ordering::Equal => return Some(Ok(at)),
                Ordering::Less => {
                    slot.left = true;
                    slot.next = at;
                    at = self.entries[at].left;
                }
                Ordering::Greater => {
                    slot.left = false;
                    slot.previous = at;
                    at = self.entries[at].right;
                }
            }
        }
        Some(Err(slot))
    }

    /// The entry of `node`, whose nested nodes are already in the table.
    #[implements("FR-389-AC-16")]
    fn insert<E>(
        &mut self,
        node: &'k N,
        policy: &mut impl FnMut(usize) -> Result<(), E>,
        native: &mut impl FnMut(usize) -> bool,
    ) -> Result<usize, RankError<E>> {
        let found = self
            .search(node, &|child| self.label_of(child))
            .expect("a node enters the table after its nested nodes");
        let slot = match found {
            Ok(entry) => return Ok(entry),
            Err(slot) => slot,
        };
        self.random ^= self.random << 13;
        self.random ^= self.random >> 7;
        self.random ^= self.random << 17;
        let entry = self.entries.len();
        push(
            &mut self.entries,
            Entry {
                node,
                left: NONE,
                right: NONE,
                parent: slot.parent,
                previous: slot.previous,
                next: slot.next,
                priority: self.random,
                label: 0,
                rank: 0,
            },
            policy,
            native,
        )?;
        if slot.parent == NONE {
            self.root = entry;
        } else if slot.left {
            self.entries[slot.parent].left = entry;
        } else {
            self.entries[slot.parent].right = entry;
        }
        if slot.previous == NONE {
            self.head = entry;
        } else {
            self.entries[slot.previous].next = entry;
        }
        if slot.next != NONE {
            self.entries[slot.next].previous = entry;
        }
        self.label(entry)
            .map_err(|()| IdentityCopyError::Capacity {
                requested: usize::MAX,
            })?;
        loop {
            let parent = self.entries[entry].parent;
            if parent == NONE || self.entries[parent].priority >= self.entries[entry].priority {
                break;
            }
            self.rotate_up(entry);
        }
        Ok(entry)
    }

    /// Give a newly linked entry a label between its neighbours, spreading
    /// the labels of the smallest sparse enclosing range when they touch.
    #[implements("FR-389-AC-16")]
    fn label(&mut self, entry: usize) -> Result<(), ()> {
        let previous = self.entries[entry].previous;
        let next = self.entries[entry].next;
        let low = if previous == NONE {
            0
        } else {
            self.entries[previous].label
        };
        let high = if next == NONE {
            LABEL_END
        } else {
            self.entries[next].label
        };
        if high - low >= 2 {
            self.entries[entry].label = low + (high - low) / 2;
            return Ok(());
        }
        let (mut first, mut last, mut count) = (entry, entry, 1_u64);
        // The density allowed in a range of 2^bits labels is 1.6^bits, held
        // in 32.32 fixed point.
        let mut density: u128 = 1 << 32;
        for bits in 1..=63_u32 {
            density = density * 8 / 5;
            let size = 1_u64 << bits;
            let start = (low & !(size - 1)).max(1);
            let end = (low & !(size - 1)) + size;
            loop {
                let before = self.entries[first].previous;
                if before == NONE || self.entries[before].label < start {
                    break;
                }
                step();
                first = before;
                count += 1;
            }
            loop {
                let after = self.entries[last].next;
                if after == NONE || self.entries[after].label >= end {
                    break;
                }
                step();
                last = after;
                count += 1;
            }
            let span = end - start;
            if u128::from(count) <= density >> 32 && count <= span {
                let spacing = span / count;
                let (mut at, mut label) = (first, start);
                loop {
                    step();
                    self.entries[at].label = label;
                    if at == last {
                        return Ok(());
                    }
                    label += spacing;
                    at = self.entries[at].next;
                }
            }
        }
        Err(())
    }

    fn rotate_up(&mut self, child: usize) {
        step();
        let parent = self.entries[child].parent;
        let grand = self.entries[parent].parent;
        if self.entries[parent].left == child {
            let moved = self.entries[child].right;
            self.entries[parent].left = moved;
            if moved != NONE {
                self.entries[moved].parent = parent;
            }
            self.entries[child].right = parent;
        } else {
            let moved = self.entries[child].left;
            self.entries[parent].right = moved;
            if moved != NONE {
                self.entries[moved].parent = parent;
            }
            self.entries[child].left = parent;
        }
        self.entries[parent].parent = child;
        self.entries[child].parent = grand;
        if grand == NONE {
            self.root = child;
        } else if self.entries[grand].left == parent {
            self.entries[grand].left = child;
        } else {
            self.entries[grand].right = child;
        }
    }

    /// The entry equal to `probe`, visiting only probe nodes whose storage is
    /// not in the table.
    #[implements("FR-389-AC-16")]
    fn probe<'p, E>(
        &self,
        probe: &'p N,
        policy: &mut impl FnMut(usize) -> Result<(), E>,
        native: &mut impl FnMut(usize) -> bool,
    ) -> Result<Option<usize>, RankError<E>> {
        if let Some(entry) = self.addresses.get(address(probe)) {
            return Ok(Some(entry));
        }
        let mut local = AddressTable::new();
        let mut pending: Vec<(&'p N, bool)> = Vec::new();
        push(&mut pending, (probe, false), policy, native)?;
        while let Some((node, finish)) = pending.pop() {
            let at = address(node);
            if self.addresses.get(at).is_some() || local.get(at).is_some() {
                continue;
            }
            if finish {
                let resolve = |child: &N| {
                    let at = address(child);
                    let entry = match self.addresses.get(at) {
                        Some(entry) => entry,
                        None => local.get(at).filter(|entry| *entry != NONE)?,
                    };
                    Some(self.entries[entry].label)
                };
                let entry = match self.search(node, &resolve) {
                    Some(Ok(entry)) => entry,
                    Some(Err(_)) | None => NONE,
                };
                local.insert(at, entry, policy, native)?;
                continue;
            }
            push(&mut pending, (node, true), policy, native)?;
            for segment in node.segments() {
                step();
                if let RankedSegment::Child(child) = segment {
                    let at = address(child);
                    if self.addresses.get(at).is_none() && local.get(at).is_none() {
                        push(&mut pending, (child, false), policy, native)?;
                    }
                }
            }
        }
        Ok(local.get(address(probe)).filter(|entry| *entry != NONE))
    }
}

/// Where a node absent from the treap would be attached.
struct Slot {
    parent: usize,
    left: bool,
    previous: usize,
    next: usize,
}

#[cfg(test)]
mod tests {
    use alloc::{string::ToString, vec::Vec};
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    use ix_trace_rs::trace;

    use super::*;
    use crate::node::{construction_probe, NodeKey, PathSegment};

    /// The constant of FR-389-AC-16's linear work bound in this
    /// implementation's counted steps.
    const WORK_FACTOR: usize = 8;

    fn key(package: &str, path: Vec<PathSegment>, ordinal: u64) -> NodeKey {
        NodeKey::new(package, path, ordinal).unwrap()
    }

    fn text(value: &str) -> PathSegment {
        PathSegment::Text(value.to_string())
    }

    fn log_bound(entries: usize) -> usize {
        (usize::BITS - entries.leading_zeros()) as usize
    }

    fn accept(_: usize) -> Result<(), ()> {
        Ok(())
    }

    fn hash(key: &NodeKey) -> u64 {
        let mut hasher = DefaultHasher::new();
        key.hash(&mut hasher);
        hasher.finish()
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
        let ranks = with_node_ranks(&keys, &mut accept, |ranks, _| {
            let indices: Vec<usize> = keys
                .iter()
                .map(|key| ranks.rank(key).expect("every input is ranked").index())
                .collect();
            (indices, ranks.len())
        })
        .unwrap();
        let (indices, len) = ranks;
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
        assert!(len >= distinct.len());
    }

    /// The `NodeRanks` compile-fail example differs from this only in
    /// comparing the branded ranks instead of their indices.
    #[trace("FR-389-AC-16", "TC-967")]
    #[test]
    fn nested_tables_share_indices_but_not_branded_ranks() {
        let key = key("p", vec![text("a")], 0);
        let same = with_node_ranks([&key], &mut accept, |outer, accept| {
            let x = outer.rank(&key).unwrap();
            with_node_ranks([&key], accept, |inner, _| {
                let y = inner.rank(&key).unwrap();
                x.index() == y.index()
            })
        })
        .unwrap();
        assert_eq!(same, Ok(true));
    }

    #[trace("FR-389-AC-16", "TC-967")]
    #[test]
    fn ranking_compares_no_node_key_structurally() {
        let keys = corpus();
        let probes: Vec<NodeKey> = keys.iter().map(|key| key.try_clone().unwrap()).collect();
        construction_probe::reset();
        let matched = with_node_ranks(&keys, &mut accept, |ranks, accept| {
            probes
                .iter()
                .zip(&keys)
                .all(|(probe, key)| ranks.rank_probe(probe, accept).unwrap() == ranks.rank(key))
        })
        .unwrap();
        assert!(matched);
        assert_eq!(construction_probe::snapshot().compare_visits, 0);
    }

    #[trace("FR-389-AC-16", "TC-967")]
    #[test]
    fn deep_chains_rank_within_the_segment_work_bound_on_a_small_stack() {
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
                // Pointer-distinct reachable nodes: two chains of one leaf and
                // 10,000 two-segment levels, and one one-segment top.
                let segments = 2 * (1 + 2 * 10_000) + 1;
                work_probe::reset();
                with_node_ranks(inputs, &mut accept, |ranks, accept| {
                    let work = work_probe::snapshot();
                    let entries = ranks.len();
                    assert_eq!(entries, 10_002);
                    let bound = WORK_FACTOR * segments * log_bound(entries);
                    assert!(work <= bound, "build work {work} above {bound}");
                    assert_eq!(ranks.rank(&first), ranks.rank(&second));
                    assert!(ranks.rank(&first) < ranks.rank(&shared));

                    // A key sharing a table node is found without allocating.
                    let member = shared.clone();
                    let mut found = None;
                    let allocations = allocation_counter::measure(|| {
                        found = Some(ranks.rank_probe(&member, accept).unwrap());
                    });
                    assert_eq!(allocations.count_total, 0);
                    assert_eq!(found, Some(ranks.rank(&shared)));

                    // A new top over a shared operand visits only the top.
                    let derived = key("top", vec![PathSegment::Node(first.clone())], 0);
                    work_probe::reset();
                    let mut found = None;
                    let allocations = allocation_counter::measure(|| {
                        found = Some(ranks.rank_probe(&derived, accept).unwrap());
                    });
                    let work = work_probe::snapshot();
                    let bound = WORK_FACTOR * log_bound(entries);
                    assert!(work <= bound, "derived probe work {work} above {bound}");
                    assert!(allocations.bytes_total <= 1024);
                    assert_eq!(found, Some(ranks.rank(&shared)));

                    // An independently built probe chain is visited whole.
                    let probe = chain();
                    work_probe::reset();
                    let found = ranks.rank_probe(&probe, accept).unwrap();
                    let work = work_probe::snapshot();
                    let bound = WORK_FACTOR * (1 + 2 * 10_000) * log_bound(entries);
                    assert!(work <= bound, "independent probe work {work} above {bound}");
                    assert_eq!(found, ranks.rank(&first));

                    let absent = key("outer", vec![text("w"), PathSegment::Node(probe)], 0);
                    assert_eq!(ranks.rank_probe(&absent, accept).unwrap(), None);
                })
                .unwrap();
            })
            .unwrap()
            .join()
            .unwrap();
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
        let mut requests = Vec::new();
        with_node_ranks(
            &keys,
            &mut |bytes| {
                requests.push(bytes);
                Ok::<(), ()>(())
            },
            |_, _| (),
        )
        .unwrap();
        assert!(requests.len() > 8, "{requests:?}");
        assert!(requests.iter().all(|bytes| *bytes > 0));

        for refused in 0..requests.len() {
            let mut seen = Vec::new();
            let mut built = false;
            let result = with_node_ranks(
                &keys,
                &mut |bytes| {
                    seen.push(bytes);
                    if seen.len() > refused {
                        Err(refused)
                    } else {
                        Ok(())
                    }
                },
                |_, _| built = true,
            );
            assert_eq!(result, Err(IdentityCopyError::Policy(refused)));
            assert!(!built);
            assert_eq!(seen, requests[..=refused]);

            let mut calls = 0;
            let result = Table::build(&keys, &mut accept, &mut |_| {
                calls += 1;
                calls <= refused
            });
            assert_eq!(
                result.err(),
                Some(IdentityCopyError::Allocation {
                    requested: requests[refused]
                })
            );
        }
        for ((key, copy), hashed) in keys.iter().zip(&copies).zip(&hashes) {
            assert_eq!(key, copy);
            assert_eq!(hash(key), *hashed);
        }

        let mut called = false;
        let result = reserve::<u64, ()>(
            &mut Vec::new(),
            usize::MAX,
            &mut |_| {
                called = true;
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
        with_node_ranks(&keys, &mut accept, |ranks, _| {
            let mut requests = Vec::new();
            let expected = ranks.rank(keys.last().unwrap());
            let found = ranks
                .rank_probe(&probe, &mut |bytes| {
                    requests.push(bytes);
                    Ok::<(), usize>(())
                })
                .unwrap();
            assert_eq!(found, expected);
            assert!(!requests.is_empty());
            for (refused, requested) in requests.iter().copied().enumerate() {
                let mut seen = 0;
                let result = ranks.rank_probe(&probe, &mut |_| {
                    seen += 1;
                    if seen > refused {
                        Err(refused)
                    } else {
                        Ok(())
                    }
                });
                assert_eq!(result, Err(IdentityCopyError::Policy(refused)));
                let mut calls = 0;
                let result = ranks.rank_probe_with_native_hook(&probe, &mut accept, &mut |_| {
                    calls += 1;
                    calls <= refused
                });
                assert_eq!(result, Err(IdentityCopyError::Allocation { requested }));
            }
        })
        .unwrap();
    }
}
