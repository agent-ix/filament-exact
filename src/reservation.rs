// SPDX-License-Identifier: AGPL-3.0-or-later
//! Admission for explicitly owned buffers.
use ix_trace_rs::implements;
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

use crate::StorageLease;
use crate::ValueRetention;
/// Admission at a retained-buffer owner.
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) trait Reservation {
    /// Admit or refuse `bytes` of heap.
    ///
    /// # Errors
    ///
    /// [`ReservationDenied`] to refuse. The operation allocates nothing for the
    /// refused request, releases what it holds and returns the denial.
    fn reserve(&mut self, bytes: usize) -> Result<(), ReservationDenied>;

    /// Admit a block with an optional lease that follows its ownership.
    /// The returned lease is dropped when the block is freed or moved into
    /// a retained value. A reservation without live accounting has no lease.
    fn reserve_block(&mut self, bytes: usize) -> Result<Option<StorageLease>, ReservationDenied> {
        self.reserve(bytes)?;
        Ok(None)
    }

    /// Observe cancellation during a long copy.
    fn poll(&mut self) -> Result<(), ReservationDenied> {
        Ok(())
    }

    /// Admit newly initialized nonnumeric buffer bytes as temporary workspace
    /// or kept result storage. This logical length notification is distinct
    /// from physical capacity permission. Reallocation does not initialize the
    /// old prefix again, and moving an owned payload does not copy it.
    ///
    /// Storage-only policies retain their behavior: the default permits
    /// without a counter, debit or cancellation poll.
    #[implements("FR-418-AC-13")]
    fn initialize_payload(
        &mut self,
        _retention: ValueRetention,
        _initialized_bytes: usize,
    ) -> Result<(), ReservationDenied> {
        Ok(())
    }
}

/// A [`Reservation`] refused a request.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub struct ReservationDenied;

impl<R: Reservation + ?Sized> Reservation for &mut R {
    fn reserve(&mut self, bytes: usize) -> Result<(), ReservationDenied> {
        (**self).reserve(bytes)
    }
    fn reserve_block(&mut self, bytes: usize) -> Result<Option<StorageLease>, ReservationDenied> {
        (**self).reserve_block(bytes)
    }
    fn poll(&mut self) -> Result<(), ReservationDenied> {
        (**self).poll()
    }

    #[implements("FR-418-AC-13")]
    fn initialize_payload(
        &mut self,
        retention: ValueRetention,
        initialized_bytes: usize,
    ) -> Result<(), ReservationDenied> {
        (**self).initialize_payload(retention, initialized_bytes)
    }
}

/// An internal buffer builder with no byte owner.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Unlimited;

impl Reservation for Unlimited {
    fn reserve(&mut self, _bytes: usize) -> Result<(), ReservationDenied> {
        Ok(())
    }
}
