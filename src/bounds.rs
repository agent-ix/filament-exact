// SPDX-License-Identifier: AGPL-3.0-or-later
//! Shared value limits and cancellation, independent of storage ownership.

use ix_trace_rs::implements;

use crate::{Cancel, CancelCause, Refusal, Undefined};

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

/// The dimensions of a value or a session's separate live occurrence limit.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum LimitKind {
    /// Integer magnitude bits.
    IntegerBits,
    /// Decimal coefficient digits.
    DecimalDigits,
    /// Decimal scale expansion.
    ScaleExpansion,
    /// Input text bytes.
    TextInputBytes,
    /// Decoded text scalars.
    TextScalars,
    /// Normalized text scalars.
    NormalizedScalars,
    /// Unit path edges.
    UnitEdges,
    /// Value occurrences.
    ValueOccurrences,
    /// The independently owned session live occurrence limit.
    LiveOccurrences,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl LimitKind {
    /// The complete value-limit vocabulary, in bounds field order.
    #[cfg_attr(verus_keep_ghost, verus_spec)]
    pub const ALL: [Self; 8] = [
        Self::IntegerBits,
        Self::DecimalDigits,
        Self::ScaleExpansion,
        Self::TextInputBytes,
        Self::TextScalars,
        Self::NormalizedScalars,
        Self::UnitEdges,
        Self::ValueOccurrences,
    ];

    #[cfg_attr(verus_keep_ghost, verus_spec(index => ensures
        self == LimitKind::LiveOccurrences ==> index == 8,
        self != LimitKind::LiveOccurrences ==> index < 8 && Self::ALL[index as int] == self,
        self == LimitKind::ValueOccurrences ==> index == 7,
    ))]
    fn index(self) -> usize {
        match self {
            Self::IntegerBits => 0,
            Self::DecimalDigits => 1,
            Self::ScaleExpansion => 2,
            Self::TextInputBytes => 3,
            Self::TextScalars => 4,
            Self::NormalizedScalars => 5,
            Self::UnitEdges => 6,
            Self::ValueOccurrences => 7,
            Self::LiveOccurrences => 8,
        }
    }
}

impl LimitKind {
    /// The normative setting spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::IntegerBits => "integer_bits",
            Self::DecimalDigits => "decimal_digits",
            Self::ScaleExpansion => "scale_expansion",
            Self::TextInputBytes => "text_input_bytes",
            Self::TextScalars => "text_scalars",
            Self::NormalizedScalars => "normalized_scalars",
            Self::UnitEdges => "unit_edges",
            Self::ValueOccurrences => "value_occurrences",
            Self::LiveOccurrences => "live_occurrences",
        }
    }

    /// Resolve an exact value-limit spelling.
    #[implements("FR-368-AC-1", "FR-388-AC-1", "FR-412-AC-1")]
    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == code)
    }
}

/// A native length expressed in the limit's numeric representation.
pub fn length_amount(length: usize) -> u64 {
    u64::try_from(length).expect("supported targets have at most 64-bit pointers")
}

/// The cause of a failed bounded kernel operation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Stop {
    /// An operand, result or expansion exceeded its applicable limit.
    ValueLimit {
        /// The violated dimension and unit.
        limit: LimitKind,
        /// Maximum admitted amount.
        bound: u64,
        /// The exact or bounded amount needed.
        needed: Needed,
    },
    /// Cancellation observed during the operation.
    Cancelled {
        /// The cause recorded by the shared handle.
        cause: CancelCause,
    },
    /// An operation is mathematically undefined or semantically refused.
    Semantic(SemanticStop),
    /// Storage could not be acquired or represented.
    Physical(PhysicalStop),
}

/// Typed semantic operation failures.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SemanticStop {
    /// The operation has no mathematical value.
    Undefined(Undefined),
    /// The operation's defined value is inadmissible.
    Refused(Refusal),
    /// A construction check refused its originating component.
    Construction(crate::ConstructionRefusal),
    /// The integer spelling is not canonical.
    IntegerSpelling,
    /// A member identity has an empty name.
    EmptyVariantName,
    /// A declared field identity has an empty name.
    EmptyMemberName,
    /// An authored object identity is empty.
    EmptyObjectIdentity,
    /// A lexical identifier is invalid.
    InvalidIdentifier,
    /// An enum member could not be admitted into its declared native shape.
    NativeEnum(crate::NativeEnumRefusal),
    /// Integer interval endpoints are reversed.
    EmptyIntegerInterval,
    /// A rational denominator domain reaches below one.
    NonPositiveDenominatorBound,
    /// A bounded quantity endpoint uses another unit.
    MalformedBoundedQuantityType,
    /// Fixed-capacity text parts do not meet their admission contract.
    NativeText(crate::NativeTextRefusal),
    /// The structural node identity has an invalid shape.
    NodeKey(crate::InvalidNodeKey),
    /// The node identity wire spelling has an invalid shape.
    #[cfg(feature = "json")]
    NodeWire(crate::node_wire::NodeWireError),
    /// JSON input failed its canonical construction rule.
    JsonObject(crate::JsonObjectError),
}

/// The owner of storage governed by a live byte bound.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StorageClass {
    /// Temporary operation workspace.
    Workspace,
    /// Construction buffers and keys.
    Builder,
    /// Suspended work and pending operands.
    Pending,
    /// Retained mandatory data.
    Retained,
    /// Optional caches.
    Cache,
}

/// Physical and live storage failures, distinct from semantic size refusals.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PhysicalStop {
    /// A checked request exceeded the storage owner's byte bound.
    WorkspaceLimit {
        /// Owner of the storage.
        class: StorageClass,
        /// Maximum live bytes.
        bound: u64,
        /// Needed live bytes.
        requested: Needed,
    },
    /// The allocator denied a representable admitted request.
    Allocation {
        /// Size in bytes of the failed allocation.
        requested_bytes: usize,
    },
    /// The requested size or layout cannot be represented.
    Capacity {
        /// Needed bytes if representable.
        requested: Needed,
    },
}

/// The maxima of a single semantic value or raw expansion dimension.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ValueLimits {
    /// Magnitude bits of an integer or rational part.
    pub integer_bits: u64,
    /// Decimal coefficient digits.
    pub decimal_digits: u64,
    /// Decimal-place expansion distance.
    pub scale_expansion: u64,
    /// Raw UTF-8 input bytes or native byte-sequence octets.
    pub text_input_bytes: u64,
    /// Decoded scalar count.
    pub text_scalars: u64,
    /// Normalized scalar count.
    pub normalized_scalars: u64,
    /// Number of unit path edges.
    pub unit_edges: u64,
    /// Number of semantic value occurrences.
    pub value_occurrences: u64,
}

/// A size needed for a limit, in the unit of its associated limit kind.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Needed {
    /// The exact size.
    Exact(u64),
    /// A lower bound on the size.
    AtLeast(u64),
    /// An amount greater than any representable size.
    Unrepresentable,
}

#[cfg(verus_keep_ghost)]
verus! {

impl Needed {
    /// Preserve an exact amount when it fits the size payload.
    pub closed spec fn from_size_projection(amount: u128) -> Self {
        if amount <= u64::MAX as u128 {
            Self::Exact(amount as u64)
        } else {
            Self::Unrepresentable
        }
    }

    closed spec fn exceeds_projection(self, bound: u64) -> bool {
        match self {
            Self::Exact(amount) | Self::AtLeast(amount) => amount > bound,
            Self::Unrepresentable => true,
        }
    }
}

} // verus!

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Needed {
    /// Construct an exact size from widened arithmetic.
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        result == Self::from_size_projection(amount)
    ))]
    pub fn from_size(amount: u128) -> Self {
        if amount <= u64::MAX as u128 {
            Self::Exact(amount as u64)
        } else {
            Self::Unrepresentable
        }
    }
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures result == self.exceeds_projection(bound)))]
    fn exceeds(self, bound: u64) -> bool {
        match self {
            Self::Exact(amount) | Self::AtLeast(amount) => amount > bound,
            Self::Unrepresentable => true,
        }
    }
}

/// Immutable value limits with a shared cancellation handle.
#[cfg_attr(verus_keep_ghost, verus_verify)]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Bounds {
    limits: ValueLimits,
    cancel: Cancel,
}

impl Bounds {
    /// Construct limits associated with a caller-owned cancellation handle.
    #[implements("FR-359-AC-2", "FR-383-AC-1")]
    pub fn new(limits: ValueLimits, cancel: Cancel) -> Self {
        Self { limits, cancel }
    }

    /// Borrow the handle observed by operations using these bounds.
    pub fn cancel(&self) -> &Cancel {
        &self.cancel
    }
}

#[cfg(verus_keep_ghost)]
verus! {

impl Bounds {
    pub(crate) closed spec fn cancel_scope_identity(&self) -> int {
        crate::verus_kernel_model::cancel_identity(&self.cancel)
    }

    closed spec fn value_limit(&self, kind: LimitKind) -> u64 {
        match kind {
            LimitKind::IntegerBits => self.limits.integer_bits,
            LimitKind::DecimalDigits => self.limits.decimal_digits,
            LimitKind::ScaleExpansion => self.limits.scale_expansion,
            LimitKind::TextInputBytes => self.limits.text_input_bytes,
            LimitKind::TextScalars => self.limits.text_scalars,
            LimitKind::NormalizedScalars => self.limits.normalized_scalars,
            LimitKind::UnitEdges => self.limits.unit_edges,
            LimitKind::ValueOccurrences => self.limits.value_occurrences,
            LimitKind::LiveOccurrences => 0,
        }
    }

    /// The result of checking a known size against its caller-owned limit.
    pub closed spec fn check_projection(&self, kind: LimitKind, needed: Needed) -> Result<(), Stop> {
        let bound = self.value_limit(kind);
        if kind == LimitKind::LiveOccurrences || needed.exceeds_projection(bound) {
            Err(Stop::ValueLimit { limit: kind, bound, needed })
        } else {
            Ok(())
        }
    }
}

} // verus!

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Bounds {
    /// Borrow the value limits.
    pub fn limits(&self) -> &ValueLimits {
        &self.limits
    }

    /// Poll the cancellation handle and preserve the observed cause.
    #[implements("FR-421-AC-2", "FR-383-AC-1")]
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        result matches Err(stop) ==> stop is Cancelled,
    ))]
    pub fn poll(&self) -> Result<(), Stop> {
        if self.cancel.poll() {
            if let Some(cause) = self.cancel.cause() {
                return Err(Stop::Cancelled { cause });
            }
        }
        Ok(())
    }

    /// Check an exact size of the named value dimension against its bound.
    ///
    /// Admits a size at or below the bound; a larger size is refused with
    /// [`Stop::ValueLimit`] carrying the kind, the bound and the exact size.
    /// [`LimitKind::LiveOccurrences`] is a session limit that these bounds do
    /// not hold, so it is always refused with bound `0`.
    #[implements("FR-359-AC-1", "FR-359-AC-2")]
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        result == self.check_projection(kind, Needed::Exact(size)),
        result matches Err(stop) ==> stop is ValueLimit,
    ))]
    pub fn check(&self, kind: LimitKind, size: u64) -> Result<(), Stop> {
        self.check_needed(kind, Needed::Exact(size))
    }

    /// Check a known exact size or decisive lower bound.
    #[implements("FR-359-AC-4", "FR-412-AC-1")]
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        result == self.check_projection(kind, needed),
        result matches Err(stop) ==> stop is ValueLimit,
    ))]
    pub(crate) fn check_needed(&self, kind: LimitKind, needed: Needed) -> Result<(), Stop> {
        let bound = match kind {
            LimitKind::IntegerBits => self.limits.integer_bits,
            LimitKind::DecimalDigits => self.limits.decimal_digits,
            LimitKind::ScaleExpansion => self.limits.scale_expansion,
            LimitKind::TextInputBytes => self.limits.text_input_bytes,
            LimitKind::TextScalars => self.limits.text_scalars,
            LimitKind::NormalizedScalars => self.limits.normalized_scalars,
            LimitKind::UnitEdges => self.limits.unit_edges,
            LimitKind::ValueOccurrences => self.limits.value_occurrences,
            // Bounds holds no session limit, so nothing is admitted against it.
            LimitKind::LiveOccurrences => {
                return Err(Stop::ValueLimit {
                    limit: kind,
                    bound: 0,
                    needed,
                });
            }
        };
        if needed.exceeds(bound) {
            return Err(Stop::ValueLimit {
                limit: kind,
                bound,
                needed,
            });
        }
        Ok(())
    }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Bounds {
    #[cfg_attr(verus_keep_ghost, verus_spec(ensures
        final(traversal).cancel_scope() == Some(self.cancel_scope_identity()),
    ))]
    pub(crate) fn observe_cancel<E>(
        &self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) {
        traversal.observe(self.cancel.clone());
    }

    /// Apply the value dimensions that are simultaneously known at a boundary.
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures requests.admission_result(self, result)))]
    pub(crate) fn admit(&self, requests: SizeChecks) -> Result<(), Stop> {
        let mut index = 0;
        #[cfg_attr(verus_keep_ghost, verus_spec(
            invariant index <= 8, requests.passed_prefix(self, index as nat),
            decreases 8 - index,
        ))]
        while index < LimitKind::ALL.len() {
            let kind = LimitKind::ALL[index];
            if let Some(needed) = requests.sizes[index] {
                if let Err(stop) = self.check_needed(kind, needed) {
                    #[cfg(verus_keep_ghost)]
                    proof! {
                        assert(requests.check_at(self, index as nat) == Err(stop));
                        assert(exists|i: nat| {
                            &&& i < 8
                            &&& requests.passed_prefix(self, i)
                            &&& requests.check_at(self, i) == Err(stop)
                        }) by { assert((index as nat) < 8); }
                    }
                    return Err(stop);
                }
            }
            index += 1;
        }
        Ok(())
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        final(traversal).cancel_scope() == Some(self.cancel_scope_identity()),
        result is Ok ==> requests.check_at(self, 7) == Ok(()),
        match result {
            Ok(()) => requests.admission_result(self, Ok(())),
            Err(crate::operation_result::Failure::Semantic(stop)) => requests.admission_result(self, Err(stop))
                && (stop is Cancelled || stop is ValueLimit),
            Err(crate::operation_result::Failure::Access(_)) => false,
        },
    ))]
    pub(crate) fn admit_with_traversal<E>(
        &self,
        requests: SizeChecks,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<(), crate::operation_result::Failure<E>> {
        self.observe_cancel(traversal);
        match self.admit(requests) {
            Ok(()) => Ok(()),
            Err(stop) => Err(crate::operation_result::Failure::Semantic(stop)),
        }
    }
}

/// A fixed set of simultaneously known semantic dimensions. These values are
/// checked once and discarded at their operation boundary.
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct SizeChecks {
    sizes: [Option<Needed>; LimitKind::ALL.len()],
}

#[cfg(verus_keep_ghost)]
verus! {

impl SizeChecks {
    pub(crate) closed spec fn entries(&self) -> Seq<Option<Needed>> {
        self.sizes@
    }

    pub(crate) open spec fn check_at(&self, bounds: &Bounds, index: nat) -> Result<(), Stop> {
        match self.entries()[index as int] {
            Some(needed) => bounds.check_projection(LimitKind::ALL[index as int], needed),
            None => Ok(()),
        }
    }

    closed spec fn passed_prefix(&self, bounds: &Bounds, end: nat) -> bool
        decreases end,
    {
        if end == 0 {
            true
        } else {
            self.passed_prefix(bounds, (end - 1) as nat)
                && self.check_at(bounds, (end - 1) as nat) == Ok(())
        }
    }

    pub(crate) closed spec fn admission_result(&self, bounds: &Bounds, result: Result<(), Stop>) -> bool {
        match result {
            Ok(()) => self.passed_prefix(bounds, 8),
            Err(stop) => stop is Cancelled || (stop is ValueLimit && exists|index: nat| {
                &&& index < 8
                &&& self.passed_prefix(bounds, index)
                &&& self.check_at(bounds, index) == Err(stop)
            }),
        }
    }
}

} // verus!

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl SizeChecks {
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        result.entries() == Seq::new(8, |_: int| None),
    ))]
    pub(crate) fn new() -> Self {
        Self {
            sizes: [None; LimitKind::ALL.len()],
        }
    }
}

impl SizeChecks {
    pub(crate) fn one(kind: LimitKind, amount: u64) -> Self {
        Self::new().size(kind, amount)
    }

    pub(crate) fn two(first: (LimitKind, u64), second: (LimitKind, u64)) -> Self {
        Self::new().size(first.0, first.1).size(second.0, second.1)
    }

    pub(crate) fn size(mut self, kind: LimitKind, amount: u64) -> Self {
        self.sizes[kind as usize] = Some(Needed::Exact(amount));
        self
    }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl SizeChecks {
    #[cfg_attr(verus_keep_ghost, verus_spec(result =>
        requires kind != LimitKind::LiveOccurrences,
        ensures
            exists|index: int| {
                &&& 0 <= index < 8
                &&& LimitKind::ALL[index] == kind
                &&& result.entries() == self.entries().update(index, Some(match amount.inline_u64() {
                    Some(amount) => Needed::Exact(amount),
                    None => Needed::Unrepresentable,
                }))
            },
            kind == LimitKind::ValueOccurrences ==> result.entries()[7] == Some(match amount.inline_u64() {
                Some(amount) => Needed::Exact(amount),
                None => Needed::Unrepresentable,
            }),
    ))]
    pub(crate) fn exact_size(mut self, kind: LimitKind, amount: crate::Integer) -> Self {
        let index = kind.index();
        self.sizes[index] = Some(match amount.to_u64() {
            Some(amount) => Needed::Exact(amount),
            None => Needed::Unrepresentable,
        });
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ix_trace_rs::trace;

    fn fixture() -> Bounds {
        Bounds::new(
            ValueLimits {
                integer_bits: 1,
                decimal_digits: 2,
                scale_expansion: 3,
                text_input_bytes: 4,
                text_scalars: 5,
                normalized_scalars: 6,
                unit_edges: 7,
                value_occurrences: 8,
            },
            Cancel::new(),
        )
    }

    #[test]
    #[trace("TC-907", "FR-359-AC-1", "FR-359-AC-2", "FR-359-AC-4")]
    fn all_value_dimensions_admit_exact_fit_and_reject_one_over() {
        let bounds = fixture();
        for (kind, bound) in LimitKind::ALL.into_iter().zip(1..=8) {
            for context in [&bounds, &bounds.clone()] {
                assert_eq!(context.check(kind, bound), Ok(()));
                assert_eq!(
                    context.check(kind, bound + 1),
                    Err(Stop::ValueLimit {
                        limit: kind,
                        bound,
                        needed: Needed::Exact(bound + 1)
                    })
                );
                assert_eq!(
                    context.check_needed(kind, Needed::AtLeast(bound + 1)),
                    Err(Stop::ValueLimit {
                        limit: kind,
                        bound,
                        needed: Needed::AtLeast(bound + 1)
                    })
                );
                assert_eq!(
                    context.check_needed(kind, Needed::Unrepresentable),
                    Err(Stop::ValueLimit {
                        limit: kind,
                        bound,
                        needed: Needed::Unrepresentable
                    })
                );
            }
        }
    }

    #[test]
    #[trace("TC-907", "FR-359-AC-5", "FR-421-AC-2")]
    fn entry_cancellation_and_dimension_order_are_deterministic() {
        let bounds = fixture();
        let request = || SizeChecks::two((LimitKind::TextScalars, 6), (LimitKind::IntegerBits, 2));
        assert_eq!(
            bounds.admit(request()),
            Err(Stop::ValueLimit {
                limit: LimitKind::IntegerBits,
                bound: 1,
                needed: Needed::Exact(2)
            })
        );
        bounds.cancel().cancel(CancelCause::Deadline);
        assert_eq!(
            bounds.admit(request()),
            Err(Stop::Cancelled {
                cause: CancelCause::Deadline
            })
        );
    }
    #[test]
    #[trace("FR-368-AC-1", "FR-388-AC-1", "FR-412-AC-1", "TC-907")]
    fn eight_value_dimensions_are_closed_and_session_count_is_separate() {
        let expected = [
            (LimitKind::IntegerBits, "integer_bits"),
            (LimitKind::DecimalDigits, "decimal_digits"),
            (LimitKind::ScaleExpansion, "scale_expansion"),
            (LimitKind::TextInputBytes, "text_input_bytes"),
            (LimitKind::TextScalars, "text_scalars"),
            (LimitKind::NormalizedScalars, "normalized_scalars"),
            (LimitKind::UnitEdges, "unit_edges"),
            (LimitKind::ValueOccurrences, "value_occurrences"),
        ];
        assert_eq!(LimitKind::ALL, expected.map(|(kind, _)| kind));
        for (kind, spelling) in expected {
            assert_eq!(kind.as_str(), spelling);
            assert_eq!(LimitKind::from_code(spelling), Some(kind));
        }
        assert_eq!(LimitKind::LiveOccurrences.as_str(), "live_occurrences");
        assert!(!LimitKind::ALL.contains(&LimitKind::LiveOccurrences));
        assert_eq!(LimitKind::from_code("live_occurrences"), None);
        assert_eq!(LimitKind::from_code("integer_bits "), None);
        assert_eq!(LimitKind::from_code("work_units"), None);
        assert_eq!(LimitKind::from_code("result_units"), None);
    }

    #[test]
    #[trace("FR-383-AC-1", "FR-421-AC-2", "TC-969")]
    fn a_clone_cancels_the_original_bounds_handle_once() {
        let bounds = fixture();
        let handle = bounds.cancel().clone();
        assert_eq!(bounds.poll(), Ok(()));
        handle.cancel(CancelCause::Requested);
        bounds.cancel().cancel(CancelCause::Deadline);
        assert_eq!(
            bounds.poll(),
            Err(Stop::Cancelled {
                cause: CancelCause::Requested
            })
        );
        assert_eq!(handle.tripped(), Some(CancelCause::Requested));
    }
}
