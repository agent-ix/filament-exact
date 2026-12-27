// SPDX-License-Identifier: AGPL-3.0-or-later
//! The checked declarations retained by a native semantic refusal.

use alloc::{string::String, string::ToString, vec::Vec};

use serde::{Deserialize, Serialize};

use crate::{
    node_wire, BoundViolation, CardinalityBound, CheckedInvariantCause, CollectionKind,
    DecimalType, DivisionMember, IeeeFlag, IeeeWidth, InexactTarget, IntegerInterval, NodeKey,
    QuantityResultInterval, Rational, RationalDomain, Refusal, RoundingMode, StorageBox,
    TextProfile, TextType, UnitId, UniverseId,
};

use super::{Count, Invalid, Resources, Result};

unit_wire!(DivisionWire, DivisionMember; Quotient, Remainder);
unit_wire!(ViolationWire, BoundViolation; BelowMinimum, AboveMaximum);
unit_wire!(CollectionWire, CollectionKind; Sequence, Set, Bag, OrderedSet);

#[derive(Serialize, Deserialize)]
#[serde(transparent)]
pub(super) struct RefusalWire(Detail);

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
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
        profile: String,
    },
    IntegerOutOfDomain {
        domain: IntervalWire,
    },
    RationalOutOfDomain {
        domain: RationalDomainWire,
    },
    BoundedQuantityOutOfDomain {
        target: QuantityWire,
    },
    IeeeNotExact {
        target: String,
        would_be: Vec<String>,
    },
    IeeeNanPayloadNotRepresentable {
        target: String,
        source: String,
    },
    IeeeRationalOutOfDomain {
        target: RationalDomainWire,
    },
    ForeignReference {
        required: String,
        supplied: String,
    },
    CardinalityOutOfBound {
        violation: ViolationWire,
        collection: CollectionWire,
        minimum: Count,
        maximum: Count,
        count: Count,
    },
    CheckedInvariant {
        cause: CheckedInvariantCause,
    },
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
                profile: target.profile().as_str().to_string(),
            },
            Refusal::IntegerOutOfDomain { domain } => Detail::IntegerOutOfDomain {
                domain: IntervalWire::of(domain, wire)?,
            },
            Refusal::RationalOutOfDomain { domain } => Detail::RationalOutOfDomain {
                domain: RationalDomainWire::of(domain, wire)?,
            },
            Refusal::BoundedQuantityOutOfDomain { target } => Detail::BoundedQuantityOutOfDomain {
                target: QuantityWire::of(target, wire)?,
            },
            Refusal::IeeeNotExact { target, would_be } => Detail::IeeeNotExact {
                target: target.as_str().to_string(),
                would_be: would_be
                    .iter()
                    .map(|flag| flag.as_str().to_string())
                    .collect(),
            },
            Refusal::IeeeNanPayloadNotRepresentable { target, source } => {
                Detail::IeeeNanPayloadNotRepresentable {
                    target: target.as_str().to_string(),
                    source: source.as_str().to_string(),
                }
            }
            Refusal::IeeeRationalOutOfDomain { target } => Detail::IeeeRationalOutOfDomain {
                target: RationalDomainWire::of(target, wire)?,
            },
            Refusal::ForeignReference { required, supplied } => Detail::ForeignReference {
                required: write_node(required.root_type(), wire)?,
                supplied: write_node(supplied.root_type(), wire)?,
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
            Refusal::CheckedInvariant { cause } => Detail::CheckedInvariant { cause: *cause },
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
            Detail::IntegerOutOfDomain { domain } => Refusal::IntegerOutOfDomain {
                domain: retain(domain.read(wire)?, wire)?,
            },
            Detail::RationalOutOfDomain { domain } => Refusal::RationalOutOfDomain {
                domain: retain(domain.read(wire)?, wire)?,
            },
            Detail::BoundedQuantityOutOfDomain { target } => Refusal::BoundedQuantityOutOfDomain {
                target: retain(target.read(wire)?, wire)?,
            },
            Detail::IeeeNotExact { target, would_be } => {
                let mut expected = IeeeFlag::ALL.into_iter();
                let would_be = would_be
                    .iter()
                    .map(|code| expected.find(|flag| flag.as_str() == code).ok_or(Invalid))
                    .collect::<Result<_>>()?;
                Refusal::IeeeNotExact {
                    target: read_width(&target)?,
                    would_be,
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
            Detail::CheckedInvariant { cause } => Refusal::CheckedInvariant { cause },
        })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
enum TargetWire {
    Decimal { target: DecimalWire },
    Integer { target: IntervalWire },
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

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct IntervalWire {
    lower: String,
    upper: String,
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

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DecimalWire {
    lower: String,
    upper: String,
    min_scale: u32,
    max_scale: u32,
    mode: String,
}

impl DecimalWire {
    fn of(target: &DecimalType, wire: Resources<'_>) -> Result<Self> {
        Ok(Self {
            lower: wire.integer(target.lower())?,
            upper: wire.integer(target.upper())?,
            min_scale: target.min_scale(),
            max_scale: target.max_scale(),
            mode: target.rounding().as_str().to_string(),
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
            wire.storage,
        )?
        .map_err(|_| Invalid)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RationalDomainWire {
    numerator: IntervalWire,
    denominator: IntervalWire,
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

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RationalWire {
    numerator: String,
    denominator: String,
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
        let rational = Rational::from_parts(&numerator, &denominator, wire.bounds, wire.storage)?;
        if rational.numerator() != &numerator || rational.denominator() != &denominator {
            return Err(Invalid);
        }
        Ok(rational)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct QuantityWire {
    unit: UnitWire,
    minimum: RationalWire,
    maximum: RationalWire,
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

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
enum UnitWire {
    Declared { node: String },
    Compound { terms: Vec<UnitTermWire> },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct UnitTermWire {
    node: String,
    exponent: String,
}

impl UnitWire {
    fn of(unit: &UnitId, wire: Resources<'_>) -> Result<Self> {
        match unit {
            UnitId::Declared(node) => Ok(Self::Declared {
                node: write_node(node, wire)?,
            }),
            UnitId::Compound(terms) => {
                wire.bounds.check(
                    crate::LimitKind::UnitEdges,
                    crate::length_amount(terms.len()),
                )?;
                let terms = terms
                    .iter()
                    .map(|(node, exponent)| {
                        Ok(UnitTermWire {
                            node: write_node(node, wire)?,
                            exponent: wire.integer(exponent)?,
                        })
                    })
                    .collect::<Result<_>>()?;
                Ok(Self::Compound { terms })
            }
        }
    }

    fn read(self, wire: Resources<'_>) -> Result<UnitId> {
        match self {
            Self::Declared { node } => Ok(UnitId::Declared(read_node(&node, wire)?)),
            Self::Compound { terms } => {
                wire.bounds.check(
                    crate::LimitKind::UnitEdges,
                    crate::length_amount(terms.len()),
                )?;
                let mut decoded = Vec::new();
                for term in terms {
                    let node = read_node(&term.node, wire)?;
                    let exponent = wire.read_integer(&term.exponent)?;
                    if exponent.is_zero() || decoded.last().is_some_and(|(last, _)| last >= &node) {
                        return Err(Invalid);
                    }
                    decoded.push((node, exponent));
                }
                Ok(UnitId::from_compound_terms(
                    decoded,
                    wire.bounds,
                    wire.storage,
                )?)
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

fn write_node(node: &NodeKey, wire: Resources<'_>) -> Result<String> {
    Ok(
        node_wire::node_key_to_text(node, wire.bounds, wire.storage)?
            .as_str()
            .to_string(),
    )
}

fn read_node(text: &str, wire: Resources<'_>) -> Result<NodeKey> {
    let node = node_wire::node_key_from_text(text, wire.bounds, wire.storage)?;
    if node_wire::node_key_to_text(&node, wire.bounds, wire.storage)?.as_str() != text {
        return Err(Invalid);
    }
    Ok(node)
}

fn read_universe(text: &str, wire: Resources<'_>) -> Result<UniverseId> {
    let node = read_node(text, wire)?;
    Ok(UniverseId::construct(node, wire.bounds, wire.storage)?)
}
