// SPDX-License-Identifier: AGPL-3.0-or-later
//! Preserve semantic scalar stops separately from original caller funding.

use crate::outcome::Stop;
use crate::{IdentityCopyError, Needed, OperationError, Outcome, PhysicalStop};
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

/// Project a scalar decision while preserving its original failure category and data.
pub(crate) open spec fn split_projection<T, E>(
    result: Result<T, Failure<E>>,
) -> Result<Result<T, Stop>, OperationError<E>> {
    match result {
        Ok(value) => Ok(Ok(value)),
        Err(Failure::Semantic(stop)) => Ok(Err(stop)),
        Err(Failure::Funding(IdentityCopyError::Cancelled(cause))) => Ok(Err(Stop::Cancelled { cause })),
        Err(Failure::Funding(IdentityCopyError::Storage(cause))) => Ok(Err(Stop::Physical(cause))),
        Err(Failure::Funding(IdentityCopyError::Allocation { requested })) => {
            Ok(Err(Stop::Physical(PhysicalStop::Allocation { requested_bytes: requested })))
        }
        Err(Failure::Funding(IdentityCopyError::Capacity { requested })) => {
            Ok(Err(Stop::Physical(PhysicalStop::Capacity {
                requested: Needed::from_size_projection(requested as u128),
            })))
        }
        Err(Failure::Funding(error @ IdentityCopyError::Policy(_))) => Err(error),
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
        Err(Failure::Funding(IdentityCopyError::Cancelled(cause))) => {
            Ok(Err(Stop::Cancelled { cause }))
        }
        Err(Failure::Funding(IdentityCopyError::Storage(cause))) => Ok(Err(Stop::Physical(cause))),
        Err(Failure::Funding(IdentityCopyError::Allocation { requested })) => {
            Ok(Err(Stop::Physical(PhysicalStop::Allocation {
                requested_bytes: requested,
            })))
        }
        Err(Failure::Funding(IdentityCopyError::Capacity { requested })) => {
            Ok(Err(Stop::Physical(PhysicalStop::Capacity {
                requested: Needed::from_size(requested as u128),
            })))
        }
        Err(Failure::Funding(error @ IdentityCopyError::Policy(_))) => Err(error),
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
