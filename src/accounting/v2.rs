// SPDX-License-Identifier: AGPL-3.0-or-later
//! Internal successor-policy admission primitives.
//!
//! This module is crate-visible only. It deliberately has no wire encoding;
//! the published v1 `Meter` remains the only public accounting interface.
//!
//! The v2 boundary is staged before its route consumers. Its intentionally
//! unused members are part of the coordinator-reviewed interface proposal.
#![allow(dead_code)]
#![allow(missing_docs)]

use super::{LimitKind, ScalarLimits};
use crate::cancel::Cancel;
use crate::location::Location;
use alloc::sync::Arc;
use alloc::vec::Vec;

/// Stable policy identity for the successor logical schedule.
pub const POLICY_ID: &str = "filament.value.accounting/v2";

/// Bounded phase names in the accepted bulk schedule.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum BulkPhase {
    MultiplyInitialization,
    MultiplyCrossProduct,
    MultiplyFinish,
    RationalGcd,
    TextNormalize,
}

/// Closed internal event vocabulary. Route-specific events retain the
/// caller-owned opaque counter identity rather than adding kernel vocabulary.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum EventKind {
    Span,
    StructuralVisit,
    BulkCapacity,
    BulkCompute(BulkPhase),
    ScalarSize,
    ResultRetention,
    ProjectionRetention,
    RouteIncrement { counter: RouteCounterId },
}

/// Opaque route counter identity supplied by the owning route.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct RouteCounterId(pub u32);

/// The logical slot whose grant is pending. Engine work uses a route ordinal;
/// value operations use a checked source location.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum PendingLocus {
    Location(Location),
    Route { route: u32, ordinal: u64 },
    Settlement,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct PendingEvent {
    pub kind: EventKind,
    pub ordinal: u64,
    pub locus: PendingLocus,
}

/// A high-water scalar S request. Cumulative W/R/P are separate fields.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SizeIncrement {
    pub kind: LimitKind,
    pub amount: u64,
}

/// Caller-owned route counter increment and its configured cumulative limit.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RouteIncrement {
    pub counter: RouteCounterId,
    pub amount: u64,
    pub limit: u64,
}

/// One requested logical grant. The caller supplies the fixed descriptor for
/// the next pending event at this grant boundary.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GrantRequest {
    pub event: PendingEvent,
    pub next: PendingEvent,
    pub work: u64,
    pub results: u64,
    pub projection: u64,
    pub sizes: Vec<SizeIncrement>,
    pub routes: Vec<RouteIncrement>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RouteCounterValue {
    pub counter: RouteCounterId,
    pub consumed: u64,
}

/// Immutable paid prefix. Cloning it is allocation-free so physical errors
/// can always preserve the last committed snapshot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaidSnapshot {
    pub scalar: [u64; LimitKind::COUNT],
    routes: Arc<Vec<RouteCounterValue>>,
}

impl PaidSnapshot {
    pub fn consumed(&self, kind: LimitKind) -> u64 {
        self.scalar[kind.index()]
    }

    pub fn route(&self, id: RouteCounterId) -> u64 {
        self.routes
            .iter()
            .find(|value| value.counter == id)
            .map_or(0, |value| value.consumed)
    }
}

/// Which logical ledger denied the requested grant.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeniedCounter {
    Scalar(LimitKind),
    Route(RouteCounterId),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DenialRecord {
    pub policy: &'static str,
    pub event: PendingEvent,
    pub counter: DeniedCounter,
    pub limit: u64,
    pub consumed: u64,
    pub next: u64,
    pub paid: PaidSnapshot,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GrantRecord {
    pub policy: &'static str,
    pub event: PendingEvent,
    pub paid: PaidSnapshot,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AdmissionResult {
    Granted(GrantRecord),
    Denied(DenialRecord),
    Cancelled(CancellationRecord),
    Invalid(SequenceError),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SequenceError {
    PendingMismatch {
        expected: PendingEvent,
        provided: PendingEvent,
        paid: PaidSnapshot,
    },
    RouteEventMismatch {
        event: PendingEvent,
        paid: PaidSnapshot,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CancellationRecord {
    pub policy: &'static str,
    pub cause: crate::cancel::CancelCause,
    pub pending: PendingEvent,
    pub paid: PaidSnapshot,
}

/// Physical admission failure. Its snapshot is the exact paid prefix and no
/// requested counter has been committed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PhysicalAdmissionError {
    pub cause: PhysicalCause,
    pub pending: PendingEvent,
    pub paid: PaidSnapshot,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PhysicalCause {
    Allocation,
}

/// The internal v2 admission ledger. It is intentionally separate from exact
/// value operations and from the externally stable v1 `Meter`.
pub struct Admission {
    limits: ScalarLimits,
    paid: [u64; LimitKind::COUNT],
    routes: Arc<Vec<RouteCounterValue>>,
    pending: Option<PendingEvent>,
    cancel: Option<Cancel>,
}

impl Admission {
    pub fn new(limits: ScalarLimits, first: PendingEvent) -> Self {
        Self {
            limits,
            paid: [0; LimitKind::COUNT],
            routes: Arc::new(Vec::new()),
            pending: Some(first),
            cancel: None,
        }
    }

    pub fn with_cancel(mut self, cancel: Cancel) -> Self {
        self.cancel = Some(cancel);
        self
    }

    pub fn snapshot(&self) -> PaidSnapshot {
        PaidSnapshot {
            scalar: self.paid,
            routes: self.routes.clone(),
        }
    }

    pub fn pending(&self) -> Option<&PendingEvent> {
        self.pending.as_ref()
    }

    /// Atomically settle one logical grant. Precedence is cancellation,
    /// scalar S in v1 field order, caller route order, then cumulative W/R/P.
    pub fn grant(
        &mut self,
        request: GrantRequest,
    ) -> Result<AdmissionResult, PhysicalAdmissionError> {
        let pending = self
            .pending
            .clone()
            .unwrap_or_else(|| request.event.clone());
        let paid = self.snapshot();
        if pending != request.event {
            return Ok(AdmissionResult::Invalid(SequenceError::PendingMismatch {
                expected: pending,
                provided: request.event,
                paid,
            }));
        }
        if !request.routes.is_empty()
            && !matches!(request.event.kind, EventKind::RouteIncrement { counter } if request.routes.iter().any(|route| route.counter == counter))
        {
            return Ok(AdmissionResult::Invalid(
                SequenceError::RouteEventMismatch {
                    event: request.event,
                    paid,
                },
            ));
        }
        if let Some(cancel) = &self.cancel {
            if cancel.poll() {
                return Ok(AdmissionResult::Cancelled(CancellationRecord {
                    policy: POLICY_ID,
                    cause: cancel
                        .cause()
                        .unwrap_or(crate::cancel::CancelCause::Requested),
                    pending,
                    paid,
                }));
            }
        }

        let mut sizes = self.paid;
        for kind in LimitKind::ALL {
            if matches!(
                kind,
                LimitKind::WorkUnits
                    | LimitKind::ResultUnits
                    | LimitKind::ProjectionBytes
                    | LimitKind::LiveOccurrences
            ) {
                continue;
            }
            let amount = request
                .sizes
                .iter()
                .filter(|size| size.kind == kind)
                .map(|size| size.amount)
                .max()
                .unwrap_or(0);
            let next = sizes[kind.index()].max(amount);
            let limit = kind.limit(&self.limits);
            if next > limit {
                return Ok(AdmissionResult::Denied(DenialRecord {
                    policy: POLICY_ID,
                    event: request.event,
                    counter: DeniedCounter::Scalar(kind),
                    limit,
                    consumed: sizes[kind.index()],
                    next: amount,
                    paid,
                }));
            }
            sizes[kind.index()] = next;
        }

        let mut staged_routes = Vec::new();
        staged_routes
            .try_reserve(self.routes.len().saturating_add(request.routes.len()))
            .map_err(|_| PhysicalAdmissionError {
                cause: PhysicalCause::Allocation,
                pending: pending.clone(),
                paid: paid.clone(),
            })?;
        staged_routes.extend(self.routes.iter().cloned());
        for route in &request.routes {
            let current = staged_routes
                .iter()
                .find(|value| value.counter == route.counter)
                .map_or(0, |value| value.consumed);
            let Some(next) = current.checked_add(route.amount) else {
                return Ok(AdmissionResult::Denied(DenialRecord {
                    policy: POLICY_ID,
                    event: request.event,
                    counter: DeniedCounter::Route(route.counter),
                    limit: route.limit,
                    consumed: current,
                    next: route.amount,
                    paid,
                }));
            };
            if next > route.limit {
                return Ok(AdmissionResult::Denied(DenialRecord {
                    policy: POLICY_ID,
                    event: request.event,
                    counter: DeniedCounter::Route(route.counter),
                    limit: route.limit,
                    consumed: current,
                    next: route.amount,
                    paid,
                }));
            }
            if let Some(value) = staged_routes
                .iter_mut()
                .find(|value| value.counter == route.counter)
            {
                value.consumed = next;
            } else {
                staged_routes.push(RouteCounterValue {
                    counter: route.counter,
                    consumed: next,
                });
            }
        }

        let (work, results, projection) = (
            LimitKind::WorkUnits,
            LimitKind::ResultUnits,
            LimitKind::ProjectionBytes,
        );
        for (kind, amount) in [
            (work, request.work),
            (results, request.results),
            (projection, request.projection),
        ] {
            let Some(next) = self.paid[kind.index()].checked_add(amount) else {
                return Ok(AdmissionResult::Denied(DenialRecord {
                    policy: POLICY_ID,
                    event: request.event,
                    counter: DeniedCounter::Scalar(kind),
                    limit: kind.limit(&self.limits),
                    consumed: self.paid[kind.index()],
                    next: amount,
                    paid,
                }));
            };
            let limit = kind.limit(&self.limits);
            if next > limit {
                return Ok(AdmissionResult::Denied(DenialRecord {
                    policy: POLICY_ID,
                    event: request.event,
                    counter: DeniedCounter::Scalar(kind),
                    limit,
                    consumed: self.paid[kind.index()],
                    next: amount,
                    paid,
                }));
            }
            sizes[kind.index()] = next;
        }

        let staged_routes = Arc::new(staged_routes);
        self.paid = sizes;
        self.routes = staged_routes;
        self.pending = Some(request.next);
        Ok(AdmissionResult::Granted(GrantRecord {
            policy: POLICY_ID,
            event: request.event,
            paid: self.snapshot(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cancel::CancelCause;

    fn pending(ordinal: u64) -> PendingEvent {
        PendingEvent {
            kind: EventKind::Span,
            ordinal,
            locus: PendingLocus::Settlement,
        }
    }

    fn route_pending(counter: RouteCounterId, ordinal: u64) -> PendingEvent {
        PendingEvent {
            kind: EventKind::RouteIncrement { counter },
            ordinal,
            locus: PendingLocus::Route {
                route: counter.0,
                ordinal,
            },
        }
    }

    fn request(event: PendingEvent, next: PendingEvent, work: u64) -> GrantRequest {
        GrantRequest {
            event,
            next,
            work,
            results: 0,
            projection: 0,
            sizes: Vec::new(),
            routes: Vec::new(),
        }
    }

    fn limits(work_units: u64) -> ScalarLimits {
        ScalarLimits {
            integer_bits: u64::MAX,
            decimal_digits: u64::MAX,
            scale_expansion: u64::MAX,
            text_input_bytes: u64::MAX,
            text_scalars: u64::MAX,
            normalized_scalars: u64::MAX,
            unit_edges: u64::MAX,
            value_occurrences: u64::MAX,
            work_units,
            result_units: u64::MAX,
            projection_bytes: u64::MAX,
        }
    }

    #[test]
    fn denial_keeps_all_scalar_and_route_ledgers_atomic() {
        let initial = route_pending(RouteCounterId(17), 0);
        let mut admission = Admission::new(limits(2), initial.clone());
        let id = RouteCounterId(17);
        let mut first = request(initial.clone(), route_pending(id, 1), 1);
        first.routes.push(RouteIncrement {
            counter: id,
            amount: 1,
            limit: 1,
        });
        assert!(matches!(
            admission.grant(first).unwrap(),
            AdmissionResult::Granted(_)
        ));
        let before = admission.snapshot();

        let mut denied = request(route_pending(id, 1), route_pending(id, 2), 2);
        denied.routes.push(RouteIncrement {
            counter: id,
            amount: 1,
            limit: 1,
        });
        let AdmissionResult::Denied(denial) = admission.grant(denied).unwrap() else {
            panic!("route limit must deny before cumulative W");
        };
        assert_eq!(denial.counter, DeniedCounter::Route(id));
        assert_eq!(denial.paid, before);
        assert_eq!(admission.snapshot(), before);
    }

    #[test]
    fn cancellation_reports_fixed_next_pending_event_and_paid_prefix() {
        let cancel = Cancel::new();
        cancel.cancel(CancelCause::Deadline);
        let first = pending(0);
        let mut admission = Admission::new(limits(5), first.clone()).with_cancel(cancel);
        let result = admission.grant(request(first, pending(1), 1)).unwrap();
        let AdmissionResult::Cancelled(record) = result else {
            panic!("cancelled admission must not grant");
        };
        assert_eq!(record.pending.ordinal, 0);
        assert_eq!(record.cause, CancelCause::Deadline);
        assert_eq!(record.paid.scalar, [0; LimitKind::COUNT]);
        assert_eq!(admission.snapshot().scalar, [0; LimitKind::COUNT]);
    }

    #[test]
    fn scalar_ties_use_v1_size_order_before_cumulative_work() {
        let mut limits = limits(0);
        limits.decimal_digits = 0;
        limits.integer_bits = 0;
        let mut admission = Admission::new(limits, pending(0));
        let mut grant = request(pending(0), pending(1), 1);
        grant.sizes.extend([
            SizeIncrement {
                kind: LimitKind::DecimalDigits,
                amount: 1,
            },
            SizeIncrement {
                kind: LimitKind::IntegerBits,
                amount: 1,
            },
        ]);
        let AdmissionResult::Denied(denial) = admission.grant(grant).unwrap() else {
            panic!("tied size limits must deny");
        };
        assert_eq!(
            denial.counter,
            DeniedCounter::Scalar(LimitKind::IntegerBits)
        );
        assert_eq!(denial.paid, admission.snapshot());
    }

    #[test]
    fn exact_maximum_and_overflow_keep_the_paid_prefix() {
        let mut admission = Admission::new(limits(u64::MAX), pending(0));
        assert!(matches!(
            admission
                .grant(request(pending(0), pending(1), u64::MAX))
                .unwrap(),
            AdmissionResult::Granted(_)
        ));
        let before = admission.snapshot();
        let AdmissionResult::Denied(denial) =
            admission.grant(request(pending(1), pending(2), 1)).unwrap()
        else {
            panic!("one past the maximum must deny");
        };
        assert_eq!(denial.counter, DeniedCounter::Scalar(LimitKind::WorkUnits));
        assert_eq!(denial.limit, u64::MAX);
        assert_eq!(denial.consumed, u64::MAX);
        assert_eq!(denial.paid, before);
        assert_eq!(admission.snapshot(), before);
    }
}
