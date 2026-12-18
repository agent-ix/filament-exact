// SPDX-License-Identifier: AGPL-3.0-or-later
//! A caller's say over the heap an exact-integer operation requests (FR-396).

use ix_trace_rs::implements;

use crate::{ValueFundingRequest, ValueRetention};
/// A caller's decision on heap growth, asked before each request.
///
/// A reserved integer operation calls [`Reservation::reserve`] once for every
/// limb block it is about to request from the allocator, with the full size of
/// that block in bytes (the new capacity times the limb size), and requests the
/// block only if the call returns `Ok`. The bytes asked are therefore the bytes
/// requested from the allocator, in the order the requests happen. Nothing is
/// credited back when a block is released, so the sum of the bytes asked is an
/// upper bound on the operation's peak heap.
///
/// The shape is identical to `quire-canonical`'s `Reservation`, so one caller
/// meter implements both without this leaf depending on that crate.
pub trait Reservation {
    /// Admit or refuse `bytes` of heap.
    ///
    /// # Errors
    ///
    /// [`ReservationDenied`] to refuse. The operation allocates nothing for the
    /// refused request, releases what it holds and returns the denial.
    fn reserve(&mut self, bytes: usize) -> Result<(), ReservationDenied>;

    /// Admit mechanical limb work before an arithmetic step. Storage-only
    /// policies retain their existing behavior; funded value operations also
    /// implement this hook to use their original work and cancellation scope.
    fn mechanical_work(&mut self, _units: u64) -> Result<(), ReservationDenied> {
        Ok(())
    }

    /// Admit the actual newly initialized base-2^32 numeric length, including
    /// high-zero temporary limbs. This is distinct from physical capacity.
    #[implements("FR-418-AC-11")]
    fn initialize_integer(
        &mut self,
        _previous_limbs32: usize,
        _initialized_limbs32: usize,
    ) -> Result<(), ReservationDenied> {
        Ok(())
    }

    /// Admit newly initialized nonnumeric buffer bytes as temporary workspace
    /// or kept result storage. This logical length notification is distinct
    /// from physical capacity permission. Reallocation does not initialize the
    /// old prefix again, and moving an owned payload does not copy it.
    ///
    /// Storage-only policies retain their behavior: the default permits
    /// without a counter, debit or cancellation poll.
    #[implements("FR-418-AC-11", "FR-418-AC-13")]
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
pub struct ReservationDenied;

impl<R: Reservation + ?Sized> Reservation for &mut R {
    fn reserve(&mut self, bytes: usize) -> Result<(), ReservationDenied> {
        (**self).reserve(bytes)
    }
    fn mechanical_work(&mut self, units: u64) -> Result<(), ReservationDenied> {
        (**self).mechanical_work(units)
    }
    #[implements("FR-418-AC-11")]
    fn initialize_integer(
        &mut self,
        previous_limbs32: usize,
        initialized_limbs32: usize,
    ) -> Result<(), ReservationDenied> {
        (**self).initialize_integer(previous_limbs32, initialized_limbs32)
    }
    #[implements("FR-418-AC-11", "FR-418-AC-13")]
    fn initialize_payload(
        &mut self,
        retention: ValueRetention,
        initialized_bytes: usize,
    ) -> Result<(), ReservationDenied> {
        (**self).initialize_payload(retention, initialized_bytes)
    }
}

/// The reservation that admits every request: the unmetered operations are the
/// reserved ones run with it.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Unlimited;

impl Reservation for Unlimited {
    fn reserve(&mut self, _bytes: usize) -> Result<(), ReservationDenied> {
        Ok(())
    }
}

/// Show one native funding request to `reservation`, as the matching
/// reservation hook.
pub(crate) fn forward_funding_request(
    reservation: &mut (impl Reservation + ?Sized),
    request: ValueFundingRequest,
) -> Result<(), ReservationDenied> {
    match request {
        ValueFundingRequest::Reserve { bytes } => reservation.reserve(bytes),
        ValueFundingRequest::Work { units } => reservation.mechanical_work(units),
        ValueFundingRequest::InitializeInteger {
            previous_limbs32,
            initialized_limbs32,
        } => reservation.initialize_integer(previous_limbs32, initialized_limbs32),
        ValueFundingRequest::InitializePayload {
            retention,
            initialized_bytes,
        } => reservation.initialize_payload(retention, initialized_bytes),
    }
}
