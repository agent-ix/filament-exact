// SPDX-License-Identifier: AGPL-3.0-or-later
//! Hidden cross-crate interface for Exact logical accounting.
//!
//! This interface has no stability or wire-encoding guarantee. The accounting
//! identity names one schedule; it is not selected at runtime.
//!
//! Qualification-only injection is not exposed here: the accepted
//! qualification observer tracks committed grants, not physical
//! `Cancel::poll` calls. Injection belongs to STD/value-operation ownership.
//! Allocation failure remains the value owner's typed failure; paid state
//! stays readable from the selected account, and this ledger has no allocator
//! control seam.

use super::{LimitKind, ScalarLimits};
use crate::cancel::{Cancel, CancelCause};
use crate::location::Location;
use alloc::sync::Arc;
use alloc::vec::Vec;

/// The immutable identity of the successor logical schedule.
pub const POLICY_ID: &str = "filament.value.accounting/v2";

/// Phase labels used by the reviewed bounded bulk schedules.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum BulkPhase {
    /// Additional canonical capacity for the multiply result buffer.
    MultiplyCapacity,
    /// Aggregate capacity for rational arithmetic intermediates and normalization.
    RationalCapacity,
    /// Rational addition or subtraction of unreduced cross-products.
    RationalAddSubtract,
    /// Copy an already-admitted rational part into the output.
    RationalCopy,
    /// Additional canonical capacity for text normalization.
    TextCapacity,
    /// Initialize A=`n + m + 1` result positions. For canonical u32 digits the
    /// buffer is `4A` bytes. Bulk is selected when the full compute envelope
    /// exceeds 256 updates or capacity exceeds 512 bytes; it grants
    /// `ceil(4A/512)` capacity units before allocation, then per-phase
    /// `ceil(updates/256)` units. The envelope is A initialization + n*m
    /// contiguous row-major cross-products + A finish. This yields 3,940 W
    /// for 1000x1000 digits and 5 W for 13x16 digits, including the span.
    MultiplyInitialization,
    /// Multiply's contiguous row-major cross-product stream.
    MultiplyCrossProduct,
    /// Normalize carry and length over `n + m + 1` positions.
    MultiplyFinish,
    /// Rational greatest-common-divisor envelope.
    RationalGcd,
    /// Additional result capacity for integer addition or subtraction.
    IntegerArithmeticCapacity,
    /// Size-derived integer addition/subtraction reference work.
    IntegerArithmeticCompute,
    /// Additional workspace capacity for integer division and remainder.
    IntegerDivisionCapacity,
    /// Additional temporary and retained workspace for deferred composite
    /// evaluation, including one bounded ValueType map walk.
    CompositeCapacity,
    /// Size-derived identity-comparison work in deferred composite preparation.
    CompositePrepare,
    /// Size-derived integer division/remainder reference work.
    IntegerDivision,
    /// Size-derived integer comparison reference work.
    IntegerComparison,
    /// Radix-chunk storage for the decimal digit census of an integer.
    IntegerDecimalCapacity,
    /// Size-derived reference work of the decimal digit census of an integer.
    IntegerDecimal,
    /// Exact-capacity storage of an integer copy, one unit per 512 bytes.
    IntegerCopyCapacity,
    /// Size-derived native updates of an integer copy, one unit per 256 updates.
    IntegerCopy,
    /// Exact-capacity storage of a value copy, one unit per 512 bytes.
    ValueCopyCapacity,
    /// Size-derived native updates of a value copy, one unit per 256 updates.
    ValueCopy,
    /// Pinned Unicode text-normalization envelope.
    TextNormalize,
}

/// Closed logical event vocabulary for `filament.value.accounting/v2`.
///
/// Event order is the reference schedule order. The enum has no string or wire
/// representation; adding a member requires a new policy identity.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum EventKind {
    /// One ordinary-operation span.
    Span,
    /// Dispatch selection.
    Dispatch,
    /// A function call occurrence.
    FunctionCall,
    /// One collection, model or structural visit (`evaluation.collection-visit`).
    CollectionVisit,
    /// A lookup traversal item.
    Lookup,
    /// A dereference traversal item.
    Dereference,
    /// A model navigation hop.
    NavigationHop,
    /// A population item.
    PopulationItem,
    /// A unit-path edge.
    UnitPathEdge,
    /// One newly encountered distinct state.
    DistinctState,
    /// One graph edge admitted to the explored-edge set.
    UniqueExploredEdge,
    /// A temporal visit.
    TemporalVisit,
    /// A frame write.
    FrameWrite,
    /// A redefines link.
    RedefinesLink,
    /// A candidate considered by a sampler route.
    SamplerCandidate,
    /// A draw selected by a sampler route.
    SamplerDraw,
    /// A sample admitted by a sampler route.
    SamplerSample,
    /// A committed sampler walk step.
    SamplerStep,
    /// A completed regenerative sampler cycle.
    SamplerCycle,
    /// An admitted model or engine candidate.
    Candidate,
    /// A checker-owned declaration check.
    DeclarationCheck,
    /// A committed native replay trace step.
    ReplayStep,
    /// One bounded solver or policy advance owned by a route.
    SolverAdvance,
    /// One checker work item.
    CheckerWork,
    /// Plan-key storage admission.
    PlanKeyStorage,
    /// One 512-byte canonical capacity grant in the named bulk operation.
    BulkCapacity(BulkPhase),
    /// A fixed-size block in a named bulk phase.
    BulkCompute(BulkPhase),
    /// One semantic-size high-water request (S).
    ScalarSize,
    /// Retained result admission (R).
    ResultRetention,
    /// Projection-copy admission (P).
    ProjectionRetention,
}

/// The locus carried in public stop evidence.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum EventLocus {
    /// A checked value-operation location.
    Checked(Location),
    /// A caller-owned engine route position.
    RoutePosition {
        /// Opaque route identity supplied by the owning engine.
        route: u32,
        /// Ordinal within that route.
        ordinal: u64,
    },
    /// The checked return or settlement boundary after the final event.
    Settlement(Location),
}

/// One resolved or pending stream descriptor.
///
/// `stream_ordinal` names the logical slot. A resolved event can have a
/// branch-specific locus while its separately stored pending descriptor keeps
/// the fixed continuation locus used for cancellation. Bulk events retain both
/// the stream ordinal and their phase block ordinal.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct EventDescriptor {
    /// Closed logical event kind.
    pub kind: EventKind,
    /// Ordinal in the full logical stream.
    pub stream_ordinal: u64,
    /// Zero-based block within a bulk phase, or `None` for non-bulk events.
    pub phase_block: Option<u64>,
    /// Checked source or route position for this descriptor.
    pub locus: EventLocus,
}

/// A requested high-water S amount. Cumulative W/R/P use separate fields.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SizeIncrement {
    /// Existing S counter kind. Cumulative and session-only kinds are rejected.
    pub kind: LimitKind,
    /// Requested high-water amount.
    pub amount: u64,
}

/// One v2 grant request. The owner supplies the resolved event and the fixed
/// cancellation descriptor for the next pending event independently.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GrantRequest {
    /// Event reached by the reference cursor; may differ in locus from the
    /// previously fixed pending continuation while retaining its stream slot.
    pub event: EventDescriptor,
    /// Fixed descriptor to use for cancellation before the next grant.
    pub next_pending: EventDescriptor,
    /// Cumulative work amount (W).
    pub work: u64,
    /// Cumulative result-retention amount (R).
    pub results: u64,
    /// Cumulative projection amount (P).
    pub projection: u64,
    /// High-water semantic-size requests (S), checked in `LimitKind` order.
    pub sizes: Vec<SizeIncrement>,
}

/// Counter in the immutable paid snapshot.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Counter {
    /// One of the eight scalar S high-water counters.
    Size(LimitKind),
    /// Cumulative work W.
    Work,
    /// Cumulative result retention R.
    Results,
    /// Cumulative projection P.
    Projection,
}

/// Immutable committed prefix for this policy.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaidSnapshot {
    counters: [u64; LimitKind::COUNT],
}

impl PaidSnapshot {
    /// Read a committed counter. Returns `None` for `LiveOccurrences`, which
    /// is session-owned and never stored in the Exact accounting ledger.
    pub fn consumed(&self, kind: LimitKind) -> Option<u64> {
        if kind == LimitKind::LiveOccurrences {
            None
        } else {
            Some(self.counters[kind.index()])
        }
    }
}

/// The first unavailable logical counter for a denied event.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DeniedCounter {
    /// Counter that denied the request.
    pub counter: Counter,
    /// Configured bound for that counter.
    pub limit: u64,
    /// Committed amount before the denied event.
    pub consumed: u64,
    /// Exact requested increment or high-water amount.
    pub next: u64,
}

/// Denial at the reached event. The paid prefix remains readable from the
/// owning `Admission` and is also captured here for stop publication.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DenialRecord {
    /// The schedule identity that produced this record.
    pub policy: &'static str,
    /// Resolved event whose request was denied.
    pub event: EventDescriptor,
    /// First unavailable counter and its exact request.
    pub denied: DeniedCounter,
    /// Paid prefix before this event.
    pub paid: PaidSnapshot,
}

/// One committed grant.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GrantRecord {
    /// The schedule identity that produced this record.
    pub policy: &'static str,
    /// Paid prefix through the grant.
    pub paid: PaidSnapshot,
}

/// Cancellation observed at the fixed pending descriptor.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CancellationRecord<'a> {
    /// The schedule identity that produced this record.
    pub policy: &'static str,
    /// Caller cancellation cause.
    pub cause: CancelCause,
    /// Fixed pending descriptor, independent of backend poll placement.
    pub pending: &'a EventDescriptor,
    /// Paid prefix through the last committed event.
    pub paid: PaidSnapshot,
}

/// Owned cancellation result returned from a grant attempt. The fixed pending
/// descriptor remains available separately through `Cursor::observe_cancellation`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CancellationStatus {
    /// The schedule identity that produced this result.
    pub policy: &'static str,
    /// Caller cancellation cause.
    pub cause: CancelCause,
    /// Paid prefix through the last committed event.
    pub paid: PaidSnapshot,
}

/// Result of committing one preflighted logical event.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AdmissionResult {
    /// The request committed atomically.
    Granted(GrantRecord),
    /// The first logical counter denied the event.
    Denied(DenialRecord),
    /// Caller cancellation was observed after preflight and before commit.
    Cancelled(CancellationStatus),
    /// The preflight token no longer matches the current pending slot.
    Invalid(InvalidRequest),
}

/// A non-committing stop produced before the engine performs route gates.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PreflightStop {
    /// Caller cancellation was observed at the fixed pending descriptor.
    Cancelled(CancellationStatus),
    /// The event was denied by a semantic-size (S) counter.
    Denied(DenialRecord),
    /// Request shape or stream position is invalid; no ledger changed.
    Invalid(InvalidRequest),
}

/// Outcome of the pre-route checks for one event.
pub enum PreflightOutcome {
    /// The engine may run its owned route gates, then consume this token to
    /// commit W/R/P. The token does not expose the stream descriptor.
    Ready(PreflightToken),
    /// A defined pre-route stop; the engine must not evaluate route gates.
    Stopped(PreflightStop),
}

/// Opaque, single-use proof that cancellation, descriptor and S checks passed.
///
/// It is intentionally not `Clone` or `Debug`: callers cannot duplicate the
/// commit authorization or log the internal ordered descriptor stream.
pub struct PreflightToken {
    origin: Arc<()>,
    paid_before: [u64; LimitKind::COUNT],
    request: GrantRequest,
    staged_sizes: [u64; LimitKind::COUNT],
}

/// Invalid request shape or stream position; no accounting state was changed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum InvalidRequest {
    /// Reached event is not in the pending stream slot.
    StreamOrdinal {
        /// Pending stream slot.
        expected: u64,
        /// Resolved event's stream slot.
        provided: u64,
    },
    /// `sizes` contains a cumulative or session-only counter.
    NonSizeCounter(LimitKind),
    /// The next descriptor does not follow the stream ordinal.
    NextOrdinal {
        /// Current granted stream slot.
        current: u64,
        /// Proposed next pending slot.
        next: u64,
    },
    /// The current stream ordinal cannot be incremented exactly.
    OrdinalOverflow,
    /// A bulk event lacks a phase block or a non-bulk event provides one.
    PhaseBlockMismatch,
    /// The token was prepared by a different selected account.
    AccountMismatch,
    /// The paid snapshot changed after preflight.
    SnapshotMismatch,
}

/// The checked cumulative sum of a paid counter and a requested amount.
///
/// `kani_mutant_wrap_add` compiles in a wrapping sum; the accounting Kani gate
/// requires its proofs to fail on it (`docs/accounting-kani-gate.md`).
fn cumulative_sum(consumed: u64, amount: u64) -> Option<u64> {
    if cfg!(kani_mutant_wrap_add) {
        Some(consumed.wrapping_add(amount))
    } else {
        consumed.checked_add(amount)
    }
}

fn descriptor_shape_valid(descriptor: &EventDescriptor) -> bool {
    matches!(
        descriptor.kind,
        EventKind::BulkCompute(_) | EventKind::BulkCapacity(_)
    ) == descriptor.phase_block.is_some()
}

/// One canonical accounting account. It owns the session ledger; nested
/// evaluations borrow its cursor instead of creating a new account or
/// restarting the stream.
pub struct SelectedAccount {
    admission: Admission,
}

impl SelectedAccount {
    /// Bind limits and the first pending descriptor to the accounting session.
    /// The initial descriptor must have a phase block exactly when it is a
    /// bulk event.
    pub fn new(
        limits: ScalarLimits,
        first_pending: EventDescriptor,
    ) -> Result<Self, InvalidRequest> {
        if !descriptor_shape_valid(&first_pending) {
            return Err(InvalidRequest::PhaseBlockMismatch);
        }
        Ok(Self {
            admission: Admission::new(limits, first_pending),
        })
    }

    /// Attach the caller-owned cancellation handle before borrowing a cursor.
    pub fn with_cancel(mut self, cancel: Cancel) -> Self {
        self.admission.cancel = Some(cancel);
        self
    }

    /// The accounting identity used by this account.
    pub fn policy_identity(&self) -> &'static str {
        POLICY_ID
    }

    /// Borrow the one canonical mutable cursor for nested evaluations.
    pub fn cursor(&mut self) -> Cursor<'_> {
        Cursor {
            admission: &mut self.admission,
        }
    }
}

/// Exclusive borrow of the selected account's canonical ordered cursor.
///
/// Passing one mutable cursor through nested evaluation prevents a child from
/// silently starting another accounting stream.
pub struct Cursor<'a> {
    admission: &'a mut Admission,
}

impl Cursor<'_> {
    /// Check cancellation, descriptor shape and semantic-size (S) limits
    /// without changing paid counters or the pending event. On `Ready`, the
    /// owner may perform engine route gates before calling `commit`.
    pub fn preflight(&mut self, request: GrantRequest) -> PreflightOutcome {
        self.admission.preflight(request)
    }

    /// Commit W/R/P after successful preflight and caller-owned route gates.
    /// Cancellation is checked again before W/R/P. This is the only public
    /// path that mutates paid counters or advances the pending stream slot.
    pub fn commit(&mut self, token: PreflightToken) -> AdmissionResult {
        self.admission.commit(token)
    }

    /// Read the paid prefix without polling cancellation or changing state.
    pub fn snapshot(&self) -> PaidSnapshot {
        self.admission.snapshot()
    }

    /// Read the fixed descriptor for the next pending event.
    pub fn pending(&self) -> &EventDescriptor {
        self.admission.pending()
    }

    /// Observe cancellation at the current pending descriptor without
    /// requesting a logical grant.
    pub fn observe_cancellation(&mut self) -> Option<CancellationRecord<'_>> {
        self.admission.observe_cancellation()
    }
}

/// Private ledger implementation behind the selected account/cursor boundary.
/// Caller-owned route limits remain in the engine; this kernel ledger contains
/// only W/R/P and S.
struct Admission {
    /// Stable identity retained by preflight tokens so replacing an account
    /// at the same address cannot authorize a stale token.
    identity: Arc<()>,
    limits: ScalarLimits,
    paid: [u64; LimitKind::COUNT],
    pending: EventDescriptor,
    cancel: Option<Cancel>,
    cancelled: Option<CancelCause>,
}

impl Admission {
    fn new(limits: ScalarLimits, first_pending: EventDescriptor) -> Self {
        Self {
            identity: Arc::new(()),
            limits,
            paid: [0; LimitKind::COUNT],
            pending: first_pending,
            cancel: None,
            cancelled: None,
        }
    }

    /// Attach the caller-owned cancellation handle.
    /// Read the paid prefix without polling cancellation or changing state.
    fn snapshot(&self) -> PaidSnapshot {
        PaidSnapshot {
            counters: self.paid,
        }
    }

    /// Read the fixed descriptor for the next pending event.
    fn pending(&self) -> &EventDescriptor {
        &self.pending
    }

    /// Observe caller cancellation at the current pending descriptor without
    /// requesting a logical grant. Repeated observations return the same slot
    /// and paid prefix.
    fn observe_cancel_cause(&mut self) -> Option<CancelCause> {
        if let Some(cause) = self.cancelled {
            return Some(cause);
        }
        let cancel = self.cancel.as_ref()?;
        if let Some(cause) = cancel.cause() {
            self.cancelled = Some(cause);
            Some(cause)
        } else {
            None
        }
    }

    fn observe_cancellation(&mut self) -> Option<CancellationRecord<'_>> {
        let cause = self.observe_cancel_cause()?;
        Some(CancellationRecord {
            policy: POLICY_ID,
            cause,
            pending: &self.pending,
            paid: self.snapshot(),
        })
    }

    /// Perform every defined pre-route check without mutating the ledger.
    fn preflight(&mut self, request: GrantRequest) -> PreflightOutcome {
        if let Some(cause) = self.observe_cancel_cause() {
            return PreflightOutcome::Stopped(PreflightStop::Cancelled(CancellationStatus {
                policy: POLICY_ID,
                cause,
                paid: self.snapshot(),
            }));
        }
        if request.event.stream_ordinal != self.pending.stream_ordinal {
            return PreflightOutcome::Stopped(PreflightStop::Invalid(
                InvalidRequest::StreamOrdinal {
                    expected: self.pending.stream_ordinal,
                    provided: request.event.stream_ordinal,
                },
            ));
        }
        let Some(next_ordinal) = request.event.stream_ordinal.checked_add(1) else {
            return PreflightOutcome::Stopped(PreflightStop::Invalid(
                InvalidRequest::OrdinalOverflow,
            ));
        };
        if request.next_pending.stream_ordinal != next_ordinal {
            return PreflightOutcome::Stopped(PreflightStop::Invalid(
                InvalidRequest::NextOrdinal {
                    current: request.event.stream_ordinal,
                    next: request.next_pending.stream_ordinal,
                },
            ));
        }
        if !descriptor_shape_valid(&request.event) || !descriptor_shape_valid(&request.next_pending)
        {
            return PreflightOutcome::Stopped(PreflightStop::Invalid(
                InvalidRequest::PhaseBlockMismatch,
            ));
        }
        for size in &request.sizes {
            if size.kind.is_cumulative() || size.kind == LimitKind::LiveOccurrences {
                return PreflightOutcome::Stopped(PreflightStop::Invalid(
                    InvalidRequest::NonSizeCounter(size.kind),
                ));
            }
        }

        let mut staged = self.paid;
        for kind in LimitKind::ALL {
            if kind.is_cumulative() || kind == LimitKind::LiveOccurrences {
                continue;
            }
            let amount = request
                .sizes
                .iter()
                .filter(|size| size.kind == kind)
                .map(|size| size.amount)
                .max()
                .unwrap_or(0);
            let next = staged[kind.index()].max(amount);
            let limit = kind.limit(&self.limits);
            if next > limit {
                return PreflightOutcome::Stopped(PreflightStop::Denied(self.denial(
                    request.event,
                    Counter::Size(kind),
                    limit,
                    amount,
                )));
            }
            staged[kind.index()] = next;
        }
        PreflightOutcome::Ready(PreflightToken {
            origin: Arc::clone(&self.identity),
            paid_before: if cfg!(kani_mutant_paid_before) {
                [0; LimitKind::COUNT]
            } else {
                self.paid
            },
            request,
            staged_sizes: staged,
        })
    }

    /// Commit W/R/P after the engine's route gates have accepted the opaque
    /// token. The token is single-use and its event must still be pending.
    fn commit(&mut self, token: PreflightToken) -> AdmissionResult {
        if let Some(cause) = self.observe_cancel_cause() {
            return AdmissionResult::Cancelled(CancellationStatus {
                policy: POLICY_ID,
                cause,
                paid: self.snapshot(),
            });
        }
        if !Arc::ptr_eq(&self.identity, &token.origin) {
            return AdmissionResult::Invalid(InvalidRequest::AccountMismatch);
        }
        if self.paid != token.paid_before {
            return AdmissionResult::Invalid(InvalidRequest::SnapshotMismatch);
        }
        let request = token.request;
        if request.event.stream_ordinal != self.pending.stream_ordinal {
            return AdmissionResult::Invalid(InvalidRequest::StreamOrdinal {
                expected: self.pending.stream_ordinal,
                provided: request.event.stream_ordinal,
            });
        }
        let Some(next_ordinal) = request.event.stream_ordinal.checked_add(1) else {
            return AdmissionResult::Invalid(InvalidRequest::OrdinalOverflow);
        };
        if request.next_pending.stream_ordinal != next_ordinal {
            return AdmissionResult::Invalid(InvalidRequest::NextOrdinal {
                current: request.event.stream_ordinal,
                next: request.next_pending.stream_ordinal,
            });
        }

        let mut staged = token.staged_sizes;
        let mut grants = [
            (LimitKind::WorkUnits, request.work),
            (LimitKind::ResultUnits, request.results),
            (LimitKind::ProjectionBytes, request.projection),
        ];
        if cfg!(kani_mutant_denial_order) {
            grants.reverse();
        }
        for (kind, amount) in grants {
            let consumed = staged[kind.index()];
            let limit = kind.limit(&self.limits);
            let Some(next) = cumulative_sum(consumed, amount).filter(|next| *next <= limit) else {
                return AdmissionResult::Denied(self.denial(
                    request.event,
                    match kind {
                        LimitKind::WorkUnits => Counter::Work,
                        LimitKind::ResultUnits => Counter::Results,
                        LimitKind::ProjectionBytes => Counter::Projection,
                        _ => unreachable!("only W/R/P are cumulative"),
                    },
                    limit,
                    amount,
                ));
            };
            if !(cfg!(kani_mutant_omit_grant) && kind == LimitKind::ResultUnits) {
                staged[kind.index()] = next;
            }
        }

        self.paid = staged;
        if !cfg!(kani_mutant_stale_pending) {
            self.pending = request.next_pending;
        }
        AdmissionResult::Granted(GrantRecord {
            policy: POLICY_ID,
            paid: self.snapshot(),
        })
    }

    fn denial(
        &self,
        event: EventDescriptor,
        counter: Counter,
        limit: u64,
        next: u64,
    ) -> DenialRecord {
        let kind = match counter {
            Counter::Size(kind) => kind,
            Counter::Work => LimitKind::WorkUnits,
            Counter::Results => LimitKind::ResultUnits,
            Counter::Projection => LimitKind::ProjectionBytes,
        };
        DenialRecord {
            policy: POLICY_ID,
            event,
            denied: DeniedCounter {
                counter,
                limit,
                consumed: self.paid[kind.index()],
                next,
            },
            paid: self.snapshot(),
        }
    }
}

// Proofs of this admission wrapper, and the source mutants they must reject
// (`kani_mutant_*`, see `docs/accounting-kani-gate.md`).
#[cfg(kani)]
#[path = "v2_proofs.rs"]
mod proofs;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::location::{Origin, Role};
    use crate::node::NodeKey;

    fn location(ordinal: u64) -> Location {
        Location::new(
            NodeKey::fixture(1),
            Origin::new(Role::from("expression"), ordinal),
        )
    }

    fn descriptor(stream_ordinal: u64, kind: EventKind, locus: u64) -> EventDescriptor {
        EventDescriptor {
            kind,
            stream_ordinal,
            phase_block: None,
            locus: EventLocus::Checked(location(locus)),
        }
    }

    fn limits(work: u64, results: u64, projection: u64) -> ScalarLimits {
        ScalarLimits {
            integer_bits: u64::MAX,
            decimal_digits: u64::MAX,
            scale_expansion: u64::MAX,
            text_input_bytes: u64::MAX,
            text_scalars: u64::MAX,
            normalized_scalars: u64::MAX,
            unit_edges: u64::MAX,
            value_occurrences: u64::MAX,
            work_units: work,
            result_units: results,
            projection_bytes: projection,
        }
    }

    fn request(
        event: EventDescriptor,
        next_pending: EventDescriptor,
        work: u64,
        results: u64,
        projection: u64,
    ) -> GrantRequest {
        GrantRequest {
            event,
            next_pending,
            work,
            results,
            projection,
            sizes: Vec::new(),
        }
    }

    fn commit_request(admission: &mut Admission, request: GrantRequest) -> AdmissionResult {
        match admission.preflight(request) {
            PreflightOutcome::Ready(token) => admission.commit(token),
            PreflightOutcome::Stopped(PreflightStop::Denied(denial)) => {
                AdmissionResult::Denied(denial)
            }
            PreflightOutcome::Stopped(PreflightStop::Invalid(invalid)) => {
                AdmissionResult::Invalid(invalid)
            }
            PreflightOutcome::Stopped(PreflightStop::Cancelled(_)) => {
                panic!("unexpected cancellation in non-cancellation test")
            }
        }
    }

    #[test]
    fn cancellation_uses_fixed_pending_after_resolved_grant_and_during_poll() {
        let first = descriptor(0, EventKind::Span, 0);
        let continuation = descriptor(1, EventKind::CollectionVisit, 7);
        let cancel = Cancel::new();
        let mut admission = Admission::new(limits(2, 1, 1), first.clone());
        admission.cancel = Some(cancel.clone());
        let PreflightOutcome::Ready(token) = admission.preflight(request(
            descriptor(0, EventKind::Span, 0),
            continuation.clone(),
            1,
            0,
            0,
        )) else {
            panic!("first event should preflight");
        };
        let granted = admission.commit(token);
        assert!(matches!(granted, AdmissionResult::Granted(_)));

        // The reached arm has a branch-specific locus but the cancellation
        // descriptor remains the fixed conditional continuation at B.
        let resolved = descriptor(1, EventKind::CollectionVisit, 8);
        cancel.cancel(CancelCause::Deadline);
        let first_observation = admission.observe_cancellation().unwrap();
        assert_eq!(first_observation.pending, &continuation);
        assert_eq!(
            first_observation.paid.consumed(LimitKind::WorkUnits),
            Some(1)
        );
        let PreflightOutcome::Stopped(PreflightStop::Cancelled(second_observation)) = admission
            .preflight(request(
                resolved,
                descriptor(2, EventKind::Span, 9),
                1,
                0,
                0,
            ))
        else {
            panic!("observed cancellation must precede event-shape resolution");
        };
        assert_eq!(second_observation.cause, CancelCause::Deadline);
        assert_eq!(
            second_observation.paid.consumed(LimitKind::WorkUnits),
            Some(1)
        );
        let evidence = admission.observe_cancellation().unwrap();
        assert_eq!(evidence.pending, &continuation);
        assert_eq!(evidence.cause, CancelCause::Deadline);
    }

    #[test]
    fn resolved_branch_grant_keeps_its_locus_separate_from_pending_continuation() {
        let pending_conditional = descriptor(0, EventKind::Span, 3);
        let resolved_arm = descriptor(0, EventKind::CollectionVisit, 8);
        let next = descriptor(1, EventKind::Span, 9);
        let mut admission = Admission::new(limits(0, 1, 1), pending_conditional.clone());
        let AdmissionResult::Denied(record) = commit_request(
            &mut admission,
            request(resolved_arm.clone(), next.clone(), 1, 0, 0),
        ) else {
            panic!("resolved event should deny at its reached locus");
        };
        assert_eq!(record.event, resolved_arm);
        assert_eq!(record.paid.consumed(LimitKind::WorkUnits), Some(0));
        assert_eq!(admission.pending(), &pending_conditional);
        assert_ne!(record.event.locus, pending_conditional.locus);
    }

    #[test]
    fn r_only_p_only_and_coincident_denials_are_ordered_and_atomic() {
        for (limits, request, expected) in [
            (
                limits(0, 0, 1),
                request(
                    descriptor(0, EventKind::Span, 0),
                    descriptor(1, EventKind::Span, 1),
                    0,
                    1,
                    0,
                ),
                Counter::Results,
            ),
            (
                limits(0, 1, 0),
                request(
                    descriptor(0, EventKind::Span, 0),
                    descriptor(1, EventKind::Span, 1),
                    0,
                    0,
                    1,
                ),
                Counter::Projection,
            ),
            (
                limits(0, 0, 0),
                request(
                    descriptor(0, EventKind::Span, 0),
                    descriptor(1, EventKind::Span, 1),
                    1,
                    1,
                    1,
                ),
                Counter::Work,
            ),
        ] {
            let mut admission = Admission::new(limits, request.event.clone());
            let AdmissionResult::Denied(denial) = commit_request(&mut admission, request) else {
                panic!("logical counter should deny before any physical work");
            };
            assert_eq!(denial.denied.counter, expected);
            assert_eq!(denial.paid, admission.snapshot());
            assert_eq!(admission.pending().stream_ordinal, 0);
        }
    }

    #[test]
    fn size_order_and_size_kind_validation_are_explicit() {
        let mut configured = limits(0, 0, 0);
        configured.integer_bits = 0;
        configured.decimal_digits = 0;
        let mut size_request = request(
            descriptor(0, EventKind::Span, 0),
            descriptor(1, EventKind::Span, 1),
            1,
            0,
            0,
        );
        size_request.sizes = vec![
            SizeIncrement {
                kind: LimitKind::DecimalDigits,
                amount: 1,
            },
            SizeIncrement {
                kind: LimitKind::IntegerBits,
                amount: 1,
            },
        ];
        let mut admission = Admission::new(configured, size_request.event.clone());
        let AdmissionResult::Denied(denial) = commit_request(&mut admission, size_request) else {
            panic!("first S denial expected");
        };
        assert_eq!(denial.denied.counter, Counter::Size(LimitKind::IntegerBits));

        for kind in [
            LimitKind::WorkUnits,
            LimitKind::ResultUnits,
            LimitKind::ProjectionBytes,
            LimitKind::LiveOccurrences,
        ] {
            let mut invalid = request(
                descriptor(0, EventKind::Span, 0),
                descriptor(1, EventKind::Span, 1),
                0,
                0,
                0,
            );
            invalid.sizes.push(SizeIncrement { kind, amount: 1 });
            let mut admission = Admission::new(limits(0, 0, 0), invalid.event.clone());
            assert!(matches!(
                commit_request(&mut admission, invalid),
                AdmissionResult::Invalid(InvalidRequest::NonSizeCounter(found)) if found == kind
            ));
        }
    }

    #[test]
    fn maximum_counter_is_exact_and_the_next_increment_does_not_wrap() {
        let first = descriptor(0, EventKind::Span, 0);
        let mut admission = Admission::new(limits(u64::MAX, u64::MAX, u64::MAX), first.clone());
        assert!(matches!(
            commit_request(
                &mut admission,
                request(first, descriptor(1, EventKind::Span, 1), u64::MAX, 0, 0,)
            ),
            AdmissionResult::Granted(_)
        ));
        let before = admission.snapshot();
        let AdmissionResult::Denied(denial) = commit_request(
            &mut admission,
            request(
                descriptor(1, EventKind::Span, 1),
                descriptor(2, EventKind::Span, 2),
                1,
                0,
                0,
            ),
        ) else {
            panic!("increment past u64::MAX must be denied");
        };
        assert_eq!(denial.denied.counter, Counter::Work);
        assert_eq!(denial.denied.limit, u64::MAX);
        assert_eq!(denial.denied.consumed, u64::MAX);
        assert_eq!(denial.paid, before);
        assert_eq!(admission.snapshot(), before);
    }

    #[test]
    fn bulk_stop_descriptor_retains_stream_phase_block_and_checked_settlement() {
        let operator = location(7);
        let pending = EventDescriptor {
            kind: EventKind::BulkCompute(BulkPhase::MultiplyFinish),
            stream_ordinal: 3_939,
            phase_block: Some(7),
            locus: EventLocus::Checked(operator.clone()),
        };
        let prelude = descriptor(3_938, EventKind::Span, 6);
        let mut admission = Admission::new(limits(3_939, 0, 0), prelude.clone());
        assert!(matches!(
            commit_request(
                &mut admission,
                request(prelude, pending.clone(), 3_939, 0, 0)
            ),
            AdmissionResult::Granted(_)
        ));
        let bulk_request = GrantRequest {
            event: pending.clone(),
            next_pending: EventDescriptor {
                kind: EventKind::Span,
                stream_ordinal: 3_940,
                phase_block: None,
                locus: EventLocus::Settlement(operator.clone()),
            },
            work: 1,
            results: 0,
            projection: 0,
            sizes: Vec::new(),
        };
        let AdmissionResult::Denied(denial) = commit_request(&mut admission, bulk_request) else {
            panic!("finish block 7 must deny at W=3,939");
        };
        assert_eq!(denial.event.stream_ordinal, 3_939);
        assert_eq!(denial.event.phase_block, Some(7));
        assert_eq!(denial.event.locus, EventLocus::Checked(operator));
        assert_eq!(denial.denied.consumed, 3_939);
        assert_eq!(admission.pending(), &pending);

        let settlement = EventDescriptor {
            kind: EventKind::Span,
            stream_ordinal: 3_940,
            phase_block: None,
            locus: EventLocus::Settlement(location(7)),
        };
        let prelude = descriptor(3_938, EventKind::Span, 6);
        let mut exact = Admission::new(limits(3_940, 0, 0), prelude.clone());
        assert!(matches!(
            commit_request(&mut exact, request(prelude, pending.clone(), 3_939, 0, 0)),
            AdmissionResult::Granted(_)
        ));
        assert!(matches!(
            commit_request(
                &mut exact,
                GrantRequest {
                    event: pending,
                    next_pending: settlement.clone(),
                    work: 1,
                    results: 0,
                    projection: 0,
                    sizes: Vec::new(),
                }
            ),
            AdmissionResult::Granted(_)
        ));
        assert_eq!(exact.pending(), &settlement);
    }
}
