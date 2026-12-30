// SPDX-License-Identifier: AGPL-3.0-or-later
//! Compatibility error type for removed internal reservation adapters.

/// A legacy reservation adapter refused a request.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ReservationDenied;
