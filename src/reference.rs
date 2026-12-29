// SPDX-License-Identifier: AGPL-3.0-or-later
//! Terminal `Reference<T>` values.
//!
//! A reference is terminal: its identity is the triple of `EffectiveId` (the
//! object type), `UniverseId` and `ObjectId`, and equality never inspects
//! referenced state. `EffectiveId` and `UniverseId` carry structural
//! identities from the caller; `ObjectId` carries its authored UTF-8 bytes.
//! Checking a reference against a declaration
//! registry is not a kernel concern; a caller does it.

use crate::identity::{EffectiveId, ObjectId, UniverseId};
use ix_trace_rs::implements;

/// A `Reference<T>` value: its identity triple. Cloning preserves its
/// structural universe and type ids and its authored object identity.
#[derive(Debug, Eq)]
pub struct ObjectReference {
    universe: UniverseId,
    object_type: EffectiveId,
    object: ObjectId,
}

impl ObjectReference {
    /// Copy the original reference triple through the caller's work and
    /// storage policy. Structural NodeKey payload remains shared.

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-6")]
    pub(crate) fn copy_with_traversal<E>(
        &self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Self, crate::OperationError<E>> {
        traversal.poll()?;
        Ok(Self {
            universe: self.universe.copy_with_traversal(traversal)?,
            object_type: self.object_type.clone(),
            object: self.object.copy_with_traversal(traversal)?,
        })
    }

    #[implements("FR-418-AC-1", "FR-418-AC-2", "FR-418-AC-6")]
    pub(crate) fn compare_with_traversal<E>(
        &self,
        other: &Self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<core::cmp::Ordering, crate::OperationError<E>> {
        let order = self
            .universe
            .compare_with_traversal(&other.universe, traversal)?;
        if order.is_ne() {
            return Ok(order);
        }
        let order = self
            .object_type
            .compare_with_traversal(&other.object_type, traversal)?;
        if order.is_ne() {
            return Ok(order);
        }
        self.object.compare_with_traversal(&other.object, traversal)
    }
}

impl ObjectReference {
    /// The reference `(universe, object_type, object)` supplied by a bound
    /// model snapshot.
    pub(crate) fn new(universe: UniverseId, object_type: EffectiveId, object: ObjectId) -> Self {
        Self {
            universe,
            object_type,
            object,
        }
    }

    /// Carry the three already admitted identity components.
    pub fn construct(
        universe: UniverseId,
        object_type: EffectiveId,
        object: ObjectId,
        bounds: &crate::Bounds,
        _storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        bounds.poll()?;
        Ok(Self::new(universe, object_type, object))
    }

    /// The universe identity.
    pub fn universe(&self) -> &UniverseId {
        &self.universe
    }

    /// The object-type effective identity.
    pub fn object_type(&self) -> &EffectiveId {
        &self.object_type
    }

    /// The object identity.
    pub fn object(&self) -> &ObjectId {
        &self.object
    }

    #[implements("FR-379-AC-8")]
    pub(crate) fn retained_bytes(&self) -> usize {
        self.universe
            .retained_bytes()
            .saturating_add(self.object_type.retained_bytes())
            .saturating_add(self.object.retained_bytes())
    }
}

impl Clone for ObjectReference {
    #[implements("FR-418-AC-6")]
    fn clone(&self) -> Self {
        Self {
            universe: self.universe.clone(),
            object_type: self.object_type.clone(),
            object: self.object.clone(),
        }
    }
}

impl Ord for ObjectReference {
    #[implements("FR-418-AC-1")]
    fn cmp(&self, other: &Self) -> core::cmp::Ordering {
        self.universe
            .cmp(&other.universe)
            .then_with(|| self.object_type.cmp(&other.object_type))
            .then_with(|| self.object.cmp(&other.object))
    }
}
impl PartialOrd for ObjectReference {
    #[implements("FR-418-AC-1")]
    fn partial_cmp(&self, other: &Self) -> Option<core::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl PartialEq for ObjectReference {
    #[implements("FR-418-AC-1")]
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl core::hash::Hash for ObjectReference {
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        core::hash::Hash::hash(&self.universe, state);
        core::hash::Hash::hash(&self.object_type, state);
        core::hash::Hash::hash(&self.object, state);
    }
}

#[cfg(test)]
mod tests {

    use super::*;

    /// two references built from the same triple are equal; changing
    /// any one component of the triple makes them distinct (equality never
    /// inspects referenced state -- only the triple).
    #[test]
    fn reference_equality_follows_the_identity_triple() {
        let universe = UniverseId::fixture(1);
        let object_type = EffectiveId::fixture(2);
        let object = ObjectId::new("o1").unwrap();
        let a = ObjectReference::new(universe.clone(), object_type.clone(), object.clone());
        let b = ObjectReference::new(universe.clone(), object_type.clone(), object);
        let c = ObjectReference::new(universe, object_type, ObjectId::new("o2").unwrap());
        assert_eq!(a, b);
        assert_ne!(a, c);
    }
}
