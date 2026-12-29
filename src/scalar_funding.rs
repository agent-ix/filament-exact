// SPDX-License-Identifier: AGPL-3.0-or-later
//! Preserve semantic scalar stops separately from original caller funding.

use crate::outcome::Stop;
use crate::{IdentityCopyError, Needed, OperationError, Outcome, PhysicalStop};
use core::convert::Infallible;
use ix_trace_rs::implements;

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_verify)]
#[cfg_attr(verus_keep_ghost, verifier::reject_recursive_types(E))]
pub(crate) enum Failure<E> {
    Semantic(Stop),
    Funding(OperationError<E>),
}

impl<E> From<Stop> for Failure<E> {
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn from(stop: Stop) -> Self {
        Self::Semantic(stop)
    }
}
impl<E> From<OperationError<E>> for Failure<E> {
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn from(error: OperationError<E>) -> Self {
        Self::Funding(error)
    }
}

#[cfg(verus_keep_ghost)]
verus! {

pub(crate) open spec fn funding_stop_projection<E>(error: OperationError<E>) -> Result<Stop, E> {
    match error {
        IdentityCopyError::Policy(refusal) => Err(refusal),
        IdentityCopyError::Cancelled(cause) => Ok(Stop::Cancelled { cause }),
        IdentityCopyError::Storage(cause) => Ok(Stop::Physical(cause)),
        IdentityCopyError::Allocation { requested } => Ok(Stop::Physical(PhysicalStop::Allocation {
            requested_bytes: requested,
        })),
        IdentityCopyError::Capacity { requested } => Ok(Stop::Physical(PhysicalStop::Capacity {
            requested: Needed::from_size_projection(requested as u128),
        })),
    }
}

/// Project a scalar decision while preserving its original failure category and data.
pub(crate) open spec fn split_projection<T, E>(
    result: Result<T, Failure<E>>,
) -> Result<Result<T, Stop>, OperationError<E>> {
    match result {
        Ok(value) => Ok(Ok(value)),
        Err(Failure::Semantic(stop)) => Ok(Err(stop)),
        Err(Failure::Funding(error)) => match funding_stop_projection(error) {
            Ok(stop) => Ok(Err(stop)),
            Err(refusal) => Err(IdentityCopyError::Policy(refusal)),
        },
    }
}

pub(crate) open spec fn finish_projection<T, E>(
    result: Result<T, Failure<E>>,
) -> Result<Outcome<T>, OperationError<E>> {
    match split_projection(result) {
        Ok(result) => Ok(Outcome::from_stop_projection(result)),
        Err(error) => Err(error),
    }
}

} // verus!

/// Project a mechanical failure while retaining a caller-policy refusal separately.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures result == funding_stop_projection(error)))]
pub(crate) fn funding_stop<E>(error: OperationError<E>) -> Result<Stop, E> {
    match error {
        IdentityCopyError::Policy(refusal) => Err(refusal),
        IdentityCopyError::Cancelled(cause) => Ok(Stop::Cancelled { cause }),
        IdentityCopyError::Storage(cause) => Ok(Stop::Physical(cause)),
        IdentityCopyError::Allocation { requested } => {
            Ok(Stop::Physical(PhysicalStop::Allocation {
                requested_bytes: requested,
            }))
        }
        IdentityCopyError::Capacity { requested } => Ok(Stop::Physical(PhysicalStop::Capacity {
            requested: Needed::from_size(requested as u128),
        })),
    }
}

/// Publish a bounded outcome after running under the caller's funding.
#[cfg_attr(verus_keep_ghost, verus_spec(output => ensures
    match result {
        Ok(outcome) => output == outcome,
        Err(error) => output matches Outcome::Stopped(stop) ==> funding_stop_projection(error) == Ok(stop),
    },
    result is Err ==> output is Stopped,
))]
pub(crate) fn finish_bounded_outcome<T>(
    result: Result<Outcome<T>, OperationError<Infallible>>,
) -> Outcome<T> {
    match result {
        Ok(outcome) => outcome,
        Err(error) => match funding_stop(error) {
            Ok(stop) => Outcome::Stopped(stop),
            Err(never) => crate::identity_copy::eliminate_infallible(never),
        },
    }
}

/// Publish a bounded result, retaining the original stop and its data.
#[cfg_attr(verus_keep_ghost, verus_spec(output => ensures
    match result {
        Ok(outcome) => output == outcome,
        Err(error) => output matches Err(stop) ==> funding_stop_projection(error) == Ok(stop),
    },
    result is Err ==> output is Err,
))]
pub(crate) fn finish_bounded_result<T>(
    result: Result<Result<T, Stop>, OperationError<Infallible>>,
) -> Result<T, Stop> {
    match result {
        Ok(outcome) => outcome,
        Err(error) => match funding_stop(error) {
            Ok(stop) => Err(stop),
            Err(never) => crate::identity_copy::eliminate_infallible(never),
        },
    }
}

/// Keep a mechanical funding failure as such until the scalar outcome boundary.
#[cfg_attr(verus_keep_ghost, verus_spec(output => ensures
    output == match result {
        Ok(value) => Ok(value),
        Err(error) => Err(Failure::Funding(error)),
    },
))]
pub(crate) fn preserve_funding<T, E>(
    result: Result<T, OperationError<E>>,
) -> Result<T, Failure<E>> {
    match result {
        Ok(value) => Ok(value),
        Err(error) => Err(Failure::Funding(error)),
    }
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
#[cfg_attr(verus_keep_ghost, verus_spec(output => ensures output == split_projection(result)))]
pub(crate) fn split<T, E>(
    result: Result<T, Failure<E>>,
) -> Result<Result<T, Stop>, OperationError<E>> {
    match result {
        Ok(value) => Ok(Ok(value)),
        Err(Failure::Semantic(stop)) => Ok(Err(stop)),
        Err(Failure::Funding(error)) => match funding_stop(error) {
            Ok(stop) => Ok(Err(stop)),
            Err(refusal) => Err(IdentityCopyError::Policy(refusal)),
        },
    }
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
#[cfg_attr(verus_keep_ghost, verus_spec(output => ensures output == finish_projection(result)))]
pub(crate) fn finish<T, E>(result: Result<T, Failure<E>>) -> Result<Outcome<T>, OperationError<E>> {
    Ok(Outcome::from_stop(split(result)?))
}

/// Return the typed Stop from a bounded operation.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub(crate) fn stopped<T, E>(
    result: Result<T, Failure<E>>,
) -> Result<Result<T, Stop>, OperationError<E>> {
    split(result)
}
