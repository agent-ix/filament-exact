// SPDX-License-Identifier: AGPL-3.0-or-later
//! Admission for explicitly owned buffers.
use ix_trace_rs::implements;
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

use crate::StorageLease;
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
}

/// An internal buffer builder with no byte owner.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Unlimited;

impl Reservation for Unlimited {
    fn reserve(&mut self, _bytes: usize) -> Result<(), ReservationDenied> {
        Ok(())
    }
}
