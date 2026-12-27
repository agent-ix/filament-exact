// SPDX-License-Identifier: AGPL-3.0-or-later
//! Exact native result leaves for correlated execution transport.
//!
//! The portable FR-286 stop record remains the route's location, stack and
//! setting projection. These leaves carry the original typed cause and the
//! exact decimal-loss parts that projection cannot reconstruct.

use alloc::{string::String, string::ToString};

use ix_trace_rs::implements;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{
    node_wire, Bounds, ConstructionCause, DecimalLoss, DecimalRepresentation, Integer, JsonObject,
    LimitKind, NodeKey, RoundingMode, Stop, StorageBudget,
};

mod stop;

/// A typed refusal of native result-leaf encoding or reconstruction.
#[derive(Debug, thiserror::Error)]
pub enum NativeResultWireError {
    /// The leaf is malformed, has unknown fields, or violated its canonical form.
    #[error("invalid native result leaf")]
    Invalid,
    /// The caller's wire bounds or storage owner refused an operation.
    #[error("native result leaf stopped: {0:?}")]
    Stopped(Stop),
}

impl From<Stop> for NativeResultWireError {
    fn from(stop: Stop) -> Self {
        Self::Stopped(stop)
    }
}

type Result<T> = core::result::Result<T, NativeResultWireError>;

#[derive(Serialize, Deserialize)]
enum Version {
    #[serde(rename = "filament.native-result-leaf/v1")]
    V1,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Leaf<T> {
    version: Version,
    detail: T,
}

#[derive(Clone, Copy)]
struct Count(u64);

impl Serialize for Count {
    fn serialize<S: Serializer>(&self, serializer: S) -> core::result::Result<S::Ok, S::Error> {
        serializer.collect_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Count {
    fn deserialize<D: Deserializer<'de>>(decoder: D) -> core::result::Result<Self, D::Error> {
        let text = <&str>::deserialize(decoder)?;
        if text.is_empty()
            || (text.len() > 1 && text.starts_with('0'))
            || !text.bytes().all(|digit| digit.is_ascii_digit())
        {
            return Err(serde::de::Error::custom("noncanonical unsigned decimal"));
        }
        text.parse().map(Self).map_err(serde::de::Error::custom)
    }
}

impl Count {
    fn native(self) -> Result<usize> {
        usize::try_from(self.0).map_err(|_| NativeResultWireError::Invalid)
    }
}

impl From<usize> for Count {
    fn from(value: usize) -> Self {
        Self(crate::length_amount(value))
    }
}

#[derive(Clone, Copy)]
struct Resources<'a> {
    bounds: &'a Bounds,
    storage: &'a StorageBudget,
}

impl Resources<'_> {
    fn encode(self, detail: impl Serialize) -> Result<JsonObject> {
        self.bounds.poll()?;
        let text = serde_json::to_string(&Leaf {
            version: Version::V1,
            detail,
        })
        .map_err(|_| NativeResultWireError::Invalid)?;
        self.canonical(&text)
    }

    fn decode<T: serde::de::DeserializeOwned>(self, text: &str) -> Result<T> {
        let canonical = self.canonical(text)?;
        if canonical.canonical_text() != text {
            return Err(NativeResultWireError::Invalid);
        }
        let leaf: Leaf<T> =
            serde_json::from_str(text).map_err(|_| NativeResultWireError::Invalid)?;
        Ok(leaf.detail)
    }

    fn canonical(self, text: &str) -> Result<JsonObject> {
        self.bounds.poll()?;
        self.bounds
            .check(LimitKind::TextInputBytes, crate::length_amount(text.len()))?;
        JsonObject::from_json_text(text, self.bounds, self.storage).map_err(|stop| match stop {
            Stop::Semantic(crate::SemanticStop::JsonObject(
                crate::JsonObjectError::InvalidJson,
            )) => NativeResultWireError::Invalid,
            stop => NativeResultWireError::Stopped(stop),
        })
    }

    fn integer(self, value: &Integer) -> Result<String> {
        let text = value.to_decimal_text(self.bounds, self.storage)?;
        Ok(text.as_str().to_string())
    }

    fn read_integer(self, text: &str) -> Result<Integer> {
        Integer::parse_canonical(text, self.bounds, self.storage).map_err(|stop| match stop {
            Stop::Semantic(crate::SemanticStop::IntegerSpelling) => NativeResultWireError::Invalid,
            stop => NativeResultWireError::Stopped(stop),
        })
    }

    fn node(self, node: &NodeKey) -> Result<String> {
        let text = node_wire::node_key_to_text(node, self.bounds, self.storage)?;
        Ok(text.as_str().to_string())
    }

    fn read_node(self, text: &str) -> Result<NodeKey> {
        let node =
            node_wire::node_key_from_text(text, self.bounds, self.storage).map_err(|stop| {
                match stop {
                    Stop::Semantic(_) => NativeResultWireError::Invalid,
                    stop => NativeResultWireError::Stopped(stop),
                }
            })?;
        if node_wire::node_key_to_text(&node, self.bounds, self.storage)?.as_str() != text {
            return Err(NativeResultWireError::Invalid);
        }
        Ok(node)
    }
}

/// Serialize the original kernel stop under the transport's independent bounds.
#[implements("FSL-FR-1059-AC-3")]
pub fn encode_stop(stop: &Stop, bounds: &Bounds, storage: &StorageBudget) -> Result<JsonObject> {
    let wire = Resources { bounds, storage };
    wire.encode(stop::StopWire::of(stop, wire)?)
}

/// Reconstruct the original kernel stop and its native payload.
#[implements("FSL-FR-1059-AC-3")]
pub fn decode_stop(text: &str, bounds: &Bounds, storage: &StorageBudget) -> Result<Stop> {
    let wire = Resources { bounds, storage };
    wire.decode::<stop::StopWire>(text)?.read(wire)
}

/// Serialize one checked construction cause, including a wrong arity's counts.
pub fn encode_construction_cause(
    cause: ConstructionCause,
    bounds: &Bounds,
    storage: &StorageBudget,
) -> Result<JsonObject> {
    let wire = Resources { bounds, storage };
    wire.encode(stop::ConstructionCauseWire::from(cause))
}

/// Reconstruct one checked construction cause, checking native coordinate bounds.
pub fn decode_construction_cause(
    text: &str,
    bounds: &Bounds,
    storage: &StorageBudget,
) -> Result<ConstructionCause> {
    let wire = Resources { bounds, storage };
    wire.decode::<stop::ConstructionCauseWire>(text)?.try_into()
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DecimalLossWire {
    numerator: String,
    cofactor: String,
    twos: Count,
    fives: Count,
    coefficient: String,
    scale: u32,
    mode: String,
}

/// Serialize an exact decimal-loss record without expanding its denominator.
#[implements("FSL-FR-1059-AC-3", "FR-418-AC-25")]
pub fn encode_decimal_loss(
    loss: &DecimalLoss,
    bounds: &Bounds,
    storage: &StorageBudget,
) -> Result<JsonObject> {
    let wire = Resources { bounds, storage };
    let (cofactor, twos, fives) = loss.exact_denominator_factors();
    wire.encode(DecimalLossWire {
        numerator: wire.integer(loss.exact_numerator())?,
        cofactor: wire.integer(cofactor)?,
        twos: Count(twos),
        fives: Count(fives),
        coefficient: wire.integer(loss.rounded_coefficient())?,
        scale: loss.rounded_scale(),
        mode: loss.mode().as_str().to_string(),
    })
}

/// Reconstruct a decimal loss with its original factors and rounded representation.
#[implements("FSL-FR-1059-AC-3", "FR-418-AC-25")]
pub fn decode_decimal_loss(
    text: &str,
    bounds: &Bounds,
    storage: &StorageBudget,
) -> Result<DecimalLoss> {
    let wire = Resources { bounds, storage };
    let leaf: DecimalLossWire = wire.decode(text)?;
    let mode = RoundingMode::from_code(&leaf.mode).ok_or(NativeResultWireError::Invalid)?;
    let numerator = wire.read_integer(&leaf.numerator)?;
    let cofactor = wire.read_integer(&leaf.cofactor)?;
    let coefficient = wire.read_integer(&leaf.coefficient)?;
    DecimalLoss::from_canonical_factored(
        (numerator, cofactor),
        (leaf.twos.0, leaf.fives.0),
        DecimalRepresentation::new(coefficient, leaf.scale),
        mode,
        bounds,
        storage,
    )?
    .ok_or(NativeResultWireError::Invalid)
}

#[cfg(test)]
mod tests;
