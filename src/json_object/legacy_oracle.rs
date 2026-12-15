// SPDX-License-Identifier: AGPL-3.0-or-later
//! The replaced serde constructor, retained only as a differential test oracle.
use super::JsonObjectError;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::{cmp::Ordering, fmt};

pub(super) fn canonicalize(text: &str) -> Result<String, JsonObjectError> {
    use serde::Deserialize;
    let mut deserializer = serde_json::Deserializer::from_str(text);
    let value =
        ParsedJson::deserialize(&mut deserializer).map_err(|_| JsonObjectError::InvalidJson)?;
    deserializer
        .end()
        .map_err(|_| JsonObjectError::InvalidJson)?;
    canonical_text(&value)
}

#[cfg(feature = "json-object")]
enum Task<'a> {
    Value(&'a ParsedJson),
    String(&'a str),
    Number(&'a serde_json::Number),
    Raw(&'static str),
}

#[cfg(feature = "json-object")]
enum ParsedJson {
    Null,
    Boolean(bool),
    Number(serde_json::Number),
    String(String),
    Array(Vec<ParsedJson>),
    Object(Vec<(String, ParsedJson)>),
}

#[cfg(feature = "json-object")]
impl<'de> serde::Deserialize<'de> for ParsedJson {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct JsonVisitor;

        impl<'de> serde::de::Visitor<'de> for JsonVisitor {
            type Value = ParsedJson;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("one JSON value with unique object member names")
            }

            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(ParsedJson::Null)
            }

            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(ParsedJson::Null)
            }

            fn visit_bool<E>(self, value: bool) -> Result<Self::Value, E> {
                Ok(ParsedJson::Boolean(value))
            }

            fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E> {
                Ok(ParsedJson::Number(value.into()))
            }

            fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E> {
                Ok(ParsedJson::Number(value.into()))
            }

            fn visit_f64<E>(self, value: f64) -> Result<Self::Value, E>
            where
                E: serde::de::Error,
            {
                serde_json::Number::from_f64(value)
                    .map(ParsedJson::Number)
                    .ok_or_else(|| E::custom("JSON number is not finite"))
            }

            fn visit_str<E>(self, value: &str) -> Result<Self::Value, E> {
                Ok(ParsedJson::String(value.to_string()))
            }

            fn visit_string<E>(self, value: String) -> Result<Self::Value, E> {
                Ok(ParsedJson::String(value))
            }

            fn visit_seq<A>(self, mut sequence: A) -> Result<Self::Value, A::Error>
            where
                A: serde::de::SeqAccess<'de>,
            {
                let mut values = Vec::new();
                while let Some(value) = sequence.next_element()? {
                    values.push(value);
                }
                Ok(ParsedJson::Array(values))
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: serde::de::MapAccess<'de>,
            {
                let mut members: Vec<(String, ParsedJson)> = Vec::new();
                while let Some((name, value)) = map.next_entry::<String, ParsedJson>()? {
                    members.push((name, value));
                }
                // Sort once, then check adjacent names. Scanning all prior
                // names for every member makes otherwise valid wide objects
                // quadratic to admit.
                members.sort_unstable_by(|(left, _), (right, _)| left.cmp(right));
                if members.windows(2).any(|pair| pair[0].0 == pair[1].0) {
                    return Err(serde::de::Error::custom("duplicate JSON object member"));
                }
                Ok(ParsedJson::Object(members))
            }
        }

        deserializer.deserialize_any(JsonVisitor)
    }
}

#[cfg(feature = "json-object")]
fn push<T>(items: &mut Vec<T>, item: T) -> Result<(), JsonObjectError> {
    items
        .try_reserve(1)
        .map_err(|_| JsonObjectError::Allocation)?;
    items.push(item);
    Ok(())
}

#[cfg(feature = "json-object")]
fn append(output: &mut String, text: &str) -> Result<(), JsonObjectError> {
    output
        .try_reserve(text.len())
        .map_err(|_| JsonObjectError::Allocation)?;
    output.push_str(text);
    Ok(())
}

#[cfg(feature = "json-object")]
fn utf16_cmp(left: &str, right: &str) -> Ordering {
    left.encode_utf16().cmp(right.encode_utf16())
}

#[cfg(feature = "json-object")]
fn canonical_text(root: &ParsedJson) -> Result<String, JsonObjectError> {
    let mut output = String::new();
    let mut tasks = Vec::new();
    push(&mut tasks, Task::Value(root))?;
    while let Some(task) = tasks.pop() {
        match task {
            Task::Raw(text) => append(&mut output, text)?,
            Task::String(text) => {
                let escaped =
                    serde_json::to_string(text).map_err(|_| JsonObjectError::InvalidJson)?;
                append(&mut output, &escaped)?;
            }
            Task::Number(number) => {
                let value = number.as_f64().ok_or(JsonObjectError::InvalidJson)?;
                let mut buffer = ryu_js::Buffer::new();
                append(&mut output, buffer.format_finite(value))?;
            }
            Task::Value(value) => match value {
                ParsedJson::Null => append(&mut output, "null")?,
                ParsedJson::Boolean(false) => append(&mut output, "false")?,
                ParsedJson::Boolean(true) => append(&mut output, "true")?,
                ParsedJson::Number(number) => push(&mut tasks, Task::Number(number))?,
                ParsedJson::String(text) => push(&mut tasks, Task::String(text))?,
                ParsedJson::Array(values) => {
                    push(&mut tasks, Task::Raw("]"))?;
                    for (index, child) in values.iter().enumerate().rev() {
                        push(&mut tasks, Task::Value(child))?;
                        if index > 0 {
                            push(&mut tasks, Task::Raw(","))?;
                        }
                    }
                    push(&mut tasks, Task::Raw("["))?;
                }
                ParsedJson::Object(members) => {
                    let mut ordered: Vec<_> = members.iter().collect();
                    ordered.sort_by(|(left, _), (right, _)| utf16_cmp(left, right));
                    push(&mut tasks, Task::Raw("}"))?;
                    for (index, (name, child)) in ordered.iter().enumerate().rev() {
                        push(&mut tasks, Task::Value(child))?;
                        push(&mut tasks, Task::Raw(":"))?;
                        push(&mut tasks, Task::String(name))?;
                        if index > 0 {
                            push(&mut tasks, Task::Raw(","))?;
                        }
                    }
                    push(&mut tasks, Task::Raw("{"))?;
                }
            },
        }
    }
    Ok(output)
}
