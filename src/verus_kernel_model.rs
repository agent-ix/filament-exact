// SPDX-License-Identifier: AGPL-3.0-or-later
//! External kernel type specifications used by arithmetic proofs.
#![allow(unsafe_code)]

use vstd::prelude::*;

use crate::decimal::RoundingMode;
use crate::division::DivisionProfile;
use crate::ieee::{IeeeFlag, IeeeWidth};
use crate::numeric::OrderingOperator;
use crate::outcome::{Outcome, Refusal, Undefined};

verus! {

#[verifier::external_type_specification]
#[verifier::external_body]
pub struct ExUndefined(Undefined);

#[verifier::external_type_specification]
#[verifier::external_body]
pub struct ExRefusal(Refusal);

#[verifier::external_type_specification]
#[verifier::reject_recursive_types(T)]
pub struct ExOutcome<T>(Outcome<T>);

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
