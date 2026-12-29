// SPDX-License-Identifier: AGPL-3.0-or-later
//! A caller's say over the heap an exact-integer operation requests (FR-396).

use ix_trace_rs::implements;
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

use crate::StorageLease;
use crate::ValueRetention;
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

    /// Admit mechanical limb work before an arithmetic step. Storage-only
    /// policies retain their existing behavior; funded value operations also
    /// implement this hook to use their original work and cancellation scope.
    fn poll(&mut self) -> Result<(), ReservationDenied> {
        Ok(())
    }

    /// Admit the actual newly initialized base-2^32 numeric length, including
    /// high-zero temporary limbs. This is distinct from physical capacity.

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

    fn initialize_integer(
        &mut self,
        previous_limbs32: usize,
        initialized_limbs32: usize,
    ) -> Result<(), ReservationDenied> {
        (**self).initialize_integer(previous_limbs32, initialized_limbs32)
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

/// The reservation that admits every request: the unmetered operations are the
/// reserved ones run with it.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Unlimited;

impl Reservation for Unlimited {
    fn reserve(&mut self, _bytes: usize) -> Result<(), ReservationDenied> {
        Ok(())
    }
}

/// A reservation for a bounded operation. Failed polls and byte admissions
/// retain their cause until the primitive returns.
pub(crate) struct BoundedReservation<'a> {
    bounds: &'a crate::Bounds,
    storage: &'a crate::StorageBudget,
    failure: Option<crate::Stop>,
    // For buffers that do not yet carry a lease, hold admission until the
    // operation returns.
    temporary: Option<StorageLease>,
}

impl<'a> BoundedReservation<'a> {
    pub(crate) fn new(bounds: &'a crate::Bounds, storage: &'a crate::StorageBudget) -> Self {
        Self {
            bounds,
            storage,
            failure: None,
            temporary: None,
        }
    }

    pub(crate) fn finish<T>(
        &mut self,
        result: Result<T, crate::IntegerReserveError>,
    ) -> Result<T, crate::Stop> {
        match result {
            Ok(value) => Ok(value),
            Err(crate::IntegerReserveError::Cancelled(cause)) => {
                Err(crate::Stop::Cancelled { cause })
            }
            Err(crate::IntegerReserveError::Denied) => Err(self
                .failure
                .take()
                .expect("a bounded reservation preserves the first denial")),
            Err(crate::IntegerReserveError::Allocation { requested }) => Err(
                crate::Stop::Physical(if core::alloc::Layout::array::<u8>(requested).is_err() {
                    crate::PhysicalStop::Capacity {
                        requested: crate::Needed::from_size(requested as u128),
                    }
                } else {
                    crate::PhysicalStop::Allocation {
                        requested_bytes: requested,
                    }
                }),
            ),
        }
    }

    pub(crate) fn finish_rational(
        &mut self,
        result: Result<crate::Rational, crate::RationalReserveError>,
    ) -> Result<crate::Rational, crate::Stop> {
        match result {
            Ok(value) => Ok(value),
            Err(crate::RationalReserveError::Reserve(error)) => self.finish(Err(error)),
            Err(crate::RationalReserveError::ZeroDenominator(_)) => Err(crate::Stop::Semantic(
                crate::SemanticStop::Undefined(crate::Undefined::DivisionByZero),
            )),
        }
    }

    /// Transfer a block admitted through the temporary owner to returned storage.
    pub(crate) fn transfer_output(&mut self, bytes: usize) -> Result<StorageLease, crate::Stop> {
        let bytes = u64::try_from(bytes).map_err(|_| {
            crate::Stop::Physical(crate::PhysicalStop::Capacity {
                requested: crate::Needed::Unrepresentable,
            })
        })?;
        self.temporary
            .as_mut()
            .and_then(|lease| lease.split(bytes))
            .ok_or(crate::Stop::Physical(crate::PhysicalStop::Capacity {
                requested: crate::Needed::Exact(bytes),
            }))
    }

    fn retain_error<T>(&mut self, result: Result<T, crate::Stop>) -> Result<T, ReservationDenied> {
        result.map_err(|error| {
            self.failure = Some(error);
            ReservationDenied
        })
    }
}

impl Reservation for BoundedReservation<'_> {
    fn reserve(&mut self, bytes: usize) -> Result<(), ReservationDenied> {
        self.poll()?;
        let additional = u64::try_from(bytes).map_err(|_| ReservationDenied)?;
        let result = if let Some(lease) = &mut self.temporary {
            match lease.bytes().checked_add(additional) {
                Some(total) => lease.resize(total),
                None => Err(crate::Stop::Physical(crate::PhysicalStop::Capacity {
                    requested: crate::Needed::Unrepresentable,
                })),
            }
        } else {
            self.storage.reserve(additional).map(|lease| {
                self.temporary = Some(lease);
            })
        };
        self.retain_error(result)?;
        Ok(())
    }

    fn reserve_block(&mut self, bytes: usize) -> Result<Option<StorageLease>, ReservationDenied> {
        self.poll()?;
        let requested = u64::try_from(bytes).map_err(|_| {
            self.failure = Some(crate::Stop::Physical(crate::PhysicalStop::Capacity {
                requested: crate::Needed::Unrepresentable,
            }));
            ReservationDenied
        })?;
        self.retain_error(self.storage.reserve(requested)).map(Some)
    }

    #[implements("FR-421-AC-1", "FR-421-AC-2")]
    fn poll(&mut self) -> Result<(), ReservationDenied> {
        self.retain_error(self.bounds.poll())
    }
}

impl crate::IntegerDecimalBudget for BoundedReservation<'_> {}
