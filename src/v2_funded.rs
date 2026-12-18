// SPDX-License-Identifier: AGPL-3.0-or-later
//! Failure of a cursor operation that also runs the caller's native funding.

use core::convert::Infallible;

/// Why a cursor-routed operation with caller funding stopped before a value.
///
/// `Accounting` carries the operation's own cursor failure (`X`) unchanged:
/// denial, cancellation, semantic stop or physical failure. `Funding` carries
/// the caller's original refusal `E` exactly as returned by the funding
/// callback; it is never converted into an accounting denial.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum V2Funded<E, X> {
    /// The shared accounting cursor or the operation itself stopped.
    Accounting(X),
    /// The caller's funding callback refused a native request.
    Funding(E),
}

impl<X> V2Funded<Infallible, X> {
    /// The accounting failure of an operation whose funding cannot refuse.
    pub(crate) fn into_accounting(self) -> X {
        match self {
            Self::Accounting(error) => error,
            Self::Funding(never) => match never {},
        }
    }
}
