// SPDX-License-Identifier: AGPL-3.0-or-later
//! Kernel outcomes: `Outcome<T>`, `Undefined`, `Refusal`, `Stop`.
//!
//! A false Boolean is a completed value, never a refusal. `requires-bound`
//! and `unsupported` are per-item provider dispositions, not evaluator
//! outcomes, so they have no variant here.
//!
//! The kernel `Refusal` carries only its own typed cause. A cause whose payload
//! is not a kernel type has no variant here:
//!
//! - a closed cause set for a `pre(..)` anchor mismatch is an evaluator concept,
//!   not a kernel one.
//! - a model-query refusal carries the caller's diagnostic catalog code; the
//!   catalog code and category stay out of the kernel, which names its own
//!   codes.
//!
//! The category-mapping table and the family outcome and result types that union
//! several evaluators' outcomes into one reported shape are layered on top of
//! this and are not kernel.
//!
//! `Undefined::PreconditionFalse` has no variant here. Choosing among several
//! redefinition candidates by the receiver's most-specific runtime type is family
//! dispatch, and family causes are never kernel causes: resolving *which*
//! candidate linked, and reporting that its precondition evaluated false, is the
//! caller's concept, layered on top of this module the same way the
//! category-mapping table above is. Retyping the selected candidate to
//! `EffectiveId` would still leave a dispatch-resolution cause in the kernel's
//! closed `Undefined` set, so the variant is omitted, not retyped.

pub(crate) use crate::bounds::Stop;
use crate::collection::{CardinalityBound, CollectionKind};
use crate::comparison::IllTypedCause;
use crate::decimal::DecimalType;
use crate::division::DivisionMember;
use crate::identity::UniverseId;
use crate::ieee::{IeeeFlags, IeeeWidth};
use crate::integer::IntegerInterval;
use crate::quantity::QuantityResultInterval;
use crate::rational::RationalDomain;
use crate::text::TextType;
use alloc::boxed::Box;
use ix_trace_rs::implements;

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

/// Either a completed value or a typed stop.
///
/// filament:canonical
#[derive(Clone, Debug, Eq, PartialEq)]
#[must_use]
pub enum Outcome<T> {
    /// A completed value. `T` itself carries any typed loss where the
    /// operation has one (e.g. `DecimalResult::loss`); `Outcome` does not
    /// separately carry [`crate::Location`]/[`crate::Origin`] provenance -- nothing in this crate
    /// wires the two together: a caller that wants a completed value's
    /// occurrence provenance holds it itself, the way a call locus is
    /// already the caller's own concept.
    Completed(T),
    /// The operation stopped before producing a value.
    Stopped(Stop),
}

impl<T> Outcome<T> {
    /// The completed value, if any.
    pub fn completed(self) -> Option<T> {
        match self {
            Self::Completed(value) => Some(value),
            Self::Stopped(_) => None,
        }
    }
}

#[cfg(verus_keep_ghost)]
verus! {

impl<T> Outcome<T> {
    pub(crate) open spec fn from_stop_projection(result: Result<T, Stop>) -> Self {
        match result {
            Ok(value) => Self::Completed(value),
            Err(stop) => Self::Stopped(stop),
        }
    }
}

} // verus!

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl<T> Outcome<T> {
    #[cfg_attr(verus_keep_ghost, verus_spec(outcome => ensures
        outcome == Self::from_stop_projection(result)
    ))]
    pub(crate) fn from_stop(result: Result<T, Stop>) -> Self {
        match result {
            Ok(value) => Self::Completed(value),
            Err(reason) => Self::Stopped(reason),
        }
    }
}

impl<T> Outcome<T> {
    pub(crate) fn into_stop(self) -> Result<T, Stop> {
        match self {
            Self::Completed(value) => Ok(value),
            Self::Stopped(reason) => Err(reason),
        }
    }
}

/// Why an operation is undefined.
///
/// filament:canonical
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum Undefined {
    /// A divisor is (normalized) zero.
    DivisionByZero,
    /// An IEEE NaN or infinity has no exact value.
    IeeeNotFinite,
    /// `reduce` over an empty collection has no value. Only direct kernel
    /// evaluation of an unlinked expression can meet it.
    EmptyReduction,
    /// `value(e)` of `none`. Only direct kernel evaluation of an unlinked
    /// expression can meet it.
    NoneValue,
    /// An index obligation is unmet, so the element does not exist. Only
    /// direct kernel evaluation of an unlinked expression can meet it; FSL
    /// writes this reason as `no-element`.
    NoElement,
    /// A `sum<N>` seed or running total is not a member of `N`'s domain, so
    /// the fold has no value in `N` (QSpec FR-145). It names no catalog
    /// undefined reason and builds no record. Only a `sum` checked under
    /// `CheckMode::Kernel` can meet it.
    SumOutOfDomain,
    /// A text-to-number conversion has text that is not a number for its target;
    /// this is the FSpec reason `malformed-number`.
    MalformedNumber {
        /// Zero-based scalar position in the spelling read by the scanner.
        /// A failure at end of input uses the spelling's scalar count.
        scalar_index: u64,
    },
}

/// The closed internal-fault causes shared by checked kernel operations,
/// runtime checking residue, shared semantic values and generated checked
/// oracles (FR-369).
/// These are never catalog refusal codes or caller-supplied messages.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum CheckedInvariantCause {
    /// An opaque admitted native operation breached its certified capacity.
    NativeIntegerCapacityBreach,
    /// An evaluated collection element is outside its declared type.
    CollectionElementNotAdmitted,
    /// A deferred composite result is outside its declared type.
    DeferredResultNotAdmitted,
    /// A collection member has no canonical ordering key.
    CanonicalKeyUnavailable,
    /// A refused division member requires a bounded integer domain.
    BoundedDivisionExpected,
    /// Equality reached collections of different kinds.
    CollectionKindMismatch,
    /// The kernel cannot resolve equality of two populations.
    PopulationPair,
    /// Equality reached incompatible value kinds.
    ValueKindMismatch,
    /// A checked call names no known function.
    UnknownCheckedFunction,
    /// An expression was checked against another package.
    ForeignCheckedExpression,
    /// A checked package was entered again while one of its bodies was active.
    PackageReentry,
    /// A checked equality schedule received another value shape.
    EqualityScheduleMismatch,
    /// A scheduled comparator refused after checking.
    ScheduledComparisonRefused {
        /// The original kernel-owned comparison cause.
        cause: IllTypedCause,
    },
    /// A completed equality operand is outside its checked source type.
    EqualityOperandSourceNotAdmitted,
    /// An equality conversion to integer received a nonintegral decimal.
    EqualityOperandNonIntegralDecimal,
    /// A checked equality quantity conversion refused after checking.
    EqualityQuantityConversionRejected {
        /// The original kernel-owned quantity-conversion cause.
        cause: IllTypedCause,
    },
    /// An exact equality quantity conversion returned decimal or integer placement.
    EqualityQuantityNonExactPlacement,
    /// An equality conversion received an incompatible source, target or value shape.
    EqualityConversionShapeMismatch,
    /// A converted equality operand is outside its checked target type.
    EqualityOperandTargetNotAdmitted,
    /// A checked equality quantity's unit could not be resolved.
    EqualityUnitUnresolved,
    /// A checked equality enum operand's variant could not be resolved.
    EqualityEnumVariantUnresolved,
    /// Scale-zero placement retained a value other than an integer.
    ExpectedIntegerPlacement,
    /// A generated body received the wrong argument count or shape.
    GeneratedArgumentShapeMismatch,
    /// A generated equality operand has an unsupported kind.
    GeneratedOperandKindUnsupported,
    /// A generated function's completed value is not admitted by its selected
    /// callable's checker-issued result type: QSV `admits` returned `Ok(false)`.
    /// An undecided QSV failure or an exhaustive outcome adapter is not this cause.
    /// The generated body retains this typed payload at its result occurrence;
    /// it does not replace the check with a body/scheduler `InternalFault`.
    GeneratedUnexpectedOutcome,
    /// Generated integer bounds did not form a nonempty interval.
    GeneratedIntervalInvalid,
    /// A generated function's genuine owner-declaration environment constructor
    /// returned exactly `Refused(InvalidDeclaration)` before body work.
    /// Resource failures and undecided membership retain their separate typed path.
    GeneratedEnvironmentRejected,
    /// A generated comparison type failed checking.
    GeneratedTypeCheckRejected {
        /// The original kernel-owned type-check cause.
        cause: IllTypedCause,
    },
    /// A generated equality failed checking.
    GeneratedEqualityCheckRejected {
        /// The original kernel-owned equality-check cause.
        cause: IllTypedCause,
    },
    /// A generated oracle could not reconstruct a declared type.
    GeneratedDescriptorReconstructionFailed,
}

/// Why a defined result is refused. Refusals never carry the refused value.
///
/// Each value refusal carries the declared target domain, carrier, or IEEE
/// width its catalog record renders, so the record is built
/// from the variant and never from a message. Bigint domains and the node
/// carried by each `UniverseId` are boxed, which keeps `Refusal` small; it is
/// `Clone`, not `Copy`.
///
/// filament:canonical
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Refusal {
    /// Strict `exact` rounding would discard a nonzero digit.
    InexactDecimal {
        /// The declared target the value was placed at.
        target: InexactTarget,
    },
    /// A carried quantity conversion would discard a nonzero digit under its
    /// `exact` carrier mode.
    InexactConversion {
        /// The declared carrier of the carried-quantity target.
        target: InexactTarget,
    },
    /// The normalized decimal coefficient is outside the target domain.
    DecimalOutOfDomain {
        /// The declared `Decimal[..]` target.
        target: crate::StorageBox<DecimalType>,
    },
    /// The member `div` or `rem` exposes is outside the consumer domain.
    DivisionOutOfDomain {
        /// The bounded consumer's `Int[..]` domain.
        domain: crate::StorageBox<IntegerInterval>,
        /// Which member was exposed and outside.
        member: DivisionMember,
    },
    /// The Euclidean `mod` remainder is outside the consumer domain.
    ModuloOutOfDomain {
        /// The bounded consumer's `Int[..]` domain.
        domain: crate::StorageBox<IntegerInterval>,
    },
    /// The profile length (scalars, or bytes for `binary-utf8`) is outside
    /// the declared `Text[min,max; profile]` bounds.
    TextLengthOutOfDomain {
        /// The declared text type.
        target: TextType,
    },
    /// An exact conversion or arithmetic result is outside the target
    /// integer domain.
    IntegerOutOfDomain {
        /// The target `Int[..]` domain.
        target: crate::StorageBox<IntegerInterval>,
    },
    /// An exact rational arithmetic result is outside its `Rational[..]`
    /// result domain.
    RationalOutOfDomain {
        /// The `Rational[..]` result domain.
        target: crate::StorageBox<RationalDomain>,
    },
    /// An exact converted quantity is outside its inclusive result interval.
    BoundedQuantityOutOfDomain {
        /// The target unit and exact inclusive magnitudes.
        target: crate::StorageBox<QuantityResultInterval>,
    },
    /// Strict IEEE `exact` found an inexact, overflowing or tiny-and-inexact
    /// result; only its would-be flags are reported, never rounded bits.
    IeeeNotExact {
        /// The result width.
        target: IeeeWidth,
        /// The flags the rounded result would have raised.
        would_be: IeeeFlags,
    },
    /// A NaN payload does not fit the explicit conversion's target width.
    IeeeNanPayloadNotRepresentable {
        /// The conversion's target width.
        target: IeeeWidth,
        /// The conversion's source width.
        source: IeeeWidth,
    },
    /// An exact rational converted from an IEEE value is outside the
    /// `Rational[..]` target domain.
    IeeeRationalOutOfDomain {
        /// The grammar-named `Rational[..]` conversion target.
        target: crate::StorageBox<RationalDomain>,
    },
    /// A comparison met two references of different universes: code
    /// `foreign_reference`, cause `foreign-universe`. `required` is the universe
    /// already in force, `supplied` the one tested against it: for a bare
    /// equality (`plan_pairs(left, right)`, `equality.rs`), that is the left
    /// operand's universe and the right's, since equality has no "binding"
    /// side and the raise site's operand order settles which is which; for
    /// membership (`collection.rs`'s `member_equal_stop`, both `Contains`
    /// and collection construction's dedup), that is the already-retained
    /// member's or collection's own universe, not the probed candidate's.
    ForeignReference {
        /// The universe already in force.
        required: UniverseId,
        /// The universe tested against it.
        supplied: UniverseId,
    },
    /// A formed collection's bound count is outside its declared bound; no
    /// collection is materialized.
    CardinalityOutOfBound {
        /// Which side of the bound is violated.
        violation: BoundViolation,
        /// The collection kind of the declared type.
        kind: CollectionKind,
        /// The declared inclusive bound.
        bound: CardinalityBound,
        /// The formed bound count: occurrences for a sequence or bag,
        /// members for a set or ordered set.
        count: u64,
    },
    /// A checked-program invariant failed during evaluation; unreachable
    /// for an admitted program.
    CheckedInvariant {
        /// The precise checked failure, never a catalog cause.
        cause: CheckedInvariantCause,
    },
}

impl Refusal {
    /// The catalog `refused { code }` spelling, `None` only for
    /// `CheckedInvariant`, which is an internal fault and never a refusal
    /// record. The kernel names its own codes; a caller maps them to
    /// its own catalog.
    pub fn code(&self) -> Option<&'static str> {
        match self {
            Self::InexactDecimal { .. } => Some("inexact_decimal"),
            Self::InexactConversion { .. } => Some("inexact_conversion"),
            Self::DecimalOutOfDomain { .. } => Some("decimal_out_of_domain"),
            Self::DivisionOutOfDomain { .. } => Some("division_out_of_domain"),
            Self::ModuloOutOfDomain { .. } => Some("modulo_out_of_domain"),
            Self::TextLengthOutOfDomain { .. } => Some("text_length_out_of_domain"),
            Self::IntegerOutOfDomain { .. } => Some("integer_out_of_domain"),
            Self::RationalOutOfDomain { .. } => Some("rational_out_of_domain"),
            Self::BoundedQuantityOutOfDomain { .. } => Some("rational_out_of_domain"),
            Self::IeeeNotExact { .. } => Some("ieee_not_exact"),
            Self::IeeeNanPayloadNotRepresentable { .. } => {
                Some("ieee_nan_payload_not_representable")
            }
            Self::IeeeRationalOutOfDomain { .. } => Some("ieee_rational_out_of_domain"),
            Self::ForeignReference { .. } => Some("foreign_reference"),
            Self::CardinalityOutOfBound { .. } => Some("cardinality_out_of_bound"),
            Self::CheckedInvariant { .. } => None,
        }
    }

    /// The closed cause tag its code's catalog row gives, `None` only for
    /// `CheckedInvariant`.
    pub fn cause(&self) -> Option<&'static str> {
        match self {
            Self::InexactDecimal { .. } => Some("nonzero-discarded-digit"),
            Self::InexactConversion { .. } => Some("inexact-conversion"),
            Self::DecimalOutOfDomain { .. }
            | Self::ModuloOutOfDomain { .. }
            | Self::TextLengthOutOfDomain { .. }
            | Self::IntegerOutOfDomain { .. }
            | Self::RationalOutOfDomain { .. }
            | Self::BoundedQuantityOutOfDomain { .. }
            | Self::IeeeRationalOutOfDomain { .. } => Some("outside-domain"),
            Self::DivisionOutOfDomain { member, .. } => Some(match member {
                DivisionMember::Quotient => "quotient-outside-domain",
                DivisionMember::Remainder => "remainder-outside-domain",
            }),
            Self::IeeeNotExact { .. } => Some("rounding-required"),
            Self::IeeeNanPayloadNotRepresentable { .. } => Some("payload-exceeds-target"),
            Self::ForeignReference { .. } => Some("foreign-universe"),
            Self::CardinalityOutOfBound { violation, .. } => Some(violation.as_str()),
            Self::CheckedInvariant { .. } => None,
        }
    }
}

/// The declared target carried by an exact-placement refusal.
///
/// `InexactDecimal` uses this to report its Decimal or integer placement
/// target. `InexactConversion` uses it to report the Decimal or Int carrier
/// of the carried-quantity target.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum InexactTarget {
    /// A declared `Decimal[lo, hi; smin, smax]` target or carrier.
    Decimal(crate::StorageBox<DecimalType>),
    /// An integer target (scale zero), rendered as its declared `Int[lo, hi]`
    /// domain or carrier.
    Integer(crate::StorageBox<IntegerInterval>),
}

impl InexactTarget {
    /// Place an integer target: copy `interval` under the caller's bounds and
    /// live storage and retain it in its own shared allocation.
    ///
    /// # Errors
    /// Returns the cancellation, integer-bits, storage-limit or allocation
    /// stop; a refusal retains nothing.
    #[implements("FR-418-AC-2", "FR-418-AC-15", "FR-418-AC-26")]
    pub fn integer(
        interval: &IntegerInterval,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, Stop> {
        let copy = crate::value_traversal::bounded(bounds, storage, |traversal| {
            crate::operation_result::split((|| {
                bounds.poll()?;
                for endpoint in [interval.lower(), interval.upper()] {
                    bounds.check(crate::LimitKind::IntegerBits, endpoint.magnitude_bits())?;
                }
                Ok(interval.copy_with_traversal(traversal)?)
            })())
        })?;
        crate::StorageBox::admitted(copy, bounds, storage).map(Self::Integer)
    }
}

/// The side of a cardinality bound a formed collection violates.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum BoundViolation {
    /// `below-minimum`.
    BelowMinimum,
    /// `above-maximum`.
    AboveMaximum,
}

impl BoundViolation {
    /// The cause tag.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BelowMinimum => "below-minimum",
            Self::AboveMaximum => "above-maximum",
        }
    }
}

#[cfg(test)]
mod tests {
    use ix_trace_rs::trace;

    use super::*;

    /// `Outcome::completed` returns the
    /// value for `Completed` and `None` for every other variant --
    /// the typed stopped outcomes are each exercised, not just
    /// `Undefined` as before.

    /// TC-962: malformed text-to-number input has its own
    /// undefined reason and is not a completed, refused or incomplete outcome.
    #[trace("TC-962", "FR-414-AC-1")]
    #[test]
    fn tc_962_malformed_number_is_a_distinct_undefined_reason() {
        let reason = Undefined::MalformedNumber { scalar_index: 2 };
        let outcome = Outcome::<i32>::Stopped(crate::Stop::Semantic(
            crate::SemanticStop::Undefined(reason.clone()),
        ));

        assert_eq!(reason.clone(), reason);
        assert_ne!(reason, Undefined::DivisionByZero);
        assert_ne!(reason, Undefined::IeeeNotFinite);
        assert_ne!(reason, Undefined::EmptyReduction);
        assert_ne!(reason, Undefined::NoneValue);
        assert_ne!(reason, Undefined::NoElement);
        assert_ne!(reason, Undefined::SumOutOfDomain);
        assert_ne!(reason, Undefined::MalformedNumber { scalar_index: 0 });
        assert!(matches!(
            outcome,
            Outcome::Stopped(crate::Stop::Semantic(crate::SemanticStop::Undefined(
                Undefined::MalformedNumber { scalar_index: 2 }
            )))
        ));
        assert_eq!(outcome.completed(), None);
    }

    /// TC-428 (FR-096-AC-8): every catalogued kernel refusal returns the
    /// code and cause of its row. The public carrier tests cover every
    /// checked-invariant cause's separate `None` mapping.
    #[trace("TC-428", "FR-096-AC-8", "FR-497-AC-7")]
    #[test]
    fn tc_428_every_record_building_refusal_names_code_and_cause() {
        use crate::integer::Integer;
        use crate::text::TextProfile;

        let interval =
            || crate::StorageBox::new(IntegerInterval::spanning(Integer::zero(), Integer::one()));
        let rational = || {
            crate::StorageBox::new(
                RationalDomain::new(
                    IntegerInterval::spanning(Integer::zero(), Integer::one()),
                    IntegerInterval::spanning(Integer::one(), Integer::one()),
                )
                .unwrap(),
            )
        };
        let decimal = || {
            crate::StorageBox::new(
                DecimalType::new(
                    Integer::zero(),
                    Integer::one(),
                    0,
                    0,
                    crate::decimal::RoundingMode::Exact,
                )
                .unwrap(),
            )
        };
        let member = |member| Refusal::DivisionOutOfDomain {
            domain: interval(),
            member,
        };
        let universe = UniverseId::fixture(0);
        let cases: [(Refusal, &str, &str); 16] = [
            (
                Refusal::InexactDecimal {
                    target: InexactTarget::Integer(interval()),
                },
                "inexact_decimal",
                "nonzero-discarded-digit",
            ),
            (
                Refusal::InexactConversion {
                    target: InexactTarget::Integer(interval()),
                },
                "inexact_conversion",
                "inexact-conversion",
            ),
            (
                Refusal::InexactConversion {
                    target: InexactTarget::Decimal(decimal()),
                },
                "inexact_conversion",
                "inexact-conversion",
            ),
            (
                Refusal::DecimalOutOfDomain { target: decimal() },
                "decimal_out_of_domain",
                "outside-domain",
            ),
            (
                member(DivisionMember::Quotient),
                "division_out_of_domain",
                "quotient-outside-domain",
            ),
            (
                member(DivisionMember::Remainder),
                "division_out_of_domain",
                "remainder-outside-domain",
            ),
            (
                Refusal::ModuloOutOfDomain { domain: interval() },
                "modulo_out_of_domain",
                "outside-domain",
            ),
            (
                Refusal::TextLengthOutOfDomain {
                    target: TextType::new(1, 8, TextProfile::Nfc).unwrap(),
                },
                "text_length_out_of_domain",
                "outside-domain",
            ),
            (
                Refusal::IntegerOutOfDomain { target: interval() },
                "integer_out_of_domain",
                "outside-domain",
            ),
            (
                Refusal::RationalOutOfDomain { target: rational() },
                "rational_out_of_domain",
                "outside-domain",
            ),
            (
                Refusal::IeeeNotExact {
                    target: IeeeWidth::Binary32,
                    would_be: IeeeFlags::EMPTY,
                },
                "ieee_not_exact",
                "rounding-required",
            ),
            (
                Refusal::IeeeNanPayloadNotRepresentable {
                    target: IeeeWidth::Binary32,
                    source: IeeeWidth::Binary64,
                },
                "ieee_nan_payload_not_representable",
                "payload-exceeds-target",
            ),
            (
                Refusal::IeeeRationalOutOfDomain { target: rational() },
                "ieee_rational_out_of_domain",
                "outside-domain",
            ),
            (
                Refusal::ForeignReference {
                    required: universe.clone(),
                    supplied: universe,
                },
                "foreign_reference",
                "foreign-universe",
            ),
            (
                Refusal::CardinalityOutOfBound {
                    violation: BoundViolation::AboveMaximum,
                    kind: CollectionKind::Sequence,
                    bound: CardinalityBound::new(0, 1).unwrap(),
                    count: 2,
                },
                "cardinality_out_of_bound",
                "above-maximum",
            ),
            (
                Refusal::CardinalityOutOfBound {
                    violation: BoundViolation::BelowMinimum,
                    kind: CollectionKind::Sequence,
                    bound: CardinalityBound::new(1, 2).unwrap(),
                    count: 0,
                },
                "cardinality_out_of_bound",
                "below-minimum",
            ),
        ];
        for (refusal, code, cause) in cases {
            assert_eq!(refusal.code(), Some(code), "{refusal:?}");
            assert_eq!(refusal.cause(), Some(cause), "{refusal:?}");
        }

        let refusal = Refusal::InexactConversion {
            target: InexactTarget::Integer(interval()),
        };
        assert_eq!(
            Outcome::<()>::from_stop(Err(Stop::Semantic(crate::SemanticStop::Refused(
                refusal.clone()
            )))),
            Outcome::Stopped(crate::Stop::Semantic(crate::SemanticStop::Refused(refusal)))
        );
    }

    /// Bounded quantity and plain rational refusals share the catalog code
    /// while retaining distinct typed target domains.
    #[trace("TC-942", "FR-395-AC-2", "FR-395-AC-3")]
    #[test]
    fn bounded_quantity_refusal_preserves_plain_rational_refusal() {
        use crate::integer::Integer;
        use crate::quantity::QuantityResultInterval;
        use crate::rational::Rational;

        let bound = Rational::from_integer(Integer::one());
        let quantity = Refusal::BoundedQuantityOutOfDomain {
            target: crate::StorageBox::new(QuantityResultInterval::new(
                crate::identity::UnitId::declared(crate::node::NodeKey::fixture(1)),
                bound.neg(),
                bound,
            )),
        };
        assert_eq!(quantity.code(), Some("rational_out_of_domain"));
        assert_eq!(quantity.cause(), Some("outside-domain"));

        let domain = RationalDomain::new(
            IntegerInterval::spanning(Integer::from(-1_i64), Integer::one()),
            IntegerInterval::spanning(Integer::one(), Integer::one()),
        )
        .expect("positive denominators");
        let plain = Refusal::RationalOutOfDomain {
            target: crate::StorageBox::new(domain.clone()),
        };
        assert!(matches!(&plain, Refusal::RationalOutOfDomain { target } if **target == domain));
        assert_eq!(plain.code(), Some("rational_out_of_domain"));
        assert_eq!(plain.cause(), Some("outside-domain"));
    }

    /// A placed integer target retains its interval, refuses a storage budget
    /// one byte under the smallest fit, and refuses an integer-bits bound the
    /// interval exceeds.
    #[trace("TC-909", "FR-418-AC-26")]
    #[test]
    fn integer_target_placement_is_bounded() {
        let limits = |integer_bits| crate::ValueLimits {
            integer_bits,
            decimal_digits: u64::MAX,
            scale_expansion: u64::MAX,
            text_input_bytes: u64::MAX,
            text_scalars: u64::MAX,
            normalized_scalars: u64::MAX,
            unit_edges: u64::MAX,
            value_occurrences: u64::MAX,
        };
        let bounds = |integer_bits| crate::Bounds::new(limits(integer_bits), crate::Cancel::new());
        let storage = |bytes| crate::StorageBudget::new(crate::StorageClass::Workspace, bytes);
        let interval = IntegerInterval::spanning(
            crate::Integer::from(-1_000_i64),
            crate::Integer::from(1_000_i64),
        );
        let fit = (0..4096_u64)
            .find(|bytes| {
                InexactTarget::integer(&interval, &bounds(u64::MAX), &storage(*bytes)).is_ok()
            })
            .expect("a small budget fits");
        let InexactTarget::Integer(placed) =
            InexactTarget::integer(&interval, &bounds(u64::MAX), &storage(fit)).unwrap()
        else {
            panic!("an integer target");
        };
        assert_eq!(*placed, interval);
        assert!(fit > 0);
        assert!(matches!(
            InexactTarget::integer(&interval, &bounds(u64::MAX), &storage(fit - 1)),
            Err(crate::Stop::Physical(_))
        ));
        let bits = crate::Integer::from(1_000_i64).magnitude_bits();
        assert!(InexactTarget::integer(&interval, &bounds(bits), &storage(fit)).is_ok());
        assert!(matches!(
            InexactTarget::integer(&interval, &bounds(bits - 1), &storage(fit)),
            Err(crate::Stop::ValueLimit {
                limit: crate::LimitKind::IntegerBits,
                ..
            })
        ));
    }
}
