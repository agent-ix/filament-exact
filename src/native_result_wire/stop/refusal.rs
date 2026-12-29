// SPDX-License-Identifier: AGPL-3.0-or-later
//! The checked declarations retained by a native semantic refusal.

use crate::{
    BoundViolation, Bounds, CardinalityBound, CheckedInvariantCause, CollectionKind, DecimalType,
    DivisionMember, IeeeFlag, IeeeFlags, IeeeWidth, IllTypedCause, InexactTarget, IntegerInterval,
    JsonObject, QuantityResultInterval, Rational, RationalDomain, Refusal, RoundingMode,
    StorageBox, StorageBudget, TextProfile, TextType, UnitId, UniverseId,
};

use super::{codec, Count, Input, Invalid, List, Output, Resources, Result, Text, Wire};

unit_wire!(DivisionWire, DivisionMember; Quotient, Remainder);
unit_wire!(ViolationWire, BoundViolation; BelowMinimum, AboveMaximum);
unit_wire!(CollectionWire, CollectionKind; Sequence, Set, Bag, OrderedSet);

unit_wire!(IllTypedWire, IllTypedCause;
    DistinctTextProfiles, DistinctEnumDeclarations, UnorderedEnumOrdering,
    IncompatibleDimensions, AffineUnitArithmetic, DistinctUnits, MalformedDecimalType,
    MalformedBoundedQuantityType, DistinctIeeeWidths, IeeeWithExactOperand,
    IeeeToNonRationalExact, TypeMismatch, OperatorIneligible, AmbiguousLiteral,
);

macro_rules! checked_invariant {
    ($($unit:ident),+; $($typed:ident),+ $(,)?) => {
        wire_enum! {
            enum InvariantWire {
                $($unit,)+
                $($typed { cause: IllTypedWire },)+
            }
        }

        impl From<CheckedInvariantCause> for InvariantWire {
            fn from(value: CheckedInvariantCause) -> Self {
                match value {
                    $(CheckedInvariantCause::$unit => Self::$unit,)+
                    $(CheckedInvariantCause::$typed { cause } => Self::$typed { cause: cause.into() },)+
                }
            }
        }

        impl From<InvariantWire> for CheckedInvariantCause {
            fn from(value: InvariantWire) -> Self {
                match value {
                    $(InvariantWire::$unit => Self::$unit,)+
                    $(InvariantWire::$typed { cause } => Self::$typed { cause: cause.into() },)+
                }
            }
        }
    };
}

checked_invariant!(
    NativeIntegerCapacityBreach, CollectionElementNotAdmitted, DeferredResultNotAdmitted,
    CanonicalKeyUnavailable, BoundedDivisionExpected, CollectionKindMismatch, PopulationPair,
    ValueKindMismatch, UnknownCheckedFunction, ForeignCheckedExpression, PackageReentry,
    EqualityScheduleMismatch, EqualityOperandSourceNotAdmitted,
    EqualityOperandNonIntegralDecimal, EqualityQuantityNonExactPlacement,
    EqualityConversionShapeMismatch, EqualityOperandTargetNotAdmitted, EqualityUnitUnresolved,
    EqualityEnumVariantUnresolved, ExpectedIntegerPlacement, GeneratedArgumentShapeMismatch,
    GeneratedOperandKindUnsupported, GeneratedUnexpectedOutcome, GeneratedIntervalInvalid,
    GeneratedEnvironmentRejected, GeneratedDescriptorReconstructionFailed;
    ScheduledComparisonRefused, EqualityQuantityConversionRejected,
    GeneratedTypeCheckRejected, GeneratedEqualityCheckRejected,
);

/// Serialize a checked invariant cause with its original nested typed detail.
pub fn encode_checked_invariant_cause(
    cause: CheckedInvariantCause,
    bounds: &Bounds,
    storage: &StorageBudget,
) -> Result<JsonObject> {
    Resources { bounds, storage }
        .encode("checked-invariant-cause", || Ok(InvariantWire::from(cause)))
}

/// Reconstruct a checked invariant cause from its canonical native result leaf.
pub fn decode_checked_invariant_cause(
    text: &str,
    bounds: &Bounds,
    storage: &StorageBudget,
) -> Result<CheckedInvariantCause> {
    Resources { bounds, storage }
        .decode::<InvariantWire>("checked-invariant-cause", text)
        .map(Into::into)
}

pub(super) struct RefusalWire(Detail);

impl Wire for RefusalWire {
    fn write(&self, output: &mut Output<'_, '_>) -> codec::Result<()> {
        self.0.write(output)
    }

    fn read(input: &mut Input<'_, '_, '_>) -> codec::Result<Self> {
        Detail::read(input).map(Self)
    }
}

wire_enum! {
    enum Detail {
        InexactDecimal {
            target: TargetWire,
        },
        InexactConversion {
            target: TargetWire,
        },
        DecimalOutOfDomain {
            target: DecimalWire,
        },
        DivisionOutOfDomain {
            domain: IntervalWire,
            member: DivisionWire,
        },
        ModuloOutOfDomain {
            domain: IntervalWire,
        },
        TextLengthOutOfDomain {
            minimum: Count,
            maximum: Count,
            profile: Text,
        },
        IntegerOutOfDomain {
            target: IntervalWire,
        },
        RationalOutOfDomain {
            target: RationalDomainWire,
        },
        BoundedQuantityOutOfDomain {
            target: QuantityWire,
        },
        IeeeNotExact {
            target: Text,
            would_be: List<Text>,
        },
        IeeeNanPayloadNotRepresentable {
            target: Text,
            source: Text,
        },
        IeeeRationalOutOfDomain {
            target: RationalDomainWire,
        },
        ForeignReference {
            required: Text,
            supplied: Text,
        },
        CardinalityOutOfBound {
            violation: ViolationWire,
            collection: CollectionWire,
            minimum: Count,
            maximum: Count,
            count: Count,
        },
        CheckedInvariant {
            cause: InvariantWire,
        },
    }
}

impl RefusalWire {
    pub(super) fn of(value: &Refusal, wire: Resources<'_>) -> Result<Self> {
        Ok(Self(match value {
            Refusal::InexactDecimal { target } => Detail::InexactDecimal {
                target: TargetWire::of(target, wire)?,
            },
            Refusal::InexactConversion { target } => Detail::InexactConversion {
                target: TargetWire::of(target, wire)?,
            },
            Refusal::DecimalOutOfDomain { target } => Detail::DecimalOutOfDomain {
                target: DecimalWire::of(target, wire)?,
            },
            Refusal::DivisionOutOfDomain { domain, member } => Detail::DivisionOutOfDomain {
                domain: IntervalWire::of(domain, wire)?,
                member: (*member).into(),
            },
            Refusal::ModuloOutOfDomain { domain } => Detail::ModuloOutOfDomain {
                domain: IntervalWire::of(domain, wire)?,
            },
            Refusal::TextLengthOutOfDomain { target } => Detail::TextLengthOutOfDomain {
                minimum: Count(target.min()),
                maximum: Count(target.max()),
                profile: wire.text(target.profile().as_str())?,
            },
            Refusal::IntegerOutOfDomain { target } => Detail::IntegerOutOfDomain {
                target: IntervalWire::of(target, wire)?,
            },
            Refusal::RationalOutOfDomain { target } => Detail::RationalOutOfDomain {
                target: RationalDomainWire::of(target, wire)?,
            },
            Refusal::BoundedQuantityOutOfDomain { target } => Detail::BoundedQuantityOutOfDomain {
                target: QuantityWire::of(target, wire)?,
            },
            Refusal::IeeeNotExact { target, would_be } => Detail::IeeeNotExact {
                target: wire.text(target.as_str())?,
                would_be: wire.list(would_be.iter().map(|flag| wire.text(flag.as_str())))?,
            },
            Refusal::IeeeNanPayloadNotRepresentable { target, source } => {
                Detail::IeeeNanPayloadNotRepresentable {
                    target: wire.text(target.as_str())?,
                    source: wire.text(source.as_str())?,
                }
            }
            Refusal::IeeeRationalOutOfDomain { target } => Detail::IeeeRationalOutOfDomain {
                target: RationalDomainWire::of(target, wire)?,
            },
            Refusal::ForeignReference { required, supplied } => Detail::ForeignReference {
                required: wire.node(required.root_type())?,
                supplied: wire.node(supplied.root_type())?,
            },
            Refusal::CardinalityOutOfBound {
                violation,
                kind,
                bound,
                count,
            } => Detail::CardinalityOutOfBound {
                violation: (*violation).into(),
                collection: (*kind).into(),
                minimum: Count(bound.minimum()),
                maximum: Count(bound.maximum()),
                count: Count(*count),
            },
            Refusal::CheckedInvariant { cause } => Detail::CheckedInvariant {
                cause: (*cause).into(),
            },
        }))
    }

    pub(super) fn read(self, wire: Resources<'_>) -> Result<Refusal> {
        Ok(match self.0 {
            Detail::InexactDecimal { target } => Refusal::InexactDecimal {
                target: target.read(wire)?,
            },
            Detail::InexactConversion { target } => Refusal::InexactConversion {
                target: target.read(wire)?,
            },
            Detail::DecimalOutOfDomain { target } => Refusal::DecimalOutOfDomain {
                target: retain(target.read(wire)?, wire)?,
            },
            Detail::DivisionOutOfDomain { domain, member } => Refusal::DivisionOutOfDomain {
                domain: retain(domain.read(wire)?, wire)?,
                member: member.into(),
            },
            Detail::ModuloOutOfDomain { domain } => Refusal::ModuloOutOfDomain {
                domain: retain(domain.read(wire)?, wire)?,
            },
            Detail::TextLengthOutOfDomain {
                minimum,
                maximum,
                profile,
            } => Refusal::TextLengthOutOfDomain {
                target: TextType::new(
                    minimum.0,
                    maximum.0,
                    TextProfile::from_code(&profile).ok_or(Invalid)?,
                )
                .map_err(|_| Invalid)?,
            },
            Detail::IntegerOutOfDomain { target } => Refusal::IntegerOutOfDomain {
                target: retain(target.read(wire)?, wire)?,
            },
            Detail::RationalOutOfDomain { target } => Refusal::RationalOutOfDomain {
                target: retain(target.read(wire)?, wire)?,
            },
            Detail::BoundedQuantityOutOfDomain { target } => Refusal::BoundedQuantityOutOfDomain {
                target: retain(target.read(wire)?, wire)?,
            },
            Detail::IeeeNotExact { target, would_be } => {
                let mut expected = IeeeFlag::ALL.into_iter();
                let mut flags = IeeeFlags::EMPTY;
                for code in would_be.iter() {
                    let flag = expected
                        .find(|flag| flag.as_str() == &**code)
                        .ok_or(Invalid)?;
                    flags = flags.with(flag);
                }
                Refusal::IeeeNotExact {
                    target: read_width(&target)?,
                    would_be: flags,
                }
            }
            Detail::IeeeNanPayloadNotRepresentable { target, source } => {
                Refusal::IeeeNanPayloadNotRepresentable {
                    target: read_width(&target)?,
                    source: read_width(&source)?,
                }
            }
            Detail::IeeeRationalOutOfDomain { target } => Refusal::IeeeRationalOutOfDomain {
                target: retain(target.read(wire)?, wire)?,
            },
            Detail::ForeignReference { required, supplied } => Refusal::ForeignReference {
                required: read_universe(&required, wire)?,
                supplied: read_universe(&supplied, wire)?,
            },
            Detail::CardinalityOutOfBound {
                violation,
                collection,
                minimum,
                maximum,
                count,
            } => {
                let bound = CardinalityBound::new(minimum.0, maximum.0).map_err(|_| Invalid)?;
                let violation = violation.into();
                if bound.violation(count.0) != Some(violation) {
                    return Err(Invalid);
                }
                Refusal::CardinalityOutOfBound {
                    violation,
                    kind: collection.into(),
                    bound,
                    count: count.0,
                }
            }
            Detail::CheckedInvariant { cause } => Refusal::CheckedInvariant {
                cause: cause.into(),
            },
        })
    }
}

wire_enum! {
    enum TargetWire {
        Decimal { target: DecimalWire },
        Integer { target: IntervalWire },
    }
}

impl TargetWire {
    fn of(target: &InexactTarget, wire: Resources<'_>) -> Result<Self> {
        Ok(match target {
            InexactTarget::Decimal(target) => Self::Decimal {
                target: DecimalWire::of(target, wire)?,
            },
            InexactTarget::Integer(target) => Self::Integer {
                target: IntervalWire::of(target, wire)?,
            },
        })
    }

    fn read(self, wire: Resources<'_>) -> Result<InexactTarget> {
        Ok(match self {
            Self::Decimal { target } => InexactTarget::Decimal(retain(target.read(wire)?, wire)?),
            Self::Integer { target } => InexactTarget::Integer(retain(target.read(wire)?, wire)?),
        })
    }
}

wire_record! {
    struct IntervalWire {
        lower: Text,
        upper: Text,
    }
}

impl IntervalWire {
    fn of(interval: &IntegerInterval, wire: Resources<'_>) -> Result<Self> {
        Ok(Self {
            lower: wire.integer(interval.lower())?,
            upper: wire.integer(interval.upper())?,
        })
    }

    fn read(self, wire: Resources<'_>) -> Result<IntegerInterval> {
        let lower = wire.read_integer(&self.lower)?;
        let upper = wire.read_integer(&self.upper)?;
        Ok(IntegerInterval::construct(
            lower,
            upper,
            wire.bounds,
            wire.storage,
        )?)
    }
}

wire_record! {
    struct DecimalWire {
        lower: Text,
        upper: Text,
        min_scale: u32,
        max_scale: u32,
        mode: Text,
    }
}

impl DecimalWire {
    fn of(target: &DecimalType, wire: Resources<'_>) -> Result<Self> {
        Ok(Self {
            lower: wire.integer(target.lower())?,
            upper: wire.integer(target.upper())?,
            min_scale: target.min_scale(),
            max_scale: target.max_scale(),
            mode: wire.text(target.rounding().as_str())?,
        })
    }

    fn read(self, wire: Resources<'_>) -> Result<DecimalType> {
        let mode = RoundingMode::from_code(&self.mode).ok_or(Invalid)?;
        DecimalType::from_bounds(
            wire.read_integer(&self.lower)?,
            wire.read_integer(&self.upper)?,
            u64::from(self.min_scale),
            u64::from(self.max_scale),
            mode,
            wire.bounds,
        )?
        .map_err(|_| Invalid)
    }
}

wire_record! {
    struct RationalDomainWire {
        numerator: IntervalWire,
        denominator: IntervalWire,
    }
}

impl RationalDomainWire {
    fn of(domain: &RationalDomain, wire: Resources<'_>) -> Result<Self> {
        Ok(Self {
            numerator: IntervalWire::of(domain.numerator(), wire)?,
            denominator: IntervalWire::of(domain.denominator(), wire)?,
        })
    }

    fn read(self, wire: Resources<'_>) -> Result<RationalDomain> {
        Ok(RationalDomain::construct(
            self.numerator.read(wire)?,
            self.denominator.read(wire)?,
            wire.bounds,
            wire.storage,
        )?)
    }
}

wire_record! {
    struct RationalWire {
        numerator: Text,
        denominator: Text,
    }
}

impl RationalWire {
    fn of(value: &Rational, wire: Resources<'_>) -> Result<Self> {
        Ok(Self {
            numerator: wire.integer(value.numerator())?,
            denominator: wire.integer(value.denominator())?,
        })
    }

    fn read(self, wire: Resources<'_>) -> Result<Rational> {
        let numerator = wire.read_integer(&self.numerator)?;
        let denominator = wire.read_integer(&self.denominator)?;
        if denominator.is_negative() || denominator.is_zero() {
            return Err(Invalid);
        }
        let rational = Rational::from_parts(&numerator, &denominator, wire.bounds)?;
        if rational.numerator() != &numerator || rational.denominator() != &denominator {
            return Err(Invalid);
        }
        Ok(rational)
    }
}

wire_record! {
    struct QuantityWire {
        unit: UnitWire,
        minimum: RationalWire,
        maximum: RationalWire,
    }
}

impl QuantityWire {
    fn of(target: &QuantityResultInterval, wire: Resources<'_>) -> Result<Self> {
        Ok(Self {
            unit: UnitWire::of(target.unit(), wire)?,
            minimum: RationalWire::of(target.min(), wire)?,
            maximum: RationalWire::of(target.max(), wire)?,
        })
    }

    fn read(self, wire: Resources<'_>) -> Result<QuantityResultInterval> {
        Ok(QuantityResultInterval::new(
            self.unit.read(wire)?,
            self.minimum.read(wire)?,
            self.maximum.read(wire)?,
        ))
    }
}

wire_enum! {
    enum UnitWire {
        Declared { node: Text },
        Compound { terms: List<UnitTermWire> },
    }
}

wire_record! {
    struct UnitTermWire {
        node: Text,
        exponent: Text,
    }
}

impl UnitWire {
    fn of(unit: &UnitId, wire: Resources<'_>) -> Result<Self> {
        match unit {
            UnitId::Declared(node) => Ok(Self::Declared {
                node: wire.node(node)?,
            }),
            UnitId::Compound(terms) => {
                wire.bounds.check(
                    crate::LimitKind::UnitEdges,
                    crate::length_amount(terms.len()),
                )?;
                let terms = wire.list(terms.iter().map(|(node, exponent)| {
                    Ok(UnitTermWire {
                        node: wire.node(node)?,
                        exponent: wire.integer(exponent)?,
                    })
                }))?;
                Ok(Self::Compound { terms })
            }
        }
    }

    fn read(self, wire: Resources<'_>) -> Result<UnitId> {
        match self {
            Self::Declared { node } => Ok(UnitId::Declared(wire.read_node(&node)?)),
            Self::Compound { terms } => {
                wire.bounds.check(
                    crate::LimitKind::UnitEdges,
                    crate::length_amount(terms.len()),
                )?;
                let mut decoded: List<(crate::NodeKey, crate::Integer)> = List::new();
                for term in terms.iter() {
                    let node = wire.read_node(&term.node)?;
                    let exponent = wire.read_integer(&term.exponent)?;
                    if exponent.is_zero() || decoded.last().is_some_and(|(last, _)| last >= &node) {
                        return Err(Invalid);
                    }
                    wire.with_owner(|traversal| {
                        Ok(traversal.push_pending(&mut decoded, (node, exponent))?)
                    })?;
                }
                Ok(UnitId::from_wire_terms(decoded, wire.bounds, wire.storage)?)
            }
        }
    }
}

fn read_width(code: &str) -> Result<IeeeWidth> {
    IeeeWidth::ALL
        .into_iter()
        .find(|width| width.as_str() == code)
        .ok_or(Invalid)
}

fn retain<T>(payload: T, wire: Resources<'_>) -> Result<StorageBox<T>> {
    Ok(StorageBox::admitted(payload, wire.bounds, wire.storage)?)
}

fn read_universe(text: &str, wire: Resources<'_>) -> Result<UniverseId> {
    let node = wire.read_node(text)?;
    Ok(UniverseId::construct(node, wire.bounds, wire.storage)?)
}
