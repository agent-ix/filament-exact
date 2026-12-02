// SPDX-License-Identifier: AGPL-3.0-or-later
//! Preserve semantic scalar stops separately from original caller funding.

use crate::outcome::Stop;
use crate::{Incomplete, Outcome, ValueFundingError};
use ix_trace_rs::implements;

pub(crate) enum Failure<E> {
    Semantic(Stop),
    Funding(ValueFundingError<E>),
}

impl<E> From<Stop> for Failure<E> {
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn from(stop: Stop) -> Self {
        Self::Semantic(stop)
    }
}
impl<E> From<Incomplete> for Failure<E> {
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn from(stop: Incomplete) -> Self {
        Self::Semantic(stop.into())
    }
}
impl<E> From<ValueFundingError<E>> for Failure<E> {
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn from(error: ValueFundingError<E>) -> Self {
        Self::Funding(error)
    }
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub(crate) fn split<T, E>(
    result: Result<T, Failure<E>>,
) -> Result<Result<T, Stop>, ValueFundingError<E>> {
    match result {
        Ok(value) => Ok(Ok(value)),
        Err(Failure::Semantic(stop)) => Ok(Err(stop)),
        Err(Failure::Funding(error)) => Err(error),
    }
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub(crate) fn finish<T, E>(
    result: Result<T, Failure<E>>,
) -> Result<Outcome<T>, ValueFundingError<E>> {
    split(result).map(Outcome::from_stop)
}

/// Keep the semantic-only incomplete channel of native charge helpers.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
pub(crate) fn incomplete<T, E>(
    result: Result<T, Failure<E>>,
) -> Result<Result<T, Incomplete>, ValueFundingError<E>> {
    match split(result)? {
        Ok(value) => Ok(Ok(value)),
        Err(Stop::Incomplete(error)) => Ok(Err(error)),
        Err(_) => unreachable!("native charge returns only incomplete"),
    }
}
