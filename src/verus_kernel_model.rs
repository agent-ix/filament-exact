// SPDX-License-Identifier: AGPL-3.0-or-later
//! External kernel type specifications used by arithmetic proofs.
#![allow(unsafe_code)]

use vstd::prelude::*;

use crate::bounds::{LimitKind, Needed, PhysicalStop, SemanticStop, Stop, StorageClass};
use crate::cancel::{Cancel, CancelCause};
use crate::decimal::RoundingMode;
use crate::division::DivisionProfile;
use crate::identity_copy::IdentityCopyError;
use crate::ieee::{IeeeFlag, IeeeWidth};
use crate::integer::IntegerReserveError;
use crate::numeric::OrderingOperator;
use crate::outcome::{Outcome, Refusal, Undefined};
use crate::storage::StorageBudget;

verus! {

#[verifier::external_type_specification]
#[verifier::external_body]
pub struct ExUndefined(Undefined);

#[verifier::external_type_specification]
#[verifier::external_body]
pub struct ExRefusal(Refusal);

#[verifier::external_type_specification]
pub struct ExStop(Stop);

#[verifier::external_type_specification]
pub struct ExPhysicalStop(PhysicalStop);

#[verifier::external_type_specification]
pub struct ExLimitKind(LimitKind);

#[verifier::external_type_specification]
pub struct ExNeeded(Needed);

#[verifier::external_type_specification]
pub struct ExStorageClass(StorageClass);

#[verifier::external_type_specification]
#[verifier::external_body]
pub struct ExSemanticStop(SemanticStop);

#[verifier::external_type_specification]
pub struct ExCancelCause(CancelCause);

#[verifier::external_type_specification]
#[verifier::external_body]
pub struct ExCancel(Cancel);

/// The shared state and deadline view retained by a cancellation handle.
pub uninterp spec fn cancel_identity(cancel: &Cancel) -> int;

pub assume_specification[ <Cancel as Clone>::clone ](cancel: &Cancel) -> (cloned: Cancel)
    ensures cancel_identity(&cloned) == cancel_identity(cancel),
;

// A concurrent cancellation observation has no fixed result. The value
// operation itself selects and propagates the observed cause.
pub assume_specification[ Cancel::poll ](cancel: &Cancel) -> bool;
pub assume_specification[ Cancel::cause ](cancel: &Cancel) -> Option<CancelCause>;

#[verifier::external_type_specification]
#[verifier::external_body]
pub struct ExStorageBudget(StorageBudget);

/// The shared budget owner retained by a clone of its handle.
pub uninterp spec fn storage_identity(budget: &StorageBudget) -> int;

pub assume_specification[ <StorageBudget as Clone>::clone ](budget: &StorageBudget)
    -> (cloned: StorageBudget)
    ensures storage_identity(&cloned) == storage_identity(budget),
;

#[verifier::external_type_specification]
#[verifier::reject_recursive_types(E)]
pub struct ExIdentityCopyError<E>(IdentityCopyError<E>);

#[verifier::external_type_specification]
pub struct ExIntegerReserveError(IntegerReserveError);

#[verifier::external_type_specification]
#[verifier::external_body]
pub struct ExBigInt(num_bigint::BigInt);

#[verifier::external_type_specification]
pub struct ExBigIntSign(num_bigint::Sign);

#[verifier::external_type_specification]
#[verifier::external_body]
#[verifier::reject_recursive_types(T)]
pub struct ExIntegerImage<T>(once_cell::race::OnceBox<T>);

pub assume_specification<T>[ once_cell::race::OnceBox::<T>::new ]() -> once_cell::race::OnceBox<T>;

// A shared cache lookup observes its current state. Proofs may not assume
// that a representation is uncached or that two observations are equal.
pub assume_specification<T>[ once_cell::race::OnceBox::<T>::get ](
    cache: &once_cell::race::OnceBox<T>,
) -> Option<&T>;

pub assume_specification[ num_bigint::BigInt::bits ](value: &num_bigint::BigInt) -> u64;

/// Stable element size for the exact Rust type on this target.
pub open spec fn element_bytes<T>() -> usize {
    vstd::layout::size_of_as_usize::<T>()
}

/// `Vec::capacity` observes the allocation, which is outside the element view.
pub uninterp spec fn vec_capacity<T, A: core::alloc::Allocator>(value: &alloc::vec::Vec<T, A>) -> usize;

pub assume_specification<T, A: core::alloc::Allocator>[ alloc::vec::Vec::<T, A>::capacity ](
    value: &alloc::vec::Vec<T, A>,
) -> (capacity: usize)
    ensures capacity == vec_capacity(value), value@.len() <= capacity,
;

#[verifier::external_type_specification]
#[verifier::reject_recursive_types(T)]
pub struct ExOutcome<T>(Outcome<T>);

#[verifier::external_type_specification]
#[verifier::external_body]
pub struct ExFieldValue(crate::value::FieldValue);

#[verifier::external_type_specification]
pub struct ExOrderingOperator(OrderingOperator);

/// Specification of `OrderingOperator::holds`.
pub open spec fn ordering_holds(operator: OrderingOperator, ordering: core::cmp::Ordering) -> bool {
    match operator {
        OrderingOperator::Less => ordering == core::cmp::Ordering::Less,
        OrderingOperator::LessOrEqual => ordering != core::cmp::Ordering::Greater,
        OrderingOperator::Greater => ordering == core::cmp::Ordering::Greater,
        OrderingOperator::GreaterOrEqual => ordering != core::cmp::Ordering::Less,
    }
}

#[verifier::external_type_specification]
pub struct ExDivisionProfile(DivisionProfile);

/// The derived equality of `DivisionProfile` is equality of the variants.
pub assume_specification[ <DivisionProfile as PartialEq>::eq ](a: &DivisionProfile, b: &DivisionProfile) -> (r: bool)
    ensures
        r == (*a == *b),
;

#[verifier::external_type_specification]
pub struct ExRoundingMode(RoundingMode);

/// The derived equality of `RoundingMode` is equality of the variants.
pub assume_specification[ <RoundingMode as PartialEq>::eq ](a: &RoundingMode, b: &RoundingMode) -> (r: bool)
    ensures
        r == (*a == *b),
;

#[verifier::external_type_specification]
pub struct ExIeeeWidth(IeeeWidth);

#[verifier::external_type_specification]
pub struct ExIeeeFlag(IeeeFlag);

} // verus!
