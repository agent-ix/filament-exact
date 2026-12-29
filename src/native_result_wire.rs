// SPDX-License-Identifier: AGPL-3.0-or-later
//! Exact native result leaves for correlated execution transport.
//!
//! The portable FR-286 stop record remains the route's location, stack and
//! setting projection. These leaves carry the original typed cause and the
//! exact decimal-loss parts that projection cannot reconstruct.
//! Each canonical JSON leaf is `[version, kind, detail]`. Records are ordered
//! arrays, variants start with a closed tag, and integer fields use canonical
//! decimal strings. The reader checks the whole document and exact field arity.

use core::convert::Infallible;

use ix_trace_rs::implements;

use crate::{
    node_wire, Bounds, ConstructionCause, DecimalLoss, DecimalRepresentation, Integer, JsonObject,
    LimitKind, NodeKey, RoundingMode, Stop, StorageBudget,
};

use crate::{json_object::builder, value_traversal::Traversal};

#[macro_use]
mod codec;
mod stop;

pub use stop::{decode_checked_invariant_cause, encode_checked_invariant_cause};

use codec::{expect, Fault, Input, List, Output, Text, Wire};

const VERSION: &str = "filament.native-result-leaf/v1";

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

#[derive(Clone, Copy)]
struct Count(u64);

impl Wire for Count {
    fn write(&self, output: &mut Output<'_, '_>) -> codec::Result<()> {
        let mut digits = [0; 20];
        let mut number = self.0;
        let mut start = digits.len();
        loop {
            start -= 1;
            digits[start] = b'0' + u8::try_from(number % 10).map_err(|_| Fault::Invalid)?;
            number /= 10;
            if number == 0 {
                break;
            }
        }
        let decimal = core::str::from_utf8(&digits[start..]).map_err(|_| Fault::Invalid)?;
        output.string(decimal)
    }

    fn read(input: &mut Input<'_, '_, '_>) -> codec::Result<Self> {
        let text = input.string()?;
        if text.is_empty()
            || (text.len() > 1 && text.starts_with('0'))
            || !text.bytes().all(|digit| digit.is_ascii_digit())
        {
            return Err(Fault::Invalid);
        }
        text.parse().map(Self).map_err(|_| Fault::Invalid)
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

impl Wire for u32 {
    fn write(&self, output: &mut Output<'_, '_>) -> codec::Result<()> {
        Count(u64::from(*self)).write(output)
    }

    fn read(input: &mut Input<'_, '_, '_>) -> codec::Result<Self> {
        Self::try_from(Count::read(input)?.0).map_err(|_| Fault::Invalid)
    }
}

#[derive(Clone, Copy)]
struct Resources<'a> {
    bounds: &'a Bounds,
    storage: &'a StorageBudget,
}

impl Resources<'_> {
    fn with_owner<T>(
        self,
        run: impl FnOnce(&mut Traversal<'_, Infallible>) -> codec::Result<T>,
    ) -> Result<T> {
        crate::value_traversal::bounded(self.bounds, self.storage, |traversal| {
            match run(traversal) {
                Ok(value) => Ok(Ok(Ok(value))),
                Err(Fault::Invalid) => Ok(Ok(Err(NativeResultWireError::Invalid))),
                Err(Fault::Access(error)) => Err(error),
                Err(Fault::Stopped(stop)) => Ok(Err(stop)),
            }
        })?
    }

    fn encode<T: Wire>(
        self,
        kind: &str,
        make_detail: impl FnOnce() -> Result<T>,
    ) -> Result<JsonObject> {
        self.bounds.poll()?;
        self.bounds.check(LimitKind::ValueOccurrences, 1)?;
        let detail = make_detail()?;
        let text = self.with_owner(|traversal| {
            let mut output = Output {
                text: Text::new(),
                traversal,
                bounds: self.bounds,
            };
            output.raw("[")?;
            output.string(VERSION)?;
            output.raw(",")?;
            output.string(kind)?;
            output.raw(",")?;
            detail.write(&mut output)?;
            output.raw("]")?;
            Ok(output.text)
        })?;
        Ok(JsonObject::from_canonical_output(text))
    }

    fn decode<T: Wire>(self, kind: &str, text: &str) -> Result<T> {
        let canonical = self.canonical(text)?;
        if canonical.canonical_text() != text {
            return Err(NativeResultWireError::Invalid);
        }
        drop(canonical);
        self.with_owner(|traversal| {
            let mut input = Input::new(text, traversal);
            expect(&mut input, b'[')?;
            if &*input.string()? != VERSION {
                return Err(Fault::Invalid);
            }
            expect(&mut input, b',')?;
            if &*input.string()? != kind {
                return Err(Fault::Invalid);
            }
            expect(&mut input, b',')?;
            let detail = T::read(&mut input)?;
            expect(&mut input, b']')?;
            if input.peek()?.is_some() {
                return Err(Fault::Invalid);
            }
            Ok(detail)
        })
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

    fn text(self, original: &str) -> Result<Text> {
        self.bounds.check(
            LimitKind::TextInputBytes,
            crate::length_amount(original.len()),
        )?;
        self.with_owner(|traversal| {
            let mut text = Text::new();
            builder::append(&mut text, original, traversal)?;
            Ok(text)
        })
    }

    fn list<T>(self, items: impl IntoIterator<Item = Result<T>>) -> Result<List<T>> {
        let mut list = List::new();
        for item in items {
            let item = item?;
            self.with_owner(|traversal| Ok(traversal.push_pending(&mut list, item)?))?;
        }
        Ok(list)
    }

    fn integer(self, value: &Integer) -> Result<Text> {
        let text = value.to_decimal_text(self.bounds, self.storage)?;
        self.text(text.as_str())
    }

    fn read_integer(self, text: &str) -> Result<Integer> {
        Integer::parse_canonical(text, self.bounds).map_err(|stop| match stop {
            Stop::Semantic(crate::SemanticStop::IntegerSpelling) => NativeResultWireError::Invalid,
            stop => NativeResultWireError::Stopped(stop),
        })
    }

    fn node(self, node: &NodeKey) -> Result<Text> {
        let text = node_wire::node_key_to_text(node, self.bounds, self.storage)?;
        self.text(text.as_str())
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
    wire.encode("stop", || stop::StopWire::of(stop, wire))
}

/// Reconstruct the original kernel stop and its native payload.
#[implements("FSL-FR-1059-AC-3")]
pub fn decode_stop(text: &str, bounds: &Bounds, storage: &StorageBudget) -> Result<Stop> {
    let wire = Resources { bounds, storage };
    wire.decode::<stop::StopWire>("stop", text)?.restore(wire)
}

/// Serialize one checked construction cause, including a wrong arity's counts.
pub fn encode_construction_cause(
    cause: ConstructionCause,
    bounds: &Bounds,
    storage: &StorageBudget,
) -> Result<JsonObject> {
    let wire = Resources { bounds, storage };
    wire.encode("construction-cause", || {
        Ok(stop::ConstructionCauseWire::from(cause))
    })
}

/// Reconstruct one checked construction cause, checking native coordinate bounds.
pub fn decode_construction_cause(
    text: &str,
    bounds: &Bounds,
    storage: &StorageBudget,
) -> Result<ConstructionCause> {
    let wire = Resources { bounds, storage };
    wire.decode::<stop::ConstructionCauseWire>("construction-cause", text)?
        .try_into()
}

wire_record! {
    struct DecimalLossWire {
        numerator: Text,
        cofactor: Text,
        twos: Count,
        fives: Count,
        coefficient: Text,
        scale: u32,
        mode: Text,
    }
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
    wire.encode("decimal-loss", || {
        Ok(DecimalLossWire {
            numerator: wire.integer(loss.exact_numerator())?,
            cofactor: wire.integer(cofactor)?,
            twos: Count(twos),
            fives: Count(fives),
            coefficient: wire.integer(loss.rounded_coefficient())?,
            scale: loss.rounded_scale(),
            mode: wire.text(loss.mode().as_str())?,
        })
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
    let leaf: DecimalLossWire = wire.decode("decimal-loss", text)?;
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
