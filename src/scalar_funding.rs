// SPDX-License-Identifier: AGPL-3.0-or-later
//! Preserve semantic scalar stops separately from original caller funding.

use crate::outcome::Stop;
use crate::{Incomplete, Outcome, ValueFundingError};

pub(crate) enum Failure<E> {
    Semantic(Stop),
    Funding(ValueFundingError<E>),
}

impl<E> From<Stop> for Failure<E> {
    fn from(stop: Stop) -> Self {
        Self::Semantic(stop)
    }
}
impl<E> From<Incomplete> for Failure<E> {
    fn from(stop: Incomplete) -> Self {
        Self::Semantic(stop.into())
    }
}
impl<E> From<ValueFundingError<E>> for Failure<E> {
    fn from(error: ValueFundingError<E>) -> Self {
        Self::Funding(error)
    }
}

pub(crate) fn finish<T, E>(
    result: Result<T, Failure<E>>,
) -> Result<Outcome<T>, ValueFundingError<E>> {
    match result {
        Ok(value) => Ok(Outcome::Completed(value)),
        Err(Failure::Semantic(stop)) => Ok(Outcome::from_stop(Err(stop))),
        Err(Failure::Funding(error)) => Err(error),
    }
}
