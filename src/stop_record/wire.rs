// SPDX-License-Identifier: AGPL-3.0-or-later
//! The closed FR-286 stop wire with route-owned policies and locations.

use alloc::{
    string::{String, ToString},
    vec::Vec,
};
use core::{convert::Infallible, fmt, marker::PhantomData};

use ix_trace_rs::implements;
use serde::{de, ser::SerializeStruct, Deserialize, Deserializer, Serialize, Serializer};

use super::{
    CallFrame, Location, Needed, RoutePosition, StopCause, StopClass, StopNeeded, StopRecord,
    StopRecordWire, StopUnit,
};

/// A call frame with a source location in the caller's wire vocabulary.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(
    rename(serialize = "FrameWire"),
    deny_unknown_fields,
    bound(deserialize = "Where: Deserialize<'de>")
)]
pub struct DecodedCallFrame<Where> {
    /// The called function's name.
    pub callee: String,
    /// Where the call happened, when the producer knows it.
    #[serde(deserialize_with = "required_nullable")]
    pub location: Option<Where>,
}

/// A validated FR-286 stop with the caller's typed source location projection.
/// Equality compares the portable fields and excludes diagnostic `steps`.
#[derive(Clone, Debug)]
pub struct DecodedStopRecord<Where> {
    cause: StopCause,
    setting: Option<&'static str>,
    bound: Option<u64>,
    needed: Option<StopNeeded>,
    location: Option<Where>,
    call_stack: Option<Vec<DecodedCallFrame<Where>>>,
    position: Option<RoutePosition>,
    steps: Option<u64>,
}

impl<Where: PartialEq> PartialEq for DecodedStopRecord<Where> {
    fn eq(&self, other: &Self) -> bool {
        self.cause == other.cause
            && self.setting == other.setting
            && self.bound == other.bound
            && self.needed == other.needed
            && self.location == other.location
            && self.call_stack == other.call_stack
            && self.position == other.position
    }
}

impl<Where: Eq> Eq for DecodedStopRecord<Where> {}

impl<Where> DecodedStopRecord<Where> {
    /// The stop's portable cause.
    pub const fn cause(&self) -> StopCause {
        self.cause
    }

    /// The registered setting, when applicable.
    pub const fn setting(&self) -> Option<&'static str> {
        self.setting
    }

    /// The configured bound, when applicable.
    pub const fn bound(&self) -> Option<u64> {
        self.bound
    }

    /// The amount the operation needed, when available.
    pub const fn needed(&self) -> Option<StopNeeded> {
        self.needed
    }

    /// The caller's typed source location, when available.
    pub const fn location(&self) -> Option<&Where> {
        self.location.as_ref()
    }

    /// The call stack in outermost-first order, when available.
    pub fn call_stack(&self) -> Option<&[DecodedCallFrame<Where>]> {
        self.call_stack.as_deref()
    }

    /// The caller-resolved search position, when available.
    pub const fn position(&self) -> Option<RoutePosition> {
        self.position
    }

    /// The optional build-specific diagnostic step count.
    pub const fn steps(&self) -> Option<u64> {
        self.steps
    }

    /// Consume the stop and return its owned location and projected call stack.
    pub fn into_locations(self) -> (Option<Where>, Option<Vec<DecodedCallFrame<Where>>>) {
        (self.location, self.call_stack)
    }

    /// Read the common stop object. `Where` decodes the route's location
    /// vocabulary. The setting policy checks the cause, setting, bound and
    /// needed amount together. The position policy resolves the name of the
    /// route counter. Both policies must preserve the admitted spelling.
    ///
    /// # Errors
    /// Refuses a malformed object, an invalid portable field, and a field the
    /// caller's location, setting or position policy refuses.
    #[implements("FSL-FR-286-AC-5", "FSL-FR-267-AC-43")]
    pub fn decode<'de, D>(
        decoder: D,
        setting_policy: impl FnOnce(
            StopCause,
            Option<&str>,
            Option<u64>,
            Option<StopNeeded>,
        ) -> Result<Option<&'static str>, &'static str>,
        position_kind: impl FnOnce(&str) -> Option<&'static str>,
    ) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
        Where: Deserialize<'de>,
    {
        use serde::de::Error as _;

        let Object(input) = Object::<StopInput<Where>>::deserialize(decoder)?;
        let cause = StopCause::from_code(&input.cause)
            .ok_or_else(|| D::Error::custom("stop.cause: unknown cause"))?;
        let bound = input.bound.map(|value| value.0);
        let needed = input
            .needed
            .map(|Object(value)| value.decode())
            .transpose()?;
        let supplied_setting = input.setting.as_deref();
        validate_bound::<D::Error>(cause, supplied_setting, bound, needed)?;
        let setting = setting_policy(cause, supplied_setting, bound, needed)
            .map_err(|reason| D::Error::custom(format_args!("stop.setting: {reason}")))?;
        if setting != supplied_setting {
            return Err(D::Error::custom(
                "stop.setting: policy changed its spelling",
            ));
        }
        let position = input
            .position
            .map(|Object(position)| {
                let kind = position_kind(&position.kind)
                    .filter(|kind| *kind == position.kind)
                    .ok_or_else(|| D::Error::custom("stop.position.kind: unknown counter"))?;
                Ok(RoutePosition {
                    kind,
                    index: position.index.0,
                })
            })
            .transpose()?;
        Ok(Self {
            cause,
            setting,
            bound,
            needed,
            location: input.location,
            call_stack: input
                .call_stack
                .map(|frames| frames.into_iter().map(|Object(frame)| frame).collect()),
            position,
            steps: input.steps.map(|steps| steps.0),
        })
    }

    /// Restore a native record when the caller can faithfully resolve each
    /// projected location to its checked node and occurrence.
    ///
    /// # Errors
    /// The caller's error resolving a source location or call-frame location.
    pub fn try_into_native<E>(
        self,
        mut resolve_location: impl FnMut(Where) -> Result<Location, E>,
    ) -> Result<StopRecord, E> {
        let location = self.location.map(&mut resolve_location).transpose()?;
        let call_stack = self
            .call_stack
            .into_iter()
            .flatten()
            .map(|frame| {
                Ok(CallFrame {
                    callee: frame.callee,
                    location: frame.location.map(&mut resolve_location).transpose()?,
                })
            })
            .collect::<Result<Vec<_>, E>>()?;
        Ok(StopRecord {
            cause: self.cause,
            setting: self.setting,
            bound: self.bound,
            needed: self.needed,
            location,
            call_stack,
            position: self.position,
            steps: self.steps,
        })
    }
}

fn validate_bound<E: de::Error>(
    cause: StopCause,
    setting: Option<&str>,
    bound: Option<u64>,
    needed: Option<StopNeeded>,
) -> Result<(), E> {
    match cause.class() {
        StopClass::Deterministic => {
            if setting.is_none_or(str::is_empty) {
                return Err(E::custom("stop.setting: a bound stop names its setting"));
            }
            if bound.is_none() {
                return Err(E::custom("stop.bound: a bound stop carries its bound"));
            }
        }
        StopClass::Interrupted => {
            if cause == StopCause::Cancelled && setting.is_some() {
                return Err(E::custom("stop.setting: cancellation has no setting"));
            }
            if bound.is_some() {
                return Err(E::custom("stop.bound: an interruption has no bound"));
            }
            if needed.is_some() {
                return Err(E::custom(
                    "stop.needed: an interruption has no needed amount",
                ));
            }
        }
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, bound(deserialize = "Where: Deserialize<'de>"))]
struct StopInput<Where> {
    cause: String,
    #[serde(deserialize_with = "required_nullable")]
    setting: Option<String>,
    #[serde(deserialize_with = "required_nullable")]
    bound: Option<U64String>,
    #[serde(deserialize_with = "required_nullable")]
    needed: Option<Object<NeededInput>>,
    #[serde(deserialize_with = "required_nullable")]
    location: Option<Where>,
    #[serde(deserialize_with = "required_nullable")]
    call_stack: Option<Vec<Object<DecodedCallFrame<Where>>>>,
    #[serde(deserialize_with = "required_nullable")]
    position: Option<Object<PositionInput>>,
    #[serde(default, deserialize_with = "present")]
    steps: Option<U64String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NeededInput {
    kind: String,
    #[serde(deserialize_with = "required_nullable")]
    amount: Option<U64String>,
    unit: String,
}

impl NeededInput {
    fn decode<E: de::Error>(self) -> Result<StopNeeded, E> {
        let amount = match (self.kind.as_str(), self.amount) {
            ("exact", Some(value)) => Needed::Exact(value.0),
            ("at-least", Some(value)) => Needed::AtLeast(value.0),
            ("unrepresentable", None) => Needed::Unrepresentable,
            ("exact" | "at-least" | "unrepresentable", _) => {
                return Err(E::custom("stop.needed.amount: disagrees with its kind"));
            }
            _ => return Err(E::custom("stop.needed.kind: unknown amount kind")),
        };
        let unit = [
            StopUnit::Bits,
            StopUnit::Digits,
            StopUnit::Places,
            StopUnit::Bytes,
            StopUnit::Scalars,
            StopUnit::Edges,
            StopUnit::Occurrences,
            StopUnit::Frames,
            StopUnit::Count,
        ]
        .into_iter()
        .find(|unit| unit.as_str() == self.unit)
        .ok_or_else(|| E::custom("stop.needed.unit: unknown unit"))?;
        Ok(StopNeeded { amount, unit })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PositionInput {
    kind: String,
    index: U64String,
}

// Serde's derived structs also accept positional arrays. Keep each shared
// record closed to named members, including records nested in a frame list.
struct Object<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(decoder: D) -> Result<Self, D::Error> {
        struct ObjectVisitor<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> de::Visitor<'de> for ObjectVisitor<T> {
            type Value = Object<T>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON object")
            }

            fn visit_map<A: de::MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                T::deserialize(de::value::MapAccessDeserializer::new(map)).map(Object)
            }
        }
        decoder.deserialize_map(ObjectVisitor(PhantomData))
    }
}

fn required_nullable<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    decoder: D,
) -> Result<Option<T>, D::Error> {
    Option::deserialize(decoder)
}

fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    decoder: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(decoder).map(Some)
}

impl StopRecord {
    /// Project the locations of this FR-286 record before serializing it.
    /// The returned wire view owns the projections, in primary-then-frame
    /// order, and serializes the same shape as [`Self::wire`].
    ///
    /// # Errors
    /// The first location projection error, returned before any serialization.
    #[implements("FSL-FR-286-AC-5")]
    pub fn try_wire<Where: Serialize, E>(
        &self,
        project: impl FnMut(&Location) -> Result<Where, E>,
    ) -> Result<impl Serialize, E> {
        project_record(self, project)
    }
}

fn project_record<Where, E>(
    record: &StopRecord,
    mut project: impl FnMut(&Location) -> Result<Where, E>,
) -> Result<DecodedStopRecord<Where>, E> {
    let location = record.location.as_ref().map(&mut project).transpose()?;
    let call_stack = if record.call_stack.is_empty() {
        None
    } else {
        Some(
            record
                .call_stack
                .iter()
                .map(|frame| {
                    Ok(DecodedCallFrame {
                        callee: frame.callee.clone(),
                        location: frame.location.as_ref().map(&mut project).transpose()?,
                    })
                })
                .collect::<Result<Vec<_>, E>>()?,
        )
    };
    Ok(DecodedStopRecord {
        cause: record.cause,
        setting: record.setting,
        bound: record.bound,
        needed: record.needed,
        location,
        call_stack,
        position: record.position,
        steps: record.steps,
    })
}

impl<Where, Project> Serialize for StopRecordWire<'_, Where, Project>
where
    Where: Serialize,
    Project: Fn(&Location) -> Where,
{
    #[implements("FSL-FR-286-AC-5")]
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match project_record(self.record, |location| {
            Ok::<_, Infallible>((self.project)(location))
        }) {
            Ok(record) => record.serialize(serializer),
            Err(never) => match never {},
        }
    }
}

impl<Where: Serialize> Serialize for DecodedStopRecord<Where> {
    #[implements("FSL-FR-286-AC-5")]
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct NeededWire {
            kind: &'static str,
            amount: Option<U64String>,
            unit: &'static str,
        }

        #[derive(Serialize)]
        struct PositionWire {
            kind: &'static str,
            index: U64String,
        }

        let needed = self.needed.map(|needed| {
            let (kind, amount) = match needed.amount {
                Needed::Exact(amount) => ("exact", Some(amount)),
                Needed::AtLeast(amount) => ("at-least", Some(amount)),
                Needed::Unrepresentable => ("unrepresentable", None),
            };
            NeededWire {
                kind,
                amount: amount.map(U64String),
                unit: needed.unit.as_str(),
            }
        });
        let position = self.position.map(|position| PositionWire {
            kind: position.kind,
            index: U64String(position.index),
        });
        let mut output =
            serializer.serialize_struct("StopRecord", 7 + usize::from(self.steps.is_some()))?;
        output.serialize_field("cause", self.cause.as_str())?;
        output.serialize_field("setting", &self.setting)?;
        output.serialize_field("bound", &self.bound.map(U64String))?;
        output.serialize_field("needed", &needed)?;
        output.serialize_field("location", &self.location)?;
        output.serialize_field("call_stack", &self.call_stack)?;
        output.serialize_field("position", &position)?;
        if let Some(steps) = self.steps {
            output.serialize_field("steps", &U64String(steps))?;
        }
        output.end()
    }
}

struct U64String(u64);

impl Serialize for U64String {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for U64String {
    fn deserialize<D: Deserializer<'de>>(decoder: D) -> Result<Self, D::Error> {
        let text = String::deserialize(decoder)?;
        text.parse::<u64>()
            .ok()
            .filter(|value| value.to_string() == text)
            .map(Self)
            .ok_or_else(|| de::Error::custom("expected a canonical u64 string"))
    }
}

#[cfg(test)]
mod tests;
