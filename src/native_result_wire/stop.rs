// SPDX-License-Identifier: AGPL-3.0-or-later
//! Native kernel stop detail omitted from the portable FR-286 record.

use crate::{
    node_wire::NodeWireError, CancelCause, Component, ConstructionCause, ConstructionRefusal,
    EffectiveId, InvalidNodeKey, JsonObjectError, LimitKind, MemberId, MemberOwner,
    NativeEnumRefusal, NativeTextRefusal, Needed, OriginalDeclarationKey, PhysicalStop,
    SemanticStop, Stop, StorageClass, TextNotAdmittedCause, Undefined,
};

use super::{
    codec, Count, Input, List, NativeResultWireError::Invalid, Output, Resources, Result, Text,
    Wire,
};

// Closed native unit vocabularies with one exhaustive mapping in both directions.
macro_rules! unit_wire {
    ($wire:ident, $native:ident; $($variant:ident),+ $(,)?) => {
        wire_enum! { enum $wire { $($variant),+ } }

        impl From<$native> for $wire {
            fn from(value: $native) -> Self {
                match value { $($native::$variant => Self::$variant),+ }
            }
        }

        impl From<$wire> for $native {
            fn from(value: $wire) -> Self {
                match value { $($wire::$variant => Self::$variant),+ }
            }
        }
    };
}

mod refusal;
use refusal::RefusalWire;
pub use refusal::{decode_checked_invariant_cause, encode_checked_invariant_cause};

unit_wire!(CancelWire, CancelCause; Requested, Deadline);
unit_wire!(StorageClassWire, StorageClass; Workspace, Builder, Pending, Retained, Cache);
wire_enum! {
    enum UndefinedWire {
        DivisionByZero,
        IeeeNotFinite,
        EmptyReduction,
        NoneValue,
        NoElement,
        SumOutOfDomain,
        MalformedNumber { scalar_index: Count },
    }
}

impl From<Undefined> for UndefinedWire {
    fn from(cause: Undefined) -> Self {
        match cause {
            Undefined::DivisionByZero => Self::DivisionByZero,
            Undefined::IeeeNotFinite => Self::IeeeNotFinite,
            Undefined::EmptyReduction => Self::EmptyReduction,
            Undefined::NoneValue => Self::NoneValue,
            Undefined::NoElement => Self::NoElement,
            Undefined::SumOutOfDomain => Self::SumOutOfDomain,
            Undefined::MalformedNumber { scalar_index } => Self::MalformedNumber {
                scalar_index: Count(scalar_index),
            },
        }
    }
}

impl From<UndefinedWire> for Undefined {
    fn from(cause: UndefinedWire) -> Self {
        match cause {
            UndefinedWire::DivisionByZero => Self::DivisionByZero,
            UndefinedWire::IeeeNotFinite => Self::IeeeNotFinite,
            UndefinedWire::EmptyReduction => Self::EmptyReduction,
            UndefinedWire::NoneValue => Self::NoneValue,
            UndefinedWire::NoElement => Self::NoElement,
            UndefinedWire::SumOutOfDomain => Self::SumOutOfDomain,
            UndefinedWire::MalformedNumber { scalar_index } => Self::MalformedNumber {
                scalar_index: scalar_index.0,
            },
        }
    }
}
unit_wire!(EnumWire, NativeEnumRefusal; IndexOutOfRange, MemberNotInShape);
unit_wire!(TextCauseWire, TextNotAdmittedCause; RetainedNotNormalForm, LengthOutOfDomain);
unit_wire!(JsonErrorWire, JsonObjectError; InvalidJson, Allocation);

wire_enum! {
    enum NeededWire {
        Exact { amount: Count },
        AtLeast { amount: Count },
        Unrepresentable,
    }
}

impl From<Needed> for NeededWire {
    fn from(value: Needed) -> Self {
        match value {
            Needed::Exact(value) => Self::Exact {
                amount: Count(value),
            },
            Needed::AtLeast(value) => Self::AtLeast {
                amount: Count(value),
            },
            Needed::Unrepresentable => Self::Unrepresentable,
        }
    }
}

impl From<NeededWire> for Needed {
    fn from(value: NeededWire) -> Self {
        match value {
            NeededWire::Exact { amount } => Self::Exact(amount.0),
            NeededWire::AtLeast { amount } => Self::AtLeast(amount.0),
            NeededWire::Unrepresentable => Self::Unrepresentable,
        }
    }
}

pub(super) struct StopWire(StopDetail);

impl Wire for StopWire {
    fn write(&self, output: &mut Output<'_, '_>) -> codec::Result<()> {
        self.0.write(output)
    }

    fn read(input: &mut Input<'_, '_, '_>) -> codec::Result<Self> {
        StopDetail::read(input).map(Self)
    }
}

wire_enum! {
    enum StopDetail {
        ValueLimit {
            limit: Text,
            bound: Count,
            needed: NeededWire,
        },
        Cancelled {
            cause: CancelWire,
        },
        Semantic {
            cause: SemanticWire,
        },
        WorkspaceLimit {
            class: StorageClassWire,
            bound: Count,
            requested: NeededWire,
        },
        Allocation {
            requested_bytes: Count,
        },
        Capacity {
            requested: NeededWire,
        },
    }
}

impl StopWire {
    pub(super) fn of(stop: &Stop, wire: Resources<'_>) -> Result<Self> {
        Ok(Self(match stop {
            Stop::ValueLimit {
                limit,
                bound,
                needed,
            } => StopDetail::ValueLimit {
                limit: wire.text(limit.as_str())?,
                bound: Count(*bound),
                needed: (*needed).into(),
            },
            Stop::Cancelled { cause } => StopDetail::Cancelled {
                cause: (*cause).into(),
            },
            Stop::Semantic(cause) => StopDetail::Semantic {
                cause: SemanticWire::of(cause, wire)?,
            },
            Stop::Physical(PhysicalStop::WorkspaceLimit {
                class,
                bound,
                requested,
            }) => StopDetail::WorkspaceLimit {
                class: (*class).into(),
                bound: Count(*bound),
                requested: (*requested).into(),
            },
            Stop::Physical(PhysicalStop::Allocation { requested_bytes }) => {
                StopDetail::Allocation {
                    requested_bytes: (*requested_bytes).into(),
                }
            }
            Stop::Physical(PhysicalStop::Capacity { requested }) => StopDetail::Capacity {
                requested: (*requested).into(),
            },
        }))
    }

    pub(super) fn restore(self, wire: Resources<'_>) -> Result<Stop> {
        Ok(match self.0 {
            StopDetail::ValueLimit {
                limit,
                bound,
                needed,
            } => Stop::ValueLimit {
                limit: if &*limit == LimitKind::LiveOccurrences.as_str() {
                    LimitKind::LiveOccurrences
                } else {
                    LimitKind::from_code(&limit).ok_or(Invalid)?
                },
                bound: bound.0,
                needed: needed.into(),
            },
            StopDetail::Cancelled { cause } => Stop::Cancelled {
                cause: cause.into(),
            },
            StopDetail::Semantic { cause } => Stop::Semantic(cause.read(wire)?),
            StopDetail::WorkspaceLimit {
                class,
                bound,
                requested,
            } => Stop::Physical(PhysicalStop::WorkspaceLimit {
                class: class.into(),
                bound: bound.0,
                requested: requested.into(),
            }),
            StopDetail::Allocation { requested_bytes } => {
                Stop::Physical(PhysicalStop::Allocation {
                    requested_bytes: requested_bytes.native()?,
                })
            }
            StopDetail::Capacity { requested } => Stop::Physical(PhysicalStop::Capacity {
                requested: requested.into(),
            }),
        })
    }
}

wire_enum! {
    enum SemanticWire {
        Undefined {
            cause: UndefinedWire,
        },
        Refused {
            cause: RefusalWire,
        },
        Construction {
            component: ComponentWire,
            cause: ConstructionCauseWire,
        },
        IntegerSpelling,
        EmptyVariantName,
        EmptyMemberName,
        EmptyObjectIdentity,
        InvalidIdentifier,
        NativeEnum {
            cause: EnumWire,
        },
        EmptyIntegerInterval,
        NonPositiveDenominatorBound,
        MalformedBoundedQuantityType,
        NativeTextCapacity,
        NativeTextNotAdmitted {
            cause: TextCauseWire,
        },
        NodeKey {
            cause: KeyErrorWire,
        },
        NodeWire {
            cause: NodeErrorWire,
        },
        JsonObject {
            cause: JsonErrorWire,
        },
    }
}

impl SemanticWire {
    fn of(cause: &SemanticStop, wire: Resources<'_>) -> Result<Self> {
        Ok(match cause {
            SemanticStop::Undefined(cause) => Self::Undefined {
                cause: cause.clone().into(),
            },
            SemanticStop::Refused(cause) => Self::Refused {
                cause: RefusalWire::of(cause, wire)?,
            },
            SemanticStop::Construction(refusal) => Self::Construction {
                component: ComponentWire::of(&refusal.component, wire)?,
                cause: refusal.cause.into(),
            },
            SemanticStop::IntegerSpelling => Self::IntegerSpelling,
            SemanticStop::EmptyVariantName => Self::EmptyVariantName,
            SemanticStop::EmptyMemberName => Self::EmptyMemberName,
            SemanticStop::EmptyObjectIdentity => Self::EmptyObjectIdentity,
            SemanticStop::InvalidIdentifier => Self::InvalidIdentifier,
            SemanticStop::NativeEnum(cause) => Self::NativeEnum {
                cause: (*cause).into(),
            },
            SemanticStop::EmptyIntegerInterval => Self::EmptyIntegerInterval,
            SemanticStop::NonPositiveDenominatorBound => Self::NonPositiveDenominatorBound,
            SemanticStop::MalformedBoundedQuantityType => Self::MalformedBoundedQuantityType,
            SemanticStop::NativeText(NativeTextRefusal::PayloadExceedsCapacity) => {
                Self::NativeTextCapacity
            }
            SemanticStop::NativeText(NativeTextRefusal::NotAdmitted(cause)) => {
                Self::NativeTextNotAdmitted {
                    cause: (*cause).into(),
                }
            }
            SemanticStop::NodeKey(cause) => Self::NodeKey {
                cause: (*cause).into(),
            },
            SemanticStop::NodeWire(cause) => Self::NodeWire {
                cause: (*cause).into(),
            },
            SemanticStop::JsonObject(cause) => Self::JsonObject {
                cause: (*cause).into(),
            },
        })
    }

    fn read(self, wire: Resources<'_>) -> Result<SemanticStop> {
        Ok(match self {
            Self::Undefined { cause } => SemanticStop::Undefined(cause.into()),
            Self::Refused { cause } => SemanticStop::Refused(cause.read(wire)?),
            Self::Construction { component, cause } => {
                SemanticStop::Construction(ConstructionRefusal {
                    component: component.read(wire)?,
                    cause: cause.try_into()?,
                })
            }
            Self::IntegerSpelling => SemanticStop::IntegerSpelling,
            Self::EmptyVariantName => SemanticStop::EmptyVariantName,
            Self::EmptyMemberName => SemanticStop::EmptyMemberName,
            Self::EmptyObjectIdentity => SemanticStop::EmptyObjectIdentity,
            Self::InvalidIdentifier => SemanticStop::InvalidIdentifier,
            Self::NativeEnum { cause } => SemanticStop::NativeEnum(cause.into()),
            Self::EmptyIntegerInterval => SemanticStop::EmptyIntegerInterval,
            Self::NonPositiveDenominatorBound => SemanticStop::NonPositiveDenominatorBound,
            Self::MalformedBoundedQuantityType => SemanticStop::MalformedBoundedQuantityType,
            Self::NativeTextCapacity => {
                SemanticStop::NativeText(NativeTextRefusal::PayloadExceedsCapacity)
            }
            Self::NativeTextNotAdmitted { cause } => {
                SemanticStop::NativeText(NativeTextRefusal::NotAdmitted(cause.into()))
            }
            Self::NodeKey { cause } => SemanticStop::NodeKey(cause.try_into()?),
            Self::NodeWire { cause } => SemanticStop::NodeWire(cause.try_into()?),
            Self::JsonObject { cause } => SemanticStop::JsonObject(cause.into()),
        })
    }
}

wire_enum! {
    enum KeyErrorWire {
        EmptyPackage,
        EmptyPath,
        OrdinalOutOfRange,
        Allocation { requested: Count },
    }
}

impl From<InvalidNodeKey> for KeyErrorWire {
    fn from(cause: InvalidNodeKey) -> Self {
        match cause {
            InvalidNodeKey::EmptyPackage => Self::EmptyPackage,
            InvalidNodeKey::EmptyPath => Self::EmptyPath,
            InvalidNodeKey::OrdinalOutOfRange => Self::OrdinalOutOfRange,
            InvalidNodeKey::Allocation { requested } => Self::Allocation {
                requested: requested.into(),
            },
        }
    }
}

impl TryFrom<KeyErrorWire> for InvalidNodeKey {
    type Error = super::NativeResultWireError;

    fn try_from(cause: KeyErrorWire) -> Result<Self> {
        Ok(match cause {
            KeyErrorWire::EmptyPackage => Self::EmptyPackage,
            KeyErrorWire::EmptyPath => Self::EmptyPath,
            KeyErrorWire::OrdinalOutOfRange => Self::OrdinalOutOfRange,
            KeyErrorWire::Allocation { requested } => Self::Allocation {
                requested: requested.native()?,
            },
        })
    }
}

wire_enum! {
    enum NodeErrorWire {
        Shape,
        Package,
        Path,
        Ordinal,
        Allocation,
        Denied,
        Key { cause: KeyErrorWire },
    }
}

impl From<NodeWireError> for NodeErrorWire {
    fn from(cause: NodeWireError) -> Self {
        match cause {
            NodeWireError::Shape => Self::Shape,
            NodeWireError::Package => Self::Package,
            NodeWireError::Path => Self::Path,
            NodeWireError::Ordinal => Self::Ordinal,
            NodeWireError::Allocation => Self::Allocation,
            NodeWireError::Denied => Self::Denied,
            NodeWireError::Key(cause) => Self::Key {
                cause: cause.into(),
            },
        }
    }
}

impl TryFrom<NodeErrorWire> for NodeWireError {
    type Error = super::NativeResultWireError;

    fn try_from(cause: NodeErrorWire) -> Result<Self> {
        Ok(match cause {
            NodeErrorWire::Shape => Self::Shape,
            NodeErrorWire::Package => Self::Package,
            NodeErrorWire::Path => Self::Path,
            NodeErrorWire::Ordinal => Self::Ordinal,
            NodeErrorWire::Allocation => Self::Allocation,
            NodeErrorWire::Denied => Self::Denied,
            NodeErrorWire::Key { cause } => Self::Key(cause.try_into()?),
        })
    }
}

wire_enum! {
    enum ComponentWire {
        Value,
        Field {
            owner: MemberOwnerWire,
            member: Text,
        },
        Position {
            index: Count,
        },
        Element {
            index: Count,
        },
        Payload,
    }
}

wire_enum! {
    enum MemberOwnerWire {
        Node { node: Text },
        Effective { chain: List<OriginalKeyWire> },
    }
}

wire_record! {
    struct OriginalKeyWire {
        package: Text,
        node: Text,
    }
}

impl ComponentWire {
    fn of(component: &Component, wire: Resources<'_>) -> Result<Self> {
        Ok(match component {
            Component::Value => Self::Value,
            Component::Field(field) => {
                let owner = match field.owner() {
                    MemberOwner::Node(node) => MemberOwnerWire::Node {
                        node: wire.node(node)?,
                    },
                    MemberOwner::Effective(effective) => MemberOwnerWire::Effective {
                        chain: wire.list(effective.owner_chain().iter().map(|key| {
                            Ok(OriginalKeyWire {
                                package: wire.text(key.package())?,
                                node: wire.text(key.node())?,
                            })
                        }))?,
                    },
                };
                Self::Field {
                    owner,
                    member: wire.text(field.member())?,
                }
            }
            Component::Position(index) => Self::Position {
                index: (*index).into(),
            },
            Component::Element(index) => Self::Element {
                index: (*index).into(),
            },
            Component::Payload => Self::Payload,
        })
    }

    fn read(self, wire: Resources<'_>) -> Result<Component> {
        Ok(match self {
            Self::Value => Component::Value,
            Self::Field { owner, member } => {
                let owner = match owner {
                    MemberOwnerWire::Node { node } => MemberOwner::Node(wire.read_node(&node)?),
                    MemberOwnerWire::Effective { chain } => {
                        let (chain, _chain_lease) = chain.into_parts();
                        let keys = chain
                            .into_iter()
                            .map(|key| -> Result<OriginalDeclarationKey> {
                                Ok(OriginalDeclarationKey::from_wire_parts(
                                    key.package,
                                    key.node,
                                    wire.bounds,
                                    wire.storage,
                                )?)
                            });
                        MemberOwner::Effective(
                            EffectiveId::from_chain(keys, wire.bounds, wire.storage)?
                                .ok_or(Invalid)?,
                        )
                    }
                };
                if member.is_empty() {
                    return Err(Invalid);
                }
                Component::Field(MemberId::from_wire_parts(
                    owner,
                    member,
                    wire.bounds,
                    wire.storage,
                )?)
            }
            Self::Position { index } => Component::Position(index.native()?),
            Self::Element { index } => Component::Element(index.native()?),
            Self::Payload => Component::Payload,
        })
    }
}

macro_rules! construction_cause {
    ($($variant:ident),+ $(,)?) => {
        wire_enum! {
            pub(super) enum ConstructionCauseWire {
                $($variant,)+
                WrongArity { declared: Count, supplied: Count },
            }
        }

        impl From<ConstructionCause> for ConstructionCauseWire {
            fn from(cause: ConstructionCause) -> Self {
                match cause {
                    $(ConstructionCause::$variant => Self::$variant,)+
                    ConstructionCause::WrongArity { declared, supplied } => Self::WrongArity {
                        declared: declared.into(), supplied: supplied.into(),
                    },
                }
            }
        }

        impl TryFrom<ConstructionCauseWire> for ConstructionCause {
            type Error = super::NativeResultWireError;

            fn try_from(cause: ConstructionCauseWire) -> Result<Self> {
                Ok(match cause {
                    $(ConstructionCauseWire::$variant => Self::$variant,)+
                    ConstructionCauseWire::WrongArity { declared, supplied } => Self::WrongArity {
                        declared: declared.native()?, supplied: supplied.native()?,
                    },
                })
            }
        }
    };
}

construction_cause!(
    MissingField,
    UndeclaredField,
    DuplicateField,
    NullForRequiredField,
    TypeMismatch,
    MissingAdmissionAuthority,
    DuplicateMember,
    UuidNoncanonical,
    PlaceIdNoncanonical,
    TimestampNoncanonical,
    TimestampOutOfDomain
);
