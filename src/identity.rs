// SPDX-License-Identifier: AGPL-3.0-or-later
//! Structural value-component identities supplied by an admitted caller.
//!
//! QSpec FR-201 fixes each component list and its comparison order. This
//! no_std leaf carries those components without hashing, decoding packages or
//! deriving model identities. The caller validates joins to declarations,
//! model selections and population bindings before constructing values.

use alloc::{boxed::Box, string::String, vec::Vec};
use core::fmt;
use ix_trace_rs::implements;

use crate::identity_copy::{
    array_bytes, copy_text_controlled, retype, CopyControl, IdentityCopyError, NativeCopy,
};
use crate::identity_render::{Plain, Render, RenderSink};
use crate::integer::{Integer, IntegerDecimalBudget, IntegerError};
use crate::node::NodeKey;

/// The original declaration key retained by model intake.
#[derive(Clone, Debug, Eq)]
pub struct OriginalDeclarationKey {
    package: crate::StorageBox<String>,
    node: crate::StorageBox<String>,
}

impl OriginalDeclarationKey {
    #[implements("FR-418-AC-1", "FR-418-AC-2", "FR-418-AC-6")]
    pub(crate) fn compare_with_traversal<E>(
        &self,
        other: &Self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<core::cmp::Ordering, crate::OperationError<E>> {
        let order = traversal.bytes(self.package.as_bytes(), other.package.as_bytes())?;
        if order.is_ne() {
            return Ok(order);
        }
        traversal.bytes(self.node.as_bytes(), other.node.as_bytes())
    }
}

impl OriginalDeclarationKey {
    /// Carry the admitted domain package identity and IR node identity.
    pub(crate) fn new(package: impl Into<String>, node: impl Into<String>) -> Self {
        Self {
            package: crate::StorageBox::new(package.into()),
            node: crate::StorageBox::new(node.into()),
        }
    }

    /// Carry admitted original declaration parts under the supplied owner.
    pub fn construct(
        package: String,
        node: String,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        crate::value_traversal::bounded(bounds, storage, |context| {
            crate::operation_result::split((|| {
                Ok(Self {
                    package: retain_identity_text(package, bounds, context)?,
                    node: retain_identity_text(node, bounds, context)?,
                })
            })())
        })
    }

    #[cfg(feature = "json-object")]
    pub(crate) fn from_wire_parts(
        package: crate::json_object::builder::LeasedString,
        node: crate::json_object::builder::LeasedString,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        crate::value_traversal::bounded(bounds, storage, |context| {
            crate::operation_result::split((|| {
                Ok(Self {
                    package: retain_wire_text(package, bounds, context)?,
                    node: retain_wire_text(node, bounds, context)?,
                })
            })())
        })
    }

    /// The owning domain package identity.
    pub fn package(&self) -> &str {
        &self.package
    }

    /// The IR node identity.
    pub fn node(&self) -> &str {
        &self.node
    }

    #[implements("FR-379-AC-8")]
    pub(crate) fn retained_bytes(&self) -> usize {
        self.package
            .capacity()
            .saturating_add(self.node.capacity())
            .saturating_add(
                crate::StorageBox::<String>::allocation_bytes()
                    .unwrap_or(usize::MAX)
                    .saturating_mul(2),
            )
    }
}

pub(crate) fn retain_identity_text<E>(
    text: String,
    bounds: &crate::Bounds,
    context: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<crate::StorageBox<String>, crate::operation_result::Failure<E>> {
    bounds.poll()?;
    bounds.check(
        crate::LimitKind::TextInputBytes,
        crate::length_amount(text.len()),
    )?;
    let lease = context.workspace(text.capacity(), 1)?;
    Ok(context.boxed_with_storage(text, lease)?)
}

#[cfg(feature = "json-object")]
fn retain_wire_text<E>(
    text: crate::json_object::builder::LeasedString,
    bounds: &crate::Bounds,
    context: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<crate::StorageBox<String>, crate::operation_result::Failure<E>> {
    bounds.poll()?;
    bounds.check(
        crate::LimitKind::TextInputBytes,
        crate::length_amount(text.len()),
    )?;
    Ok(context.boxed_with_storage(text.text, text.lease)?)
}

fn effective_chain_bytes(chain: &Vec<OriginalDeclarationKey>) -> usize {
    crate::StorageBox::<Vec<OriginalDeclarationKey>>::allocation_bytes()
        .unwrap_or(usize::MAX)
        .saturating_add(
            chain
                .capacity()
                .saturating_mul(core::mem::size_of::<OriginalDeclarationKey>()),
        )
        .saturating_add(
            chain
                .iter()
                .map(OriginalDeclarationKey::retained_bytes)
                .fold(0, usize::saturating_add),
        )
}

/// Make room for one more entry of a chain under construction. `held` covers the
/// buffer's whole capacity and the shared owner. A full buffer doubles, up to
/// `total`: the new capacity is admitted while the old reservation is held,
/// then entries move one per poll.
fn admit_chain_level(
    chain: &mut Vec<OriginalDeclarationKey>,
    held: &mut Option<crate::StorageLease>,
    total: usize,
    bounds: &crate::Bounds,
    storage: &crate::StorageBudget,
) -> Result<(), crate::Stop> {
    crate::value_traversal::bounded(bounds, storage, |context| {
        context.poll()?;
        if chain.len() < chain.capacity() {
            return Ok(Ok(()));
        }
        let length = chain
            .len()
            .checked_add(1)
            .ok_or(crate::OperationError::Capacity {
                requested: usize::MAX,
            })?;
        let capacity = chain.capacity().saturating_mul(2).min(total).max(length);
        let mut lease =
            context.workspace(capacity, core::mem::size_of::<OriginalDeclarationKey>())?;
        let owner =
            crate::StorageBox::<Vec<OriginalDeclarationKey>>::allocation_bytes().map_err(|_| {
                crate::OperationError::Capacity {
                    requested: usize::MAX,
                }
            })?;
        context.grow_workspace(&mut lease, owner)?;
        #[cfg(test)]
        {
            chain_probe::copied(chain.len());
            chain_probe::allocated(chain.capacity() + capacity);
        }
        context.reserve(chain, capacity)?;
        #[cfg(test)]
        chain_probe::allocated(chain.capacity());
        *held = lease;
        Ok(Ok(()))
    })
}

/// Counts the chain entries written or moved by identity construction, and
/// tracks the entries the whole-chain buffers currently hold.
#[cfg(test)]
mod chain_probe {
    std::thread_local! {
        static COPIES: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
        static ALLOCATED: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
    }

    pub(super) fn copied(entries: usize) {
        COPIES.with(|copies| copies.set(copies.get() + entries));
    }

    pub(super) fn take() -> usize {
        COPIES.with(|copies| copies.replace(0))
    }

    pub(super) fn allocated(entries: usize) {
        ALLOCATED.with(|allocated| allocated.set(entries));
    }

    pub(super) fn allocation() -> usize {
        ALLOCATED.with(core::cell::Cell::get)
    }
}

/// A structural effective declaration identity from QSpec FR-150.
#[derive(Eq)]
pub struct EffectiveId {
    // Root effective type first, then each member in owner order. This is
    // the recursive FR-150 value in flat form, so Clone and Drop use no
    // call stack proportional to owner depth.
    chain: crate::StorageBox<Vec<OriginalDeclarationKey>>,
    retained_bytes: usize,
}

impl EffectiveId {
    /// Copy the admitted owner chain under the caller's live value and storage limits.
    pub fn checked_copy(
        &self,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        crate::value_traversal::bounded(bounds, storage, |context| {
            crate::operation_result::split((|| {
                bounds.check(crate::LimitKind::ValueOccurrences, 1)?;
                let mut chain = context.vector(crate::ValueRetention::Kept, self.chain.len())?;
                for (index, part) in self.chain.iter().enumerate() {
                    if index != 0 && index % 256 == 0 {
                        bounds.poll()?;
                    }
                    chain.push(OriginalDeclarationKey {
                        package: checked_copy_identity_text(&part.package, bounds, context)?,
                        node: checked_copy_identity_text(&part.node, bounds, context)?,
                    });
                }
                let retained_bytes = effective_chain_bytes(&chain);
                Ok(Self {
                    chain: crate::StorageBox::try_unowned(chain)?,
                    retained_bytes,
                })
            })())
        })
    }

    /// Render the exact owner chain under a bounded output owner.
    pub fn to_debug_text(
        &self,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<crate::IdentityText, crate::Stop> {
        crate::identity_render::render_bounded(&DebugId(self), bounds, storage)
    }
    // The one original Debug core; the builder route runs it over a sink.
    fn render_debug<S: RenderSink>(&self, sink: &mut S) -> fmt::Result {
        sink.write_str("EffectiveId([")?;
        for (index, part) in self.chain.iter().enumerate() {
            sink.step()?;
            if index != 0 {
                sink.write_str(", ")?;
            }
            sink.write_str("OriginalDeclarationKey { package: ")?;
            sink.debug_text(part.package())?;
            sink.write_str(", node: ")?;
            sink.debug_text(part.node())?;
            sink.write_str(" }")?;
        }
        sink.write_str("])")
    }
}

fn checked_copy_identity_text<E>(
    text: &str,
    bounds: &crate::Bounds,
    context: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<crate::StorageBox<String>, crate::operation_result::Failure<E>> {
    bounds.check(
        crate::LimitKind::TextInputBytes,
        crate::length_amount(text.len()),
    )?;
    let mut copy = String::new();
    if !text.is_empty() {
        context.block(text.len())?;
        copy.try_reserve_exact(text.len())
            .map_err(|_| crate::IdentityCopyError::Allocation {
                requested: text.len(),
            })?;
        for (index, scalar) in text.chars().enumerate() {
            if index != 0 && index % 256 == 0 {
                bounds.poll()?;
            }
            copy.push(scalar);
        }
    }
    Ok(crate::StorageBox::try_unowned(copy)?)
}

struct DebugId<'a>(&'a EffectiveId);

impl Render for DebugId<'_> {
    fn render<S: RenderSink>(&self, sink: &mut S) -> fmt::Result {
        self.0.render_debug(sink)
    }
}

impl fmt::Debug for EffectiveId {
    #[implements("FR-420-AC-5")]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        #[cfg(any(test, kani))]
        {
            return self.render_debug(&mut Plain(f));
        }
        #[cfg(not(any(test, kani)))]
        {
            f.debug_struct("EffectiveId")
                .field("owner_depth", &self.chain.len())
                .finish()
        }
    }
}

impl EffectiveId {
    /// Compare the original borrowed identity through the caller's work and
    /// native-storage policy, preserving the native order and typed refusal.

    #[implements("FR-418-AC-1", "FR-418-AC-2", "FR-418-AC-6")]
    pub(crate) fn compare_with_traversal<E>(
        &self,
        other: &Self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<core::cmp::Ordering, crate::OperationError<E>> {
        // Recursive owner identity reaches the null owner first: depth wins
        // before the root-to-leaf original declaration components.
        let order = self.chain.len().cmp(&other.chain.len());
        if order.is_ne() {
            return Ok(order);
        }
        for (index, (left, right)) in self.chain.iter().zip(&other.chain).enumerate() {
            traversal.checkpoint(index)?;
            let order = left.compare_with_traversal(right, traversal)?;
            if order.is_ne() {
                return Ok(order);
            }
        }
        Ok(core::cmp::Ordering::Equal)
    }
}

impl EffectiveId {
    /// Carry an admitted effective identity. A type has no owner; a member
    /// carries the identity of its owning effective type.
    pub(crate) fn new(
        owner_effective_type: Option<EffectiveId>,
        original: OriginalDeclarationKey,
    ) -> Self {
        let mut chain =
            owner_effective_type.map_or_else(Vec::new, |owner| match owner.chain.try_unwrap() {
                Ok((chain, _lease)) => chain,
                Err(shared) => shared.as_ref().clone(),
            });
        chain.push(original);
        let retained_bytes = effective_chain_bytes(&chain);
        Self {
            chain: crate::StorageBox::new(chain),
            retained_bytes,
        }
    }

    /// Construct an identity in owner order with the live chain storage attached.
    pub fn construct(
        owner: Option<&Self>,
        original: OriginalDeclarationKey,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        let prefix = owner.map_or(&[][..], |owner| owner.owner_chain());
        crate::value_traversal::bounded(bounds, storage, |context| {
            crate::operation_result::split((|| {
                let length =
                    prefix
                        .len()
                        .checked_add(1)
                        .ok_or(crate::OperationError::Capacity {
                            requested: usize::MAX,
                        })?;
                let lease =
                    context.workspace(length, core::mem::size_of::<OriginalDeclarationKey>())?;
                let mut chain = context.vector(crate::ValueRetention::Kept, length)?;
                let mut bytes =
                    crate::StorageBox::<Vec<OriginalDeclarationKey>>::allocation_bytes()
                        .unwrap_or(usize::MAX)
                        .saturating_add(
                            length.saturating_mul(core::mem::size_of::<OriginalDeclarationKey>()),
                        );
                for part in prefix {
                    bounds.poll()?;
                    bytes = bytes.saturating_add(part.retained_bytes());
                    #[cfg(test)]
                    chain_probe::copied(1);
                    chain.push(part.clone());
                }
                #[cfg(test)]
                chain_probe::copied(1);
                bytes = bytes.saturating_add(original.retained_bytes());
                chain.push(original);
                Ok(Self {
                    chain: context.boxed_with_storage(chain, lease)?,
                    retained_bytes: bytes,
                })
            })())
        })
    }

    /// Construct the identity whose owner chain is `originals`, root effective
    /// type first, in work linear in the chain length. `None` for no keys.
    ///
    /// The result, its retained bytes and its live storage are those of calling
    /// [`Self::construct`] once per key. Every storage bound that route admits
    /// is admitted here, and somewhat smaller ones may be, provided `originals`
    /// reserves only what its keys keep. Storage covers the buffer's capacity
    /// before it is allocated. Each key is taken only after the previous one
    /// was placed, so `originals` may construct keys under the same owner.
    /// Intermediate reservations differ from that route's, so when a source
    /// error and a storage shortfall both apply, the two can report different
    /// ones.
    ///
    /// # Errors
    /// The first error `originals` yields, unchanged, or the kernel stop from
    /// admitting a level.
    #[implements("FR-389-AC-19")]
    pub fn from_chain<I, E>(
        originals: I,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Option<Self>, E>
    where
        I: IntoIterator<Item = Result<OriginalDeclarationKey, E>>,
        I::IntoIter: ExactSizeIterator,
        E: From<crate::Stop>,
    {
        let originals = originals.into_iter();
        let total = originals.len();
        // Covers the capacity of `chain` and its shared owner. Declared first so
        // that an early return frees the buffer before releasing it.
        let mut held = None;
        let mut chain = Vec::new();
        for original in originals {
            let original = original?;
            admit_chain_level(&mut chain, &mut held, total, bounds, storage)?;
            #[cfg(test)]
            chain_probe::copied(1);
            chain.push(original);
        }
        if chain.is_empty() {
            return Ok(None);
        }
        let retained_bytes = effective_chain_bytes(&chain);
        let chain = crate::StorageBox::try_new(chain, held).map_err(|()| {
            crate::Stop::Physical(crate::PhysicalStop::Allocation {
                requested_bytes:
                    crate::StorageBox::<Vec<OriginalDeclarationKey>>::allocation_bytes()
                        .unwrap_or(usize::MAX),
            })
        })?;
        Ok(Some(Self {
            chain,
            retained_bytes,
        }))
    }

    /// Return an admitted owner prefix, where present.
    pub fn checked_owner_effective_type(
        &self,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Option<Self>, crate::Stop> {
        bounds.poll()?;
        if self.chain.len() < 2 {
            return Ok(None);
        }
        let prefix = &self.chain[..self.chain.len() - 1];
        crate::value_traversal::bounded(bounds, storage, |context| {
            crate::operation_result::split((|| {
                let lease = context
                    .workspace(prefix.len(), core::mem::size_of::<OriginalDeclarationKey>())?;
                let mut chain = context.vector(crate::ValueRetention::Kept, prefix.len())?;
                let mut bytes =
                    crate::StorageBox::<Vec<OriginalDeclarationKey>>::allocation_bytes()
                        .unwrap_or(usize::MAX)
                        .saturating_add(
                            prefix
                                .len()
                                .saturating_mul(core::mem::size_of::<OriginalDeclarationKey>()),
                        );
                for part in prefix {
                    bounds.poll()?;
                    bytes = bytes.saturating_add(part.retained_bytes());
                    chain.push(part.clone());
                }
                Ok(Some(Self {
                    chain: context.boxed_with_storage(chain, lease)?,
                    retained_bytes: bytes,
                }))
            })())
        })
    }

    /// Copy every owned component with fallible allocation and no caller policy.
    pub(crate) fn try_clone(&self) -> Result<Self, IdentityCopyError<core::convert::Infallible>> {
        self.try_clone_with_native_hook(&mut |_| true)
    }

    #[implements("FR-379-AC-8")]
    pub(crate) fn retained_bytes(&self) -> usize {
        self.retained_bytes
    }

    #[implements("FR-418-AC-6")]
    fn try_clone_with_native_hook(
        &self,
        native_reserve: &mut impl FnMut(usize) -> bool,
    ) -> Result<Self, IdentityCopyError<core::convert::Infallible>> {
        self.copy_controlled(&mut NativeCopy { native_reserve })
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-6")]
    pub(crate) fn copy_controlled<E>(
        &self,
        control: &mut impl CopyControl<E>,
    ) -> Result<Self, IdentityCopyError<E>> {
        let requested = array_bytes::<OriginalDeclarationKey>(self.chain.len()).map_err(retype)?;
        control.block(requested)?;
        let mut chain = Vec::new();
        chain
            .try_reserve_exact(self.chain.len())
            .map_err(|_| IdentityCopyError::Allocation { requested })?;
        for (index, original) in self.chain.iter().enumerate() {
            if index != 0 && index % 256 == 0 {
                control.poll()?;
            }
            chain.push(OriginalDeclarationKey {
                package: crate::identity_copy::try_storage_box(copy_text_controlled(
                    &original.package,
                    control,
                    crate::ValueRetention::Kept,
                )?)?,
                node: crate::identity_copy::try_storage_box(copy_text_controlled(
                    &original.node,
                    control,
                    crate::ValueRetention::Kept,
                )?)?,
            });
        }
        let retained_bytes = effective_chain_bytes(&chain);
        Ok(Self {
            chain: crate::identity_copy::try_storage_box(chain)?,
            retained_bytes,
        })
    }

    /// The owning effective type, when this is a member. Reconstructing the
    /// owner clones its flat prefix; use [`Self::owner_chain`] to borrow it.
    pub(crate) fn owner_effective_type(&self) -> Option<EffectiveId> {
        (self.chain.len() > 1).then(|| {
            let chain = self.chain[..self.chain.len() - 1].to_vec();
            let retained_bytes = effective_chain_bytes(&chain);
            EffectiveId {
                chain: crate::StorageBox::new(chain),
                retained_bytes,
            }
        })
    }

    /// The original declaration key.
    pub fn original(&self) -> &OriginalDeclarationKey {
        self.chain
            .last()
            .expect("EffectiveId::new always records an original")
    }

    /// The owning declarations from the root type through this declaration.
    pub fn owner_chain(&self) -> &[OriginalDeclarationKey] {
        &self.chain
    }

    #[cfg(test)]
    pub(crate) fn fixture(byte: u8) -> Self {
        Self::new(
            None,
            OriginalDeclarationKey::new("test", alloc::format!("Node{byte}")),
        )
    }
}

/// The least root type node of an object universe.
///
/// The owned node is boxed so a refusal carrying two universe ids remains a
/// small error value; the public identity and its component order are unchanged.
#[derive(Debug, Eq)]
pub struct UniverseId(crate::StorageBox<NodeKey>);

impl UniverseId {
    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-6")]
    pub(crate) fn copy_with_traversal<E>(
        &self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Self, crate::OperationError<E>> {
        traversal.poll()?;
        let root = self.root_type().clone();
        traversal.boxed(root).map(Self)
    }

    #[implements("FR-418-AC-1", "FR-418-AC-2", "FR-418-AC-6")]
    pub(crate) fn compare_with_traversal<E>(
        &self,
        other: &Self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<core::cmp::Ordering, crate::OperationError<E>> {
        self.0.compare_with_traversal(&other.0, traversal)
    }
}

impl UniverseId {
    /// Carry the admitted node id of the least root type declaration.
    pub fn construct(
        root_type: NodeKey,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        crate::value_traversal::bounded(bounds, storage, |context| {
            crate::operation_result::split(context.boxed(root_type).map(Self).map_err(Into::into))
        })
    }

    pub(crate) fn new(root_type: NodeKey) -> Self {
        Self(crate::StorageBox::new(root_type))
    }

    /// The least root type declaration node.
    pub fn root_type(&self) -> &NodeKey {
        &self.0
    }

    #[implements("FR-379-AC-8")]
    pub(crate) fn retained_bytes(&self) -> usize {
        crate::StorageBox::<NodeKey>::allocation_bytes()
            .unwrap_or(usize::MAX)
            .saturating_add(self.0.retained_bytes())
    }

    #[cfg(test)]
    pub(crate) fn fixture(byte: u8) -> Self {
        Self::new(NodeKey::fixture(byte))
    }
}

/// Which of QSpec FR-142's two unit identity kinds a [`UnitId`] carries.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum UnitDomain {
    /// A declared unit's admitted node identity.
    Declared,
    /// A compound unit's canonical list of root-unit terms.
    Compound,
}

/// A quantity's unit identity: a declared unit node or canonical compound terms.
/// The two domains remain distinct even when their displayed parts coincide.
#[derive(Eq)]
pub enum UnitId {
    /// One declared unit node.
    Declared(NodeKey),
    /// The evaluator-owned, ordered list of root-unit nodes and nonzero exponents.
    Compound(crate::StorageBox<Vec<(NodeKey, Integer)>>),
}

impl fmt::Debug for UnitId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Keep a unit on one line inside an alternate Debug of a quantity
        // type, as FR-387's bounded type layout requires.
        match self {
            Self::Declared(node) => write!(f, "UnitId(Declared({node:?}))"),
            Self::Compound(terms) => write!(f, "UnitId(Compound({terms:?}))"),
        }
    }
}

impl UnitId {
    /// Compare borrowed unit identities through the original caller policy.

    #[implements("FR-418-AC-1", "FR-418-AC-2", "FR-418-AC-6")]
    pub(crate) fn compare_with_traversal<E>(
        &self,
        other: &Self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<core::cmp::Ordering, crate::OperationError<E>> {
        use core::cmp::Ordering;
        match (self, other) {
            (Self::Declared(left), Self::Declared(right)) => {
                left.compare_with_traversal(right, traversal)
            }
            (Self::Declared(_), Self::Compound(_)) => Ok(Ordering::Less),
            (Self::Compound(_), Self::Declared(_)) => Ok(Ordering::Greater),
            (Self::Compound(left), Self::Compound(right)) => {
                for (index, ((a, x), (b, y))) in left.iter().zip(right.iter()).enumerate() {
                    traversal.checkpoint(index)?;
                    let order = a.compare_with_traversal(b, traversal)?;
                    if order.is_ne() {
                        return Ok(order);
                    }
                    let order = x.compare_with_traversal(y, traversal)?;
                    if order.is_ne() {
                        return Ok(order);
                    }
                }
                Ok(left.len().cmp(&right.len()))
            }
        }
    }
    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn equal_with_traversal<E>(
        &self,
        other: &Self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<bool, crate::OperationError<E>> {
        self.compare_with_traversal(other, traversal)
            .map(core::cmp::Ordering::is_eq)
    }
}

impl UnitId {
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub(crate) fn copy_with_traversal<E>(
        &self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Self, crate::OperationError<E>> {
        match self {
            Self::Declared(node) => Ok(Self::Declared(node.clone())),
            Self::Compound(terms) => {
                let mut copied = traversal.vector(crate::ValueRetention::Kept, terms.len())?;
                for (index, (node, exponent)) in terms.iter().enumerate() {
                    traversal.checkpoint(index)?;
                    copied.push((node.clone(), traversal.copy_integer(exponent)?));
                }
                let terms = crate::StorageBox::try_unowned(copied).map_err(|stop| match stop {
                    crate::Stop::Physical(cause) => crate::IdentityCopyError::Storage(cause),
                    crate::Stop::ValueLimit { .. }
                    | crate::Stop::Cancelled { .. }
                    | crate::Stop::Semantic(_) => {
                        unreachable!("unowned UnitId allocation has no semantic stop")
                    }
                })?;
                Ok(Self::Compound(terms))
            }
        }
    }

    /// Carry the admitted node identity of one declared unit.
    pub(crate) fn declared(key: NodeKey) -> Self {
        Self::Declared(key)
    }

    /// Carry caller-admitted canonical compound-unit terms without
    /// normalizing or validating unit algebra. An empty list is dimensionless.
    pub(crate) fn compound(terms: Vec<(NodeKey, Integer)>) -> Self {
        Self::Compound(crate::StorageBox::new(terms))
    }

    /// Edge count and the widest exponent, the amounts `admit_bounds` checks.
    pub(crate) fn bound_amounts(&self) -> (u64, u64) {
        match self {
            Self::Declared(_) => (0, 0),
            Self::Compound(terms) => (
                crate::length_amount(terms.len()),
                terms
                    .iter()
                    .map(|(_, exponent)| exponent.magnitude_bits())
                    .max()
                    .unwrap_or(0),
            ),
        }
    }

    pub(crate) fn admit_bounds(&self, bounds: &crate::Bounds) -> Result<(), crate::Stop> {
        if let Self::Compound(terms) = self {
            bounds.check(
                crate::LimitKind::UnitEdges,
                crate::length_amount(terms.len()),
            )?;
            for (index, (_, exponent)) in terms.iter().enumerate() {
                if index != 0 && index % 256 == 0 {
                    bounds.poll()?;
                }
                bounds.check(crate::LimitKind::IntegerBits, exponent.magnitude_bits())?;
            }
        }
        Ok(())
    }

    /// Carry caller-admitted canonical terms with checked edge and exponent
    /// dimensions, retaining the vector and its allocation owner.
    pub fn from_compound_terms(
        terms: Vec<(NodeKey, Integer)>,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        Self::retain_compound_terms(terms, None, bounds, storage)
    }

    #[cfg(feature = "json-object")]
    pub(crate) fn from_wire_terms(
        terms: crate::value_traversal::Worklist<(NodeKey, Integer)>,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        let (terms, lease) = terms.into_parts();
        Self::retain_compound_terms(terms, lease, bounds, storage)
    }

    fn retain_compound_terms(
        terms: Vec<(NodeKey, Integer)>,
        lease: Option<crate::StorageLease>,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        crate::value_traversal::bounded(bounds, storage, |context| {
            crate::operation_result::split((|| {
                bounds.poll()?;
                bounds.check(
                    crate::LimitKind::UnitEdges,
                    crate::length_amount(terms.len()),
                )?;
                let lease = match lease {
                    Some(lease) => Some(lease),
                    None => context
                        .workspace(terms.capacity(), core::mem::size_of::<(NodeKey, Integer)>())?,
                };
                for (_, exponent) in &terms {
                    bounds.poll()?;
                    bounds.check(crate::LimitKind::IntegerBits, exponent.magnitude_bits())?;
                }
                Ok(Self::Compound(context.boxed_with_storage(terms, lease)?))
            })())
        })
    }

    /// Copy this unit identity through a caller budget without changing its
    /// declared node or the order and contents of its compound terms.
    #[implements("FR-390-AC-10")]
    pub(crate) fn try_clone_with_budget(
        &self,
        budget: &mut (impl IntegerDecimalBudget + ?Sized),
    ) -> Result<Self, IntegerError> {
        match self {
            Self::Declared(node) => {
                budget.poll().map_err(|_| IntegerError::Denied)?;
                Ok(Self::Declared(node.clone()))
            }
            Self::Compound(terms) => {
                budget.poll().map_err(|_| IntegerError::Denied)?;
                let requested = terms
                    .len()
                    .saturating_mul(core::mem::size_of::<(NodeKey, Integer)>());
                if requested == usize::MAX {
                    return Err(IntegerError::Allocation { requested });
                }
                let mut lease = budget
                    .reserve_block(requested)
                    .map_err(|_| IntegerError::Denied)?;
                let mut copied = Vec::new();
                copied
                    .try_reserve_exact(terms.len())
                    .map_err(|_| IntegerError::Allocation { requested })?;
                for (node, exponent) in terms.iter() {
                    budget.poll().map_err(|_| IntegerError::Denied)?;
                    copied.push((node.clone(), exponent.try_clone_with_budget(budget)?));
                }
                let metadata = crate::StorageBox::<Vec<(NodeKey, Integer)>>::allocation_bytes()
                    .map_err(|_| IntegerError::Allocation {
                        requested: usize::MAX,
                    })?;
                let metadata_lease = budget
                    .reserve_block(metadata)
                    .map_err(|_| IntegerError::Denied)?;
                if let Some(metadata_lease) = metadata_lease {
                    if let Some(existing) = &mut lease {
                        existing
                            .merge(metadata_lease)
                            .expect("same unit storage owner");
                    } else {
                        lease = Some(metadata_lease);
                    }
                }
                crate::StorageBox::try_new(copied, lease)
                    .map(Self::Compound)
                    .map_err(|_| IntegerError::Allocation {
                        requested: metadata,
                    })
            }
        }
    }

    /// The identity domain.
    pub fn domain(&self) -> UnitDomain {
        match self {
            Self::Declared(_) => UnitDomain::Declared,
            Self::Compound(_) => UnitDomain::Compound,
        }
    }

    /// The admitted node for a declared unit, if this is one.
    pub fn declared_key(&self) -> Option<&NodeKey> {
        match self {
            Self::Declared(key) => Some(key),
            Self::Compound(_) => None,
        }
    }

    /// The canonical terms of a compound unit, if this is one.
    pub fn compound_terms(&self) -> Option<&[(NodeKey, Integer)]> {
        match self {
            Self::Declared(_) => None,
            Self::Compound(terms) => Some(terms.as_slice()),
        }
    }

    pub(crate) fn retained_bytes_with_traversal<E>(
        &self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<usize, crate::OperationError<E>> {
        match self {
            Self::Declared(node) => Ok(node.retained_bytes()),
            Self::Compound(terms) => {
                let mut bytes = terms
                    .capacity()
                    .saturating_mul(core::mem::size_of::<(NodeKey, Integer)>())
                    .saturating_add(
                        crate::StorageBox::<Vec<(NodeKey, Integer)>>::allocation_bytes()
                            .unwrap_or(usize::MAX),
                    );
                for (node, integer) in terms.iter() {
                    traversal.poll()?;
                    bytes = bytes
                        .saturating_add(node.retained_bytes())
                        .saturating_add(integer.retained_bytes());
                }
                Ok(bytes)
            }
        }
    }

    #[implements("FR-379-AC-8")]
    pub(crate) fn retained_bytes(&self) -> usize {
        match self {
            Self::Declared(node) => node.retained_bytes(),
            Self::Compound(terms) => terms
                .capacity()
                .saturating_mul(core::mem::size_of::<(NodeKey, Integer)>())
                .saturating_add(
                    crate::StorageBox::<Vec<(NodeKey, Integer)>>::allocation_bytes()
                        .unwrap_or(usize::MAX),
                )
                .saturating_add(
                    terms
                        .iter()
                        .map(|(node, integer)| {
                            node.retained_bytes()
                                .saturating_add(integer.retained_bytes())
                        })
                        .fold(0, usize::saturating_add),
                ),
        }
    }
}

/// An empty union member name.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("a union member identity requires a nonempty name")]
pub struct EmptyVariantName;

/// The declaration node and exact case name of an enum or union member.
#[derive(Eq)]
pub struct VariantId {
    owner: NodeKey,
    case: crate::StorageBox<String>,
}

impl fmt::Debug for VariantId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "VariantId({:?}, {:?})", self.owner, self.case)
    }
}

impl Clone for VariantId {
    fn clone(&self) -> Self {
        Self {
            owner: self.owner.clone(),
            case: self.case.clone(),
        }
    }
}

impl VariantId {
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-6")]
    pub(crate) fn copy_with_traversal<E>(
        &self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Self, crate::OperationError<E>> {
        traversal.poll()?;
        Ok(self.clone())
    }

    #[implements("FR-418-AC-1", "FR-418-AC-2", "FR-418-AC-6")]
    pub(crate) fn compare_with_traversal<E>(
        &self,
        other: &Self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<core::cmp::Ordering, crate::OperationError<E>> {
        let order = self.owner.compare_with_traversal(&other.owner, traversal)?;
        if order.is_ne() {
            return Ok(order);
        }
        traversal.bytes(self.case.as_bytes(), other.case.as_bytes())
    }
    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn equal_with_traversal<E>(
        &self,
        other: &Self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<bool, crate::OperationError<E>> {
        self.compare_with_traversal(other, traversal)
            .map(core::cmp::Ordering::is_eq)
    }
}

impl VariantId {
    /// Carry the admitted declaration and case. The caller checks membership.
    pub(crate) fn new(owner: NodeKey, case: impl Into<String>) -> Result<Self, EmptyVariantName> {
        let case = case.into();
        if case.is_empty() {
            return Err(EmptyVariantName);
        }
        Ok(Self {
            owner,
            case: crate::StorageBox::new(case),
        })
    }

    /// Carry the admitted declaration and nonempty member name.
    pub fn construct(
        owner: NodeKey,
        case: String,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        bounds.poll()?;
        if case.is_empty() {
            return Err(crate::Stop::Semantic(crate::SemanticStop::EmptyVariantName));
        }
        crate::value_traversal::bounded(bounds, storage, |context| {
            crate::operation_result::split((|| {
                Ok(Self {
                    owner,
                    case: retain_identity_text(case, bounds, context)?,
                })
            })())
        })
    }

    /// The owning enum or union declaration node.
    pub fn owner(&self) -> &NodeKey {
        &self.owner
    }

    /// The exact UTF-8 case name.
    pub fn case(&self) -> &str {
        &self.case
    }

    #[implements("FR-379-AC-8")]
    pub(crate) fn retained_bytes(&self) -> usize {
        self.owner
            .retained_bytes()
            .saturating_add(self.case.capacity())
    }

    #[cfg(test)]
    pub(crate) fn fixture(byte: u8) -> Self {
        Self::new(NodeKey::fixture(0), alloc::format!("Case{byte}")).unwrap()
    }
}

/// The declaring node or effective type that owns a member.
#[derive(Debug, Eq, Ord, PartialOrd)]
pub enum MemberOwner {
    /// A checked record, event, or object declaration node.
    Node(NodeKey),
    /// An effective model type declaration.
    Effective(EffectiveId),
}

/// A member name is empty.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("a member identity requires a nonempty name")]
pub struct EmptyMemberName;

/// The owning declaration and exact field identifier of a member.
#[derive(Debug, Eq, Ord, PartialOrd)]
pub struct MemberId {
    owner: MemberOwner,
    member: crate::StorageBox<String>,
}

impl core::hash::Hash for MemberOwner {
    #[implements("FR-389-AC-5")]
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        core::mem::discriminant(self).hash(state);
        match self {
            Self::Node(node) => node.hash(state),
            Self::Effective(identity) => identity.hash(state),
        }
    }
}
impl core::hash::Hash for MemberId {
    #[implements("FR-389-AC-5")]
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        self.owner.hash(state);
        self.member.hash(state);
    }
}

impl PartialEq for MemberOwner {
    #[implements("FR-389-AC-5", "FR-418-AC-2", "FR-418-AC-9")]
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Node(left), Self::Node(right)) => left == right,
            (Self::Effective(left), Self::Effective(right)) => left == right,
            _ => false,
        }
    }
}
impl PartialEq for MemberId {
    #[implements("FR-389-AC-5", "FR-418-AC-2", "FR-418-AC-9")]
    fn eq(&self, other: &Self) -> bool {
        self.owner == other.owner && self.member == other.member
    }
}
impl MemberOwner {
    #[implements("FR-389-AC-5", "FR-418-AC-2", "FR-418-AC-9")]
    fn same_with_traversal<E>(
        &self,
        other: &Self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<bool, crate::OperationError<E>> {
        traversal.poll()?;
        match (self, other) {
            (Self::Node(left), Self::Node(right)) => left
                .compare_with_traversal(right, traversal)
                .map(core::cmp::Ordering::is_eq),
            (Self::Effective(left), Self::Effective(right)) => left
                .compare_with_traversal(right, traversal)
                .map(core::cmp::Ordering::is_eq),
            _ => Ok(false),
        }
    }
}
impl MemberId {
    #[implements("FR-389-AC-5", "FR-418-AC-2", "FR-418-AC-9")]
    pub(crate) fn same_with_traversal<E>(
        &self,
        other: &Self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<bool, crate::OperationError<E>> {
        if !self.owner.same_with_traversal(&other.owner, traversal)? {
            return Ok(false);
        }
        traversal
            .bytes(self.member.as_bytes(), other.member.as_bytes())
            .map(core::cmp::Ordering::is_eq)
    }
}

impl Clone for MemberOwner {
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-6")]
    fn clone(&self) -> Self {
        match self {
            Self::Node(node) => Self::Node(node.clone()),
            Self::Effective(identity) => Self::Effective(identity.clone()),
        }
    }
}
impl MemberOwner {
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-6")]
    fn copy_with_traversal<E>(
        &self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Self, crate::OperationError<E>> {
        traversal.poll()?;
        Ok(match self {
            Self::Node(node) => Self::Node(node.clone()),
            Self::Effective(identity) => Self::Effective(identity.clone()),
        })
    }
}
impl Clone for MemberId {
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-6")]
    fn clone(&self) -> Self {
        Self {
            owner: self.owner.clone(),
            member: self.member.clone(),
        }
    }
}
impl MemberId {
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-6")]
    pub(crate) fn copy_with_traversal<E>(
        &self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Self, crate::OperationError<E>> {
        let owner = self.owner.copy_with_traversal(traversal)?;
        let member = self.member.clone();
        Ok(Self { owner, member })
    }

    /// Carry an admitted owner and nonempty declared field identifier.
    pub(crate) fn new(
        owner: MemberOwner,
        member: impl Into<String>,
    ) -> Result<Self, EmptyMemberName> {
        let member = member.into();
        if member.is_empty() {
            return Err(EmptyMemberName);
        }
        Ok(Self {
            owner,
            member: crate::StorageBox::new(member),
        })
    }

    /// Carry a nonempty field identity with its text storage owner.
    pub fn construct(
        owner: MemberOwner,
        member: String,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        bounds.poll()?;
        if member.is_empty() {
            return Err(crate::Stop::Semantic(crate::SemanticStop::EmptyMemberName));
        }
        crate::value_traversal::bounded(bounds, storage, |context| {
            crate::operation_result::split((|| {
                Ok(Self {
                    owner,
                    member: retain_identity_text(member, bounds, context)?,
                })
            })())
        })
    }

    #[cfg(feature = "json-object")]
    pub(crate) fn from_wire_parts(
        owner: MemberOwner,
        member: crate::json_object::builder::LeasedString,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        bounds.poll()?;
        if member.is_empty() {
            return Err(crate::Stop::Semantic(crate::SemanticStop::EmptyMemberName));
        }
        crate::value_traversal::bounded(bounds, storage, |context| {
            crate::operation_result::split((|| {
                Ok(Self {
                    owner,
                    member: retain_wire_text(member, bounds, context)?,
                })
            })())
        })
    }

    /// The owning declaration identity.
    pub fn owner(&self) -> &MemberOwner {
        &self.owner
    }

    /// The exact field identifier.
    pub fn member(&self) -> &str {
        &self.member
    }

    #[cfg(test)]
    pub(crate) fn fixture(byte: u8) -> Self {
        Self::new(
            MemberOwner::Node(NodeKey::fixture(0)),
            alloc::format!("field{byte}"),
        )
        .unwrap()
    }
}

/// The admitted `relation`/`population` declaration node identity.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct PopulationId(NodeKey);

impl PopulationId {
    /// Carry the admitted population declaration node.
    pub(crate) fn new(node: NodeKey) -> Self {
        Self(node)
    }

    /// Carry an already admitted population declaration node.
    pub fn construct(
        node: NodeKey,
        bounds: &crate::Bounds,
        _storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        bounds.poll()?;
        Ok(Self(node))
    }

    /// The population declaration node.
    pub fn node(&self) -> &NodeKey {
        &self.0
    }

    #[implements("FR-379-AC-8")]
    pub(crate) fn retained_bytes(&self) -> usize {
        self.0.retained_bytes()
    }

    #[cfg(test)]
    pub(crate) fn fixture(byte: u8) -> Self {
        Self::new(NodeKey::fixture(byte))
    }
}

/// An empty [`ObjectId`]: QSpec FR-035 requires a non-empty authored object
/// identity.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, thiserror::Error)]
#[error("an object identity has at least one authored UTF-8 byte")]
pub struct EmptyObjectIdentity;

/// The authored object half of a `Reference` payload's
/// `(UniverseId, ObjectId)` pair, carried as exact UTF-8 bytes.
#[derive(Debug, Eq)]
pub struct ObjectId(crate::StorageBox<String>);

impl ObjectId {
    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-6")]
    pub(crate) fn copy_with_traversal<E>(
        &self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Self, crate::OperationError<E>> {
        traversal.poll()?;
        Ok(Self(self.0.clone()))
    }

    #[implements("FR-418-AC-1", "FR-418-AC-2", "FR-418-AC-6")]
    pub(crate) fn compare_with_traversal<E>(
        &self,
        other: &Self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<core::cmp::Ordering, crate::OperationError<E>> {
        traversal.bytes(self.0.as_bytes(), other.0.as_bytes())
    }
}

impl ObjectId {
    /// The one public constructor: `identity`'s own authored UTF-8 bytes,
    /// exactly as supplied. Refuses only when `identity` is empty (QSpec
    /// QSpec-FR-035); this crate performs no other validation of the authored
    /// identity.
    #[implements("FR-418-AC-6")]
    pub(crate) fn new(identity: impl Into<String>) -> Result<Self, EmptyObjectIdentity> {
        let identity = identity.into();
        if identity.is_empty() {
            return Err(EmptyObjectIdentity);
        }
        Ok(Self(crate::StorageBox::new(identity)))
    }

    /// Carry nonempty authored UTF-8 bytes with their live storage owner.
    pub fn construct(
        identity: String,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        bounds.poll()?;
        if identity.is_empty() {
            return Err(crate::Stop::Semantic(
                crate::SemanticStop::EmptyObjectIdentity,
            ));
        }
        crate::value_traversal::bounded(bounds, storage, |context| {
            crate::operation_result::split(
                retain_identity_text(identity, bounds, context).map(Self),
            )
        })
    }

    /// The identity's own exact UTF-8 bytes.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    #[implements("FR-379-AC-8")]
    pub(crate) fn retained_bytes(&self) -> usize {
        self.0
            .capacity()
            .saturating_add(crate::StorageBox::<String>::allocation_bytes().unwrap_or(usize::MAX))
    }
}

impl fmt::Display for ObjectId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Ord for OriginalDeclarationKey {
    #[implements("FR-418-AC-1")]
    fn cmp(&self, other: &Self) -> core::cmp::Ordering {
        self.package()
            .cmp(other.package())
            .then_with(|| self.node().cmp(other.node()))
    }
}
impl PartialOrd for OriginalDeclarationKey {
    #[implements("FR-418-AC-1")]
    fn partial_cmp(&self, other: &Self) -> Option<core::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl PartialEq for OriginalDeclarationKey {
    #[implements("FR-418-AC-1")]
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Ord for EffectiveId {
    #[implements("FR-418-AC-1")]
    fn cmp(&self, other: &Self) -> core::cmp::Ordering {
        self.chain
            .len()
            .cmp(&other.chain.len())
            .then_with(|| self.chain.as_slice().cmp(other.chain.as_slice()))
    }
}
impl PartialOrd for EffectiveId {
    #[implements("FR-418-AC-1")]
    fn partial_cmp(&self, other: &Self) -> Option<core::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl PartialEq for EffectiveId {
    #[implements("FR-418-AC-1")]
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Ord for UniverseId {
    #[implements("FR-418-AC-1")]
    fn cmp(&self, other: &Self) -> core::cmp::Ordering {
        self.root_type().cmp(other.root_type())
    }
}
impl PartialOrd for UniverseId {
    #[implements("FR-418-AC-1")]
    fn partial_cmp(&self, other: &Self) -> Option<core::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl PartialEq for UniverseId {
    #[implements("FR-418-AC-1")]
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Ord for UnitId {
    #[implements("FR-418-AC-1")]
    fn cmp(&self, other: &Self) -> core::cmp::Ordering {
        match (self, other) {
            (Self::Declared(left), Self::Declared(right)) => left.cmp(right),
            (Self::Declared(_), Self::Compound(_)) => core::cmp::Ordering::Less,
            (Self::Compound(_), Self::Declared(_)) => core::cmp::Ordering::Greater,
            (Self::Compound(left), Self::Compound(right)) => left.as_slice().cmp(right.as_slice()),
        }
    }
}
impl PartialOrd for UnitId {
    #[implements("FR-418-AC-1")]
    fn partial_cmp(&self, other: &Self) -> Option<core::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl PartialEq for UnitId {
    #[implements("FR-418-AC-1")]
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Ord for VariantId {
    #[implements("FR-418-AC-1")]
    fn cmp(&self, other: &Self) -> core::cmp::Ordering {
        self.owner
            .cmp(&other.owner)
            .then_with(|| self.case.as_str().cmp(other.case.as_str()))
    }
}
impl PartialOrd for VariantId {
    #[implements("FR-418-AC-1")]
    fn partial_cmp(&self, other: &Self) -> Option<core::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl PartialEq for VariantId {
    #[implements("FR-418-AC-1")]
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Ord for ObjectId {
    #[implements("FR-418-AC-1")]
    fn cmp(&self, other: &Self) -> core::cmp::Ordering {
        self.as_str().cmp(other.as_str())
    }
}
impl PartialOrd for ObjectId {
    #[implements("FR-418-AC-1")]
    fn partial_cmp(&self, other: &Self) -> Option<core::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl PartialEq for ObjectId {
    #[implements("FR-418-AC-1")]
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl core::hash::Hash for OriginalDeclarationKey {
    #[implements("FR-389-AC-3")]
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        core::hash::Hash::hash(&self.package, state);
        core::hash::Hash::hash(&self.node, state);
    }
}

impl core::hash::Hash for EffectiveId {
    #[implements("FR-389-AC-3")]
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        core::hash::Hash::hash(&self.chain, state);
    }
}

impl core::hash::Hash for UniverseId {
    #[implements("FR-389-AC-3")]
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        core::hash::Hash::hash(&self.0, state);
    }
}

impl core::hash::Hash for VariantId {
    #[implements("FR-389-AC-4")]
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        core::hash::Hash::hash(&self.owner, state);
        core::hash::Hash::hash(&self.case, state);
    }
}

impl core::hash::Hash for ObjectId {
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        core::hash::Hash::hash(&self.0, state);
    }
}

impl core::hash::Hash for UnitId {
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        core::hash::Hash::hash(&core::mem::discriminant(self), state);
        match self {
            Self::Declared(node) => core::hash::Hash::hash(node, state),
            Self::Compound(terms) => core::hash::Hash::hash(terms, state),
        }
    }
}

impl Clone for EffectiveId {
    #[implements("FR-418-AC-6")]
    fn clone(&self) -> Self {
        Self {
            chain: self.chain.clone(),
            retained_bytes: self.retained_bytes,
        }
    }
}

impl Clone for UniverseId {
    #[implements("FR-418-AC-6")]
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl Clone for ObjectId {
    #[implements("FR-418-AC-6")]
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl Clone for UnitId {
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-6")]
    fn clone(&self) -> Self {
        match self {
            Self::Declared(node) => Self::Declared(node.clone()),
            Self::Compound(terms) => Self::Compound(terms.clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;
    use core::cmp::Ordering;
    use ix_trace_rs::trace;
    use std::collections::{hash_map::DefaultHasher, HashSet};
    use std::hash::{Hash, Hasher};

    #[test]
    fn checked_effective_copy_preserves_text_limit_stop() {
        let id = EffectiveId::new(None, OriginalDeclarationKey::new("package", "node"));
        let bounds = crate::Bounds::new(
            crate::ValueLimits {
                integer_bits: 64,
                decimal_digits: 64,
                scale_expansion: 64,
                text_input_bytes: 3,
                text_scalars: 64,
                normalized_scalars: 64,
                unit_edges: 64,
                value_occurrences: 64,
            },
            crate::Cancel::new(),
        );
        let storage = crate::StorageBudget::new(crate::StorageClass::Workspace, 4096);

        assert_eq!(
            id.checked_copy(&bounds, &storage),
            Err(crate::Stop::ValueLimit {
                limit: crate::LimitKind::TextInputBytes,
                bound: 3,
                needed: crate::Needed::Exact(7),
            })
        );
    }

    #[test]
    #[trace("FR-391-AC-4", "TC-940")]
    fn checked_effective_copy_succeeds_without_small_storage_lease() {
        let id = EffectiveId::new(None, OriginalDeclarationKey::new("package", "node"));
        let bounds = crate::Bounds::new(
            crate::ValueLimits {
                integer_bits: u64::MAX,
                decimal_digits: u64::MAX,
                scale_expansion: u64::MAX,
                text_input_bytes: u64::MAX,
                text_scalars: u64::MAX,
                normalized_scalars: u64::MAX,
                unit_edges: u64::MAX,
                value_occurrences: u64::MAX,
            },
            crate::Cancel::new(),
        );
        let storage = crate::StorageBudget::new(crate::StorageClass::Workspace, 0);
        assert_eq!(id.checked_copy(&bounds, &storage).unwrap(), id);
    }

    #[test]
    #[trace("FR-391-AC-4", "TC-940")]
    fn effective_copy_projects_allocation_and_capacity_publicly() {
        assert_eq!(
            crate::operation_result::access_stop::<core::convert::Infallible>(
                IdentityCopyError::Allocation { requested: 17 }
            ),
            Ok(crate::Stop::Physical(crate::PhysicalStop::Allocation {
                requested_bytes: 17,
            }))
        );
        assert_eq!(
            crate::operation_result::access_stop::<core::convert::Infallible>(
                IdentityCopyError::Capacity { requested: 23 }
            ),
            Ok(crate::Stop::Physical(crate::PhysicalStop::Capacity {
                requested: crate::Needed::Exact(23),
            }))
        );
    }

    /// Trace: FR-391-AC-1, TC-940.
    #[trace("FR-391-AC-1", "TC-940")]
    #[test]
    fn fallible_effective_copy_preserves_deep_components_on_small_stack() {
        std::thread::Builder::new()
            .stack_size(512 * 1024)
            .spawn(|| {
                let root = EffectiveId::new(None, OriginalDeclarationKey::new("root", "start"));
                let bounds = crate::Bounds::new(
                    crate::ValueLimits {
                        integer_bits: u64::MAX,
                        decimal_digits: u64::MAX,
                        scale_expansion: u64::MAX,
                        text_input_bytes: u64::MAX,
                        text_scalars: u64::MAX,
                        normalized_scalars: u64::MAX,
                        unit_edges: u64::MAX,
                        value_occurrences: u64::MAX,
                    },
                    crate::Cancel::new(),
                );
                let storage = crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30);
                assert_eq!(root.checked_copy(&bounds, &storage).unwrap(), root);
                let mut id = root;
                for depth in 0..10_000 {
                    id = EffectiveId::new(
                        Some(id),
                        OriginalDeclarationKey::new("member", alloc::format!("node{depth}")),
                    );
                }
                let copy = id.checked_copy(&bounds, &storage).unwrap();
                assert_eq!(copy, id);
                assert_eq!(copy.owner_chain(), id.owner_chain());
                let hash = |value: &EffectiveId| {
                    let mut state = DefaultHasher::new();
                    value.hash(&mut state);
                    state.finish()
                };
                assert_eq!(hash(&copy), hash(&id));
                for changed_at in [0, 5_000, 10_000] {
                    let mut changed = id.try_clone().unwrap();
                    changed.chain[changed_at].node.push('x');
                    assert_eq!(id.cmp(&changed), copy.cmp(&changed));
                    assert_ne!(copy, changed);
                }
                drop(copy);
                drop(id);
            })
            .unwrap()
            .join()
            .unwrap();
    }

    /// Trace: FR-391-AC-2, TC-940.
    #[trace("FR-391-AC-2", "TC-940")]
    #[test]
    fn effective_copy_native_refusal_is_typed_and_atomic() {
        let source = EffectiveId::new(None, OriginalDeclarationKey::new("pkg", "node"));
        let mut source_unchanged = false;
        let result = source.try_clone_with_native_hook(&mut |_| {
            source_unchanged = source.owner_chain()[0].node() == "node";
            false
        });
        assert!(matches!(
            result,
            Err(IdentityCopyError::Allocation { requested }) if requested > 0
        ));
        assert!(source_unchanged);
        assert_eq!(source.try_clone().unwrap(), source);
    }

    #[trace("TC-938", "FR-389-AC-3", "FR-389-AC-7")]
    #[test]
    fn deep_effective_owner_chain_clones_compares_hashes_and_drops_on_small_stack() {
        std::thread::Builder::new()
            .stack_size(512 * 1024)
            .spawn(|| {
                let mut id = EffectiveId::new(None, OriginalDeclarationKey::new("Pkg", "root"));
                for _ in 0..10_000 {
                    id = EffectiveId::new(Some(id), OriginalDeclarationKey::new("Pkg", "member"));
                }
                let copy = id.clone();
                assert_eq!(id, copy);
                assert_eq!(id.cmp(&copy), Ordering::Equal);
                let mut changed = copy.clone();
                *changed
                    .chain
                    .last_mut()
                    .expect("effective id has an original") =
                    OriginalDeclarationKey::new("Pkg", "member2");
                assert!(id < changed);
                let hash = |value: &EffectiveId| {
                    let mut hasher = DefaultHasher::new();
                    value.hash(&mut hasher);
                    hasher.finish()
                };
                assert_eq!(hash(&id), hash(&copy));
                assert!(alloc::format!("{id:?}").starts_with("EffectiveId"));
                assert_eq!(id.owner_chain().len(), 10_001);
                let owner = id.owner_effective_type().expect("deep member has an owner");
                assert_eq!(owner.owner_chain().len(), 10_000);
                drop(owner);
                drop(copy);
                drop(changed);
                drop(id);
            })
            .expect("spawn small stack")
            .join()
            .expect("deep effective owner operations complete");
    }

    /// Trace: FR-389-AC-3, TC-938.
    #[trace("FR-389-AC-3", "TC-938")]
    #[test]
    fn effective_and_universe_components_keep_their_owners() {
        let original = OriginalDeclarationKey::new("Pkg", "Type");
        let type_id = EffectiveId::new(None, original.clone());
        let same = EffectiveId::new(None, original.clone());
        let member = EffectiveId::new(
            Some(type_id.clone()),
            OriginalDeclarationKey::new("Pkg", "field"),
        );
        assert_eq!(type_id, same);
        assert_eq!(HashSet::from([type_id.clone(), same]).len(), 1);
        assert_ne!(type_id, member);
        assert_eq!(member.owner_effective_type(), Some(type_id.clone()));
        let root_z = EffectiveId::new(None, OriginalDeclarationKey::new("Pkg", "Z"));
        let member_of_a = EffectiveId::new(
            Some(EffectiveId::new(
                None,
                OriginalDeclarationKey::new("Pkg", "A"),
            )),
            OriginalDeclarationKey::new("Pkg", "member"),
        );
        assert!(
            root_z < member_of_a,
            "null owner sorts before any present owner"
        );
        assert_ne!(
            type_id,
            EffectiveId::new(None, OriginalDeclarationKey::new("Other", "Type"))
        );

        let universe = UniverseId::new(NodeKey::fixture(1));
        let same_universe = UniverseId::new(NodeKey::fixture(1));
        assert_eq!(universe, same_universe);
        assert_eq!(HashSet::from([universe.clone(), same_universe]).len(), 1);
        assert_ne!(universe, UniverseId::new(NodeKey::fixture(2)));
        assert!(universe < UniverseId::new(NodeKey::fixture(2)));
    }

    /// Trace: FR-389-AC-4, FR-389-AC-5, TC-938.
    #[trace("FR-389-AC-4", "FR-389-AC-5", "TC-938")]
    #[test]
    fn member_variant_and_population_identities_keep_exact_components() {
        let owner = NodeKey::fixture(1);
        let other = NodeKey::fixture(2);
        let field = MemberId::new(MemberOwner::Node(owner.clone()), "field").unwrap();
        assert_eq!(
            field,
            MemberId::new(MemberOwner::Node(owner.clone()), "field").unwrap()
        );
        assert_eq!(
            HashSet::from([
                field.clone(),
                MemberId::new(MemberOwner::Node(owner.clone()), "field").unwrap(),
            ])
            .len(),
            1
        );
        assert_ne!(
            field,
            MemberId::new(MemberOwner::Node(other.clone()), "field").unwrap()
        );
        assert_ne!(
            field,
            MemberId::new(MemberOwner::Node(owner.clone()), "other").unwrap()
        );
        assert!(MemberOwner::Node(owner.clone()) < MemberOwner::Effective(EffectiveId::fixture(1)));
        let effective_field = MemberId::new(
            MemberOwner::Effective(EffectiveId::new(
                None,
                OriginalDeclarationKey::new("acme/orders", "Order"),
            )),
            "total",
        )
        .unwrap();
        let other_effective_field = MemberId::new(
            MemberOwner::Effective(EffectiveId::new(
                None,
                OriginalDeclarationKey::new("acme/orders", "Invoice"),
            )),
            "total",
        )
        .unwrap();
        assert_ne!(effective_field, other_effective_field);
        assert!(field < effective_field);
        assert_eq!(
            MemberId::new(MemberOwner::Node(owner.clone()), ""),
            Err(EmptyMemberName)
        );

        let case = VariantId::new(owner.clone(), "Gold Plus").unwrap();
        assert_eq!(case.case(), "Gold Plus");
        assert_eq!(
            HashSet::from([
                case.clone(),
                VariantId::new(owner.clone(), "Gold Plus").unwrap()
            ])
            .len(),
            1
        );
        assert_ne!(case, VariantId::new(other, "Gold Plus").unwrap());
        assert_ne!(case, VariantId::new(owner, "Café").unwrap());
        assert_eq!(
            VariantId::new(NodeKey::fixture(1), ""),
            Err(EmptyVariantName)
        );

        assert_eq!(
            PopulationId::new(NodeKey::fixture(3)),
            PopulationId::new(NodeKey::fixture(3))
        );
        assert_eq!(
            HashSet::from([
                PopulationId::new(NodeKey::fixture(3)),
                PopulationId::new(NodeKey::fixture(3)),
            ])
            .len(),
            1
        );
        assert_ne!(
            PopulationId::new(NodeKey::fixture(3)),
            PopulationId::new(NodeKey::fixture(4))
        );
        assert!(PopulationId::new(NodeKey::fixture(3)) < PopulationId::new(NodeKey::fixture(4)));
    }

    /// Trace: FR-389-AC-6, FR-088-AC-12, TC-938, TC-411.
    #[trace("FR-389-AC-6", "FR-389-AC-8", "FR-088-AC-12", "TC-938", "TC-411")]
    #[test]
    fn unit_domain_and_compound_terms_decide_identity_and_order() {
        let declared = UnitId::declared(NodeKey::fixture(1));
        let compound = UnitId::compound(vec![(NodeKey::fixture(1), Integer::one())]);
        assert_ne!(declared, compound);
        assert_eq!(declared.domain(), UnitDomain::Declared);
        assert_eq!(compound.domain(), UnitDomain::Compound);
        assert!(declared < compound);
        assert_eq!(
            compound,
            UnitId::compound(vec![(NodeKey::fixture(1), Integer::one())])
        );
        assert_ne!(
            compound,
            UnitId::compound(vec![(NodeKey::fixture(1), Integer::from(2_i64))])
        );
        assert_ne!(
            compound,
            UnitId::compound(vec![(NodeKey::fixture(2), Integer::one())])
        );
        assert!(
            UnitId::compound(vec![(NodeKey::fixture(1), Integer::from(2_i64))])
                < UnitId::compound(vec![(NodeKey::fixture(1), Integer::from(10_i64))])
        );
        assert!(UnitId::compound(vec![])
            .compound_terms()
            .unwrap()
            .is_empty());
    }

    #[test]
    fn object_id_keeps_authored_utf8_and_refuses_empty() {
        assert_eq!(ObjectId::new(""), Err(EmptyObjectIdentity));
        let a = ObjectId::new("o-1").unwrap();
        assert_eq!(a.as_str(), "o-1");
        assert_eq!(a.to_string(), "o-1");
        assert_eq!(a, ObjectId::new("o-1").unwrap());
        assert_ne!(a, ObjectId::new("o-2").unwrap());
    }

    fn roomy(cancel: crate::Cancel) -> crate::Bounds {
        crate::Bounds::new(
            crate::ValueLimits {
                integer_bits: 64,
                decimal_digits: 64,
                scale_expansion: 64,
                text_input_bytes: 64,
                text_scalars: 64,
                normalized_scalars: 64,
                unit_edges: 64,
                value_occurrences: 64,
            },
            cancel,
        )
    }

    fn workspace(bound: u64) -> crate::StorageBudget {
        crate::StorageBudget::new(crate::StorageClass::Workspace, bound)
    }

    fn admitted_key(
        level: usize,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<OriginalDeclarationKey, crate::Stop> {
        OriginalDeclarationKey::construct(
            "package".to_string(),
            alloc::format!("node{level}"),
            bounds,
            storage,
        )
    }

    fn level_by_level(
        depth: usize,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Option<EffectiveId>, crate::Stop> {
        let mut id: Option<EffectiveId> = None;
        for level in 0..depth {
            let key = admitted_key(level, bounds, storage)?;
            id = Some(EffectiveId::construct(id.as_ref(), key, bounds, storage)?);
        }
        Ok(id)
    }

    fn whole_chain(
        depth: usize,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Option<EffectiveId>, crate::Stop> {
        EffectiveId::from_chain(
            (0..depth).map(|level| admitted_key(level, bounds, storage)),
            bounds,
            storage,
        )
    }

    fn hash_of(id: &EffectiveId) -> u64 {
        let mut hasher = DefaultHasher::new();
        id.hash(&mut hasher);
        hasher.finish()
    }

    /// Trace: FR-389-AC-19, TC-938.
    #[trace("FR-389-AC-19", "TC-938")]
    #[test]
    fn whole_chain_identity_equals_level_by_level_construction() {
        let bounds = roomy(crate::Cancel::new());
        for depth in [0, 1, 2, 3, 5, 8, 33] {
            let (left, right) = (workspace(1 << 20), workspace(1 << 20));
            let expected = level_by_level(depth, &bounds, &left).unwrap();
            let actual = whole_chain(depth, &bounds, &right).unwrap();
            assert_eq!(actual, expected, "depth {depth}");
            assert_eq!(right.live(), left.live(), "depth {depth}");
            if let (Some(actual), Some(expected)) = (&actual, &expected) {
                assert_eq!(actual.owner_chain(), expected.owner_chain());
                assert_eq!(actual.retained_bytes(), expected.retained_bytes());
                assert_eq!(hash_of(actual), hash_of(expected));
                assert_eq!(actual.cmp(expected), Ordering::Equal);
            }
            drop(actual);
            assert_eq!(right.live(), 0, "depth {depth}");
        }
    }

    /// Trace: FR-389-AC-19, TC-938.
    #[trace("FR-389-AC-19", "TC-938")]
    #[test]
    fn whole_chain_admits_every_storage_bound_that_level_by_level_admits() {
        let bounds = roomy(crate::Cancel::new());
        for depth in [1, 2, 3, 4, 5, 6, 8, 33] {
            let mut bound = 0;
            loop {
                let (left, right) = (workspace(bound), workspace(bound));
                let expected = level_by_level(depth, &bounds, &left);
                let actual = whole_chain(depth, &bounds, &right);
                if expected.is_ok() {
                    assert_eq!(actual, expected, "depth {depth} bound {bound}");
                    assert_eq!(right.live(), left.live(), "depth {depth} bound {bound}");
                    break;
                }
                match actual {
                    Ok(actual) => {
                        let ample = workspace(1 << 20);
                        assert_eq!(Ok(actual), level_by_level(depth, &bounds, &ample));
                    }
                    Err(stop) => {
                        assert!(
                            matches!(
                                stop,
                                crate::Stop::Physical(crate::PhysicalStop::WorkspaceLimit { .. })
                            ),
                            "depth {depth} bound {bound}: {stop:?}"
                        );
                        assert_eq!(right.live(), 0, "depth {depth} bound {bound}");
                    }
                }
                bound += 1;
            }
        }
    }

    /// Trace: FR-389-AC-19, TC-938.
    #[trace("FR-389-AC-19", "TC-938")]
    #[test]
    fn whole_chain_live_storage_covers_the_allocated_capacity_at_every_poll() {
        use std::sync::atomic::{AtomicUsize, Ordering as Atomic};
        let entry = core::mem::size_of::<OriginalDeclarationKey>();
        for depth in [1, 2, 3, 6, 33, 100] {
            let storage = workspace(1 << 20);
            let short = std::sync::Arc::new(AtomicUsize::new(0));
            let largest = std::sync::Arc::new(AtomicUsize::new(0));
            let (live, below, most) = (storage.clone(), short.clone(), largest.clone());
            let cancel = crate::Cancel::observing(move || {
                let allocated = chain_probe::allocation();
                most.fetch_max(allocated, Atomic::Relaxed);
                if live.live() < (allocated * entry) as u64 {
                    below.fetch_add(1, Atomic::Relaxed);
                }
            });
            chain_probe::allocated(0);
            // Prebuilt keys hold no reservation, so only the chain's is live.
            let id = EffectiveId::from_chain(
                (0..depth).map(|level| {
                    Ok::<_, crate::Stop>(OriginalDeclarationKey::new(
                        "package",
                        alloc::format!("node{level}"),
                    ))
                }),
                &roomy(cancel),
                &storage,
            )
            .unwrap()
            .unwrap();
            assert_eq!(short.load(Atomic::Relaxed), 0, "depth {depth}");
            assert!(storage.live() >= (depth * entry) as u64);
            assert_eq!(chain_probe::allocation(), depth);
            // Old and new buffers were seen together while entries moved.
            if depth > 2 {
                assert!(largest.load(Atomic::Relaxed) > depth, "depth {depth}");
            }
            drop(id);
            assert_eq!(storage.live(), 0, "depth {depth}");
        }
    }

    #[derive(Debug, PartialEq)]
    enum ReadError {
        Stop(crate::Stop),
        Defect(usize),
    }

    impl From<crate::Stop> for ReadError {
        fn from(stop: crate::Stop) -> Self {
            Self::Stop(stop)
        }
    }

    /// A handle that cancels itself at poll `at`, and the number of polls seen.
    fn cancelling_at(
        at: usize,
    ) -> (
        crate::Cancel,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
    ) {
        use std::sync::atomic::{AtomicUsize, Ordering as Atomic};
        let seen = std::sync::Arc::new(AtomicUsize::new(0));
        let handle = std::sync::Arc::new(std::sync::OnceLock::<crate::Cancel>::new());
        let (count, this) = (seen.clone(), handle.clone());
        let cancel = crate::Cancel::observing(move || {
            if count.fetch_add(1, Atomic::Relaxed) + 1 == at {
                if let Some(cancel) = this.get() {
                    cancel.cancel(crate::CancelCause::Requested);
                }
            }
        });
        handle.set(cancel.clone()).ok();
        (cancel, seen)
    }

    /// Trace: FR-389-AC-19, TC-938.
    #[trace("FR-389-AC-19", "TC-938")]
    #[test]
    fn whole_chain_keeps_cancellation_and_source_errors_without_live_storage() {
        let depth = 5;
        let (cancel, seen) = cancelling_at(usize::MAX);
        let storage = workspace(1 << 20);
        drop(whole_chain(depth, &roomy(cancel), &storage).unwrap());
        let polls = seen.load(std::sync::atomic::Ordering::Relaxed);
        assert!(polls > depth);
        for at in 1..=polls {
            let (cancel, _) = cancelling_at(at);
            assert_eq!(
                whole_chain(depth, &roomy(cancel), &storage),
                Err(crate::Stop::Cancelled {
                    cause: crate::CancelCause::Requested
                }),
                "poll {at}"
            );
            assert_eq!(storage.live(), 0, "poll {at}");
        }

        let bounds = roomy(crate::Cancel::new());
        let mut taken = 0;
        let result = EffectiveId::from_chain(
            (0..depth).map(|level| {
                taken += 1;
                if level == 2 {
                    return Err(ReadError::Defect(level));
                }
                Ok(admitted_key(level, &bounds, &storage)?)
            }),
            &bounds,
            &storage,
        );
        assert_eq!(result, Err(ReadError::Defect(2)));
        assert_eq!(taken, 3);
        assert_eq!(storage.live(), 0);
    }

    /// Chain entries written or moved, and cancellation polls, of one
    /// construction over prebuilt keys.
    fn construction_cost(depth: usize, whole: bool) -> (usize, usize) {
        let (cancel, seen) = cancelling_at(usize::MAX);
        let bounds = roomy(cancel);
        let storage = workspace(u64::MAX);
        let key = |level| OriginalDeclarationKey::new("package", alloc::format!("node{level}"));
        chain_probe::take();
        let id = if whole {
            EffectiveId::from_chain(
                (0..depth).map(|level| Ok::<_, crate::Stop>(key(level))),
                &bounds,
                &storage,
            )
            .unwrap()
        } else {
            let mut id: Option<EffectiveId> = None;
            for level in 0..depth {
                id = Some(
                    EffectiveId::construct(id.as_ref(), key(level), &bounds, &storage).unwrap(),
                );
            }
            id
        };
        assert_eq!(id.unwrap().owner_chain().len(), depth);
        (
            chain_probe::take(),
            seen.load(std::sync::atomic::Ordering::Relaxed),
        )
    }

    /// Trace: FR-389-AC-19, TC-938.
    #[trace("FR-389-AC-19", "TC-938")]
    #[test]
    fn whole_chain_work_grows_linearly_with_depth() {
        let (copies, polls) = construction_cost(1024, true);
        let (twice_copies, twice_polls) = construction_cost(2048, true);
        assert!(copies >= 1024 && polls >= 1024);
        assert!(twice_copies <= 2 * copies + 2, "{copies} {twice_copies}");
        assert!(twice_polls <= 2 * polls + 2, "{polls} {twice_polls}");

        // The counters see the per-level prefix copy that the chain route avoids.
        let (copies, _) = construction_cost(1024, false);
        let (twice_copies, _) = construction_cost(2048, false);
        assert!(twice_copies > 3 * copies, "{copies} {twice_copies}");
    }
}
