// SPDX-License-Identifier: AGPL-3.0-or-later
//! The single construction parser, with flat owned frames and caller admission.

use alloc::string::String;
use core::cmp::Ordering;
use ix_trace_rs::implements;

use super::JsonObjectError;
use crate::value_funding::{Funding, Worklist};
use crate::OperationError;

mod cursor;
mod number;
pub(super) use cursor::walk;

pub(crate) enum Failure<E> {
    Invalid,
    Funding(OperationError<E>),
}
impl<E> From<OperationError<E>> for Failure<E> {
    #[implements("FR-385-AC-9", "FR-418-AC-13")]
    fn from(original: OperationError<E>) -> Self {
        Self::Funding(original)
    }
}
type Result<T, E> = core::result::Result<T, Failure<E>>;

pub(crate) struct LeasedString {
    pub(crate) text: String,
    pub(crate) lease: Option<crate::StorageLease>,
}

impl LeasedString {
    pub(crate) fn new() -> Self {
        Self {
            text: String::new(),
            lease: None,
        }
    }
}

impl core::ops::Deref for LeasedString {
    type Target = str;

    fn deref(&self) -> &str {
        &self.text
    }
}

#[implements("FR-385-AC-9", "FR-418-AC-13")]
pub(crate) fn append<E>(
    out: &mut LeasedString,
    value: &str,
    funding: &mut Funding<'_, E>,
) -> Result<(), E> {
    let required = append_length(out.len(), value.len())?;
    let growth = if required > out.text.capacity() {
        // Doubling is an amortized copy policy, not an input ceiling. Near the
        // native layout limit use the representable required block instead.
        let doubled = out
            .text
            .capacity()
            .max(4)
            .checked_mul(2)
            .filter(|count| core::alloc::Layout::array::<u8>(*count).is_ok());
        Some(doubled.unwrap_or(required).max(required))
    } else {
        None
    };
    funding.poll()?;
    if let Some(capacity) = growth {
        let next = funding.workspace(capacity, 1)?;
        funding.block(capacity)?;
        let mut replacement = String::new();
        replacement
            .try_reserve_exact(capacity)
            .map_err(|_| OperationError::Allocation {
                requested: capacity,
            })?;
        for scalar in out.text.chars() {
            funding.poll()?;
            replacement.push(scalar);
        }
        out.text = replacement;
        out.lease = next;
    }
    for scalar in value.chars() {
        funding.poll()?;
        out.text.push(scalar);
    }
    Ok(())
}

#[implements("FR-385-AC-9", "FR-418-AC-13")]
pub(super) fn append_length<E>(
    current: usize,
    additional: usize,
) -> core::result::Result<usize, OperationError<E>> {
    let required = current
        .checked_add(additional)
        .ok_or(OperationError::Capacity {
            requested: usize::MAX,
        })?;
    core::alloc::Layout::array::<u8>(required).map_err(|_| OperationError::Capacity {
        requested: required,
    })?;
    Ok(required)
}

pub(crate) struct Parser<'a, 'f, 'p, E> {
    text: &'a str,
    at: usize,
    pub(crate) funding: &'f mut Funding<'p, E>,
}

#[derive(Clone, Copy)]
enum State {
    ArrayFirst,
    ArrayValue,
    ArrayComma,
    ObjectFirst,
    ObjectKey,
    ObjectColon,
    ObjectValue,
    ObjectComma,
}
struct Child {
    key: Option<LeasedString>,
    value: LeasedString,
}
struct Frame {
    state: State,
    children: Worklist<Child>,
    key: Option<LeasedString>,
}

impl<'a, 'f, 'p, E> Parser<'a, 'f, 'p, E> {
    pub(crate) fn new(text: &'a str, funding: &'f mut Funding<'p, E>) -> Self {
        Self {
            text,
            at: 0,
            funding,
        }
    }

    #[implements("FR-385-AC-9", "FR-418-AC-13")]
    pub(crate) fn peek(&mut self) -> Result<Option<u8>, E> {
        self.funding.poll()?;
        Ok(self.text.as_bytes().get(self.at).copied())
    }
    #[implements("FR-385-AC-9", "FR-418-AC-13")]
    pub(crate) fn take(&mut self) -> Result<u8, E> {
        let value = self.peek()?.ok_or(Failure::Invalid)?;
        self.at += 1;
        Ok(value)
    }
    #[implements("FR-385-AC-8", "FR-385-AC-9")]
    fn whitespace(&mut self) -> Result<(), E> {
        while matches!(self.peek()?, Some(b' ' | b'\r' | b'\n' | b'\t')) {
            self.at += 1;
        }
        Ok(())
    }
    #[implements("FR-385-AC-8", "FR-385-AC-9")]
    fn hex(&mut self) -> Result<u16, E> {
        let mut value = 0_u16;
        for _ in 0..4 {
            let digit = match self.take()? {
                digit @ b'0'..=b'9' => digit - b'0',
                digit @ b'a'..=b'f' => digit - b'a' + 10,
                digit @ b'A'..=b'F' => digit - b'A' + 10,
                _ => return Err(Failure::Invalid),
            };
            self.funding.poll()?;
            value = value * 16 + u16::from(digit);
        }
        Ok(value)
    }
    #[implements("FR-385-AC-8", "FR-385-AC-9")]
    pub(crate) fn string(&mut self) -> Result<LeasedString, E> {
        if self.take()? != b'"' {
            return Err(Failure::Invalid);
        }
        let mut output = LeasedString::new();
        while let Some(scalar) = self.string_scalar()? {
            self.funding.poll()?;
            let mut bytes = [0_u8; 4];
            append(&mut output, scalar.encode_utf8(&mut bytes), self.funding)?;
        }
        Ok(output)
    }

    #[implements("FR-385-AC-8", "FR-385-AC-9", "FR-385-AC-11")]
    fn string_scalar(&mut self) -> Result<Option<char>, E> {
        let byte = self.peek()?.ok_or(Failure::Invalid)?;
        if byte == b'"' {
            self.at += 1;
            return Ok(None);
        }
        let scalar = if byte == b'\\' {
            self.at += 1;
            match self.take()? {
                b'"' => '"',
                b'\\' => '\\',
                b'/' => '/',
                b'b' => '\u{8}',
                b'f' => '\u{c}',
                b'n' => '\n',
                b'r' => '\r',
                b't' => '\t',
                b'u' => {
                    let first = self.hex()?;
                    let scalar = if (0xd800..=0xdbff).contains(&first) {
                        if self.take()? != b'\\' || self.take()? != b'u' {
                            return Err(Failure::Invalid);
                        }
                        let second = self.hex()?;
                        if !(0xdc00..=0xdfff).contains(&second) {
                            return Err(Failure::Invalid);
                        }
                        self.funding.poll()?;
                        0x10000 + (u32::from(first) - 0xd800) * 1024 + u32::from(second) - 0xdc00
                    } else {
                        u32::from(first)
                    };
                    self.funding.poll()?;
                    char::from_u32(scalar).ok_or(Failure::Invalid)?
                }
                _ => return Err(Failure::Invalid),
            }
        } else {
            if byte < 0x20 {
                return Err(Failure::Invalid);
            }
            // One UTF-8 decode consumes at most four typed-str bytes.
            self.funding.poll()?;
            let scalar = self.text[self.at..]
                .chars()
                .next()
                .ok_or(Failure::Invalid)?;
            self.at += scalar.len_utf8();
            scalar
        };
        Ok(Some(scalar))
    }
    #[implements("FR-385-AC-8", "FR-385-AC-9")]
    fn keyword(&mut self, expected: &str) -> Result<LeasedString, E> {
        self.take_keyword(expected)?;
        let mut output = LeasedString::new();
        append(&mut output, expected, self.funding)?;
        Ok(output)
    }

    fn take_keyword(&mut self, expected: &str) -> Result<(), E> {
        for byte in expected.bytes() {
            if self.take()? != byte {
                return Err(Failure::Invalid);
            }
        }
        Ok(())
    }
    #[implements("FR-385-AC-8", "FR-385-AC-9", "FR-385-AC-10")]
    fn value(&mut self, frames: &mut Worklist<Frame>) -> Result<Option<LeasedString>, E> {
        self.whitespace()?;
        match self.peek()? {
            Some(b'[' | b'{') => {
                // The former serde owner starts at128 and rejects entry at0.
                if frames.len() >= 127 {
                    return Err(Failure::Invalid);
                }
                let state = if self.take()? == b'[' {
                    State::ArrayFirst
                } else {
                    State::ObjectFirst
                };
                self.funding.poll()?; // eventual frame/child-buffer release
                self.funding.push_pending(
                    frames,
                    Frame {
                        state,
                        children: Worklist::new(),
                        key: None,
                    },
                )?;
                Ok(None)
            }
            Some(b'"') => {
                let decoded = self.string()?;
                let mut output = LeasedString::new();
                quote(&mut output, &decoded, self.funding)?;
                Ok(Some(output))
            }
            Some(b'n') => self.keyword("null").map(Some),
            Some(b't') => self.keyword("true").map(Some),
            Some(b'f') => self.keyword("false").map(Some),
            Some(b'-' | b'0'..=b'9') => self.number().map(Some),
            _ => Err(Failure::Invalid),
        }
    }
    #[implements("FR-385-AC-8", "FR-385-AC-9", "FR-385-AC-10")]
    fn finish_frame(&mut self, frames: &mut Worklist<Frame>) -> Result<LeasedString, E> {
        self.funding.poll()?;
        let frame = frames.pop().ok_or(Failure::Invalid)?;
        let object = matches!(frame.state, State::ObjectFirst | State::ObjectComma);
        let ordered = if object {
            let ordered =
                self.funding
                    .sorted_indices(frame.children.len(), |left, right, funding| {
                        funding.poll()?;
                        utf16_compare(
                            frame.children[left]
                                .key
                                .as_deref()
                                .ok_or(Failure::Invalid)?,
                            frame.children[right]
                                .key
                                .as_deref()
                                .ok_or(Failure::Invalid)?,
                            funding,
                        )
                    })?;
            let mut previous: Option<&str> = None;
            for index in ordered.iter() {
                self.funding.poll()?;
                let child = &frame.children[*index];
                let key = child.key.as_deref().ok_or(Failure::Invalid)?;
                if let Some(previous) = previous {
                    if utf16_compare(previous, key, self.funding)? == Ordering::Equal {
                        return Err(Failure::Invalid);
                    }
                }
                previous = Some(key);
            }
            Some(ordered)
        } else {
            None
        };
        let mut output = LeasedString::new();
        append(&mut output, if object { "{" } else { "[" }, self.funding)?;
        if let Some(ordered) = ordered {
            for (position, index) in ordered.iter().copied().enumerate() {
                self.funding.poll()?;
                let child = &frame.children[index];
                let key = child.key.as_deref().ok_or(Failure::Invalid)?;
                if position != 0 {
                    append(&mut output, ",", self.funding)?;
                }
                quote(&mut output, key, self.funding)?;
                append(&mut output, ":", self.funding)?;
                append(&mut output, &child.value, self.funding)?;
            }
        } else {
            for (position, child) in frame.children.iter().enumerate() {
                self.funding.poll()?;
                if position != 0 {
                    append(&mut output, ",", self.funding)?;
                }
                append(&mut output, &child.value, self.funding)?;
            }
        }
        append(&mut output, if object { "}" } else { "]" }, self.funding)?;
        Ok(output)
    }
    #[implements("FR-385-AC-8", "FR-385-AC-9", "FR-418-AC-13")]
    fn parse(&mut self) -> Result<LeasedString, E> {
        let mut frames = Worklist::new();
        let mut completed = self.value(&mut frames)?;
        loop {
            if let Some(value) = completed.take() {
                self.funding.poll()?;
                let Some(frame) = frames.last_mut() else {
                    self.whitespace()?;
                    if self.peek()?.is_some() {
                        return Err(Failure::Invalid);
                    }
                    return Ok(value);
                };
                let key = frame.key.take();
                self.funding.poll()?; // cleanup of the owned child slot
                self.funding
                    .push_pending(&mut frame.children, Child { key, value })?;
                frame.state = match frame.state {
                    State::ArrayFirst | State::ArrayValue => State::ArrayComma,
                    State::ObjectValue => State::ObjectComma,
                    _ => return Err(Failure::Invalid),
                };
            }
            self.whitespace()?;
            self.funding.poll()?;
            let state = frames.last().ok_or(Failure::Invalid)?.state;
            match state {
                State::ArrayFirst | State::ArrayComma if self.peek()? == Some(b']') => {
                    self.at += 1;
                    completed = Some(self.finish_frame(&mut frames)?);
                }
                State::ObjectFirst | State::ObjectComma if self.peek()? == Some(b'}') => {
                    self.at += 1;
                    completed = Some(self.finish_frame(&mut frames)?);
                }
                State::ArrayComma | State::ObjectComma => {
                    if self.take()? != b',' {
                        return Err(Failure::Invalid);
                    }
                    frames.last_mut().ok_or(Failure::Invalid)?.state =
                        if matches!(state, State::ArrayComma) {
                            State::ArrayValue
                        } else {
                            State::ObjectKey
                        };
                }
                State::ObjectFirst | State::ObjectKey => {
                    let key = self.string()?;
                    let frame = frames.last_mut().ok_or(Failure::Invalid)?;
                    self.funding.poll()?;
                    frame.key = Some(key);
                    frame.state = State::ObjectColon;
                }
                State::ObjectColon => {
                    if self.take()? != b':' {
                        return Err(Failure::Invalid);
                    }
                    frames.last_mut().ok_or(Failure::Invalid)?.state = State::ObjectValue;
                }
                State::ArrayFirst | State::ArrayValue | State::ObjectValue => {
                    completed = self.value(&mut frames)?;
                }
            }
        }
    }
}

#[implements("FR-385-AC-8", "FR-385-AC-9")]
fn utf16_compare<E>(left: &str, right: &str, funding: &mut Funding<'_, E>) -> Result<Ordering, E> {
    let (mut left, mut right) = (left.encode_utf16(), right.encode_utf16());
    loop {
        funding.poll()?;
        match (left.next(), right.next()) {
            (Some(left), Some(right)) if left == right => {}
            (Some(left), Some(right)) => return Ok(left.cmp(&right)),
            (None, None) => return Ok(Ordering::Equal),
            (None, _) => return Ok(Ordering::Less),
            (_, None) => return Ok(Ordering::Greater),
        }
    }
}

#[implements("FR-385-AC-8", "FR-385-AC-9")]
pub(crate) fn quote<E>(
    output: &mut LeasedString,
    value: &str,
    funding: &mut Funding<'_, E>,
) -> Result<(), E> {
    append(output, "\"", funding)?;
    let mut chars = value.chars();
    loop {
        funding.poll()?;
        let Some(scalar) = chars.next() else { break };
        if let Some(escape) = fixed_escape(scalar) {
            append(output, escape, funding)?;
            continue;
        }
        match scalar {
            scalar if scalar < '\u{20}' => {
                let digits = b"0123456789abcdef";
                let value = scalar as u32;
                let escaped = [
                    b'\\',
                    b'u',
                    b'0',
                    b'0',
                    digits[(value / 16) as usize],
                    digits[(value % 16) as usize],
                ];
                let text = core::str::from_utf8(&escaped).expect("six ASCII JSON escape bytes");
                append(output, text, funding)?;
            }
            scalar => {
                let mut bytes = [0; 4];
                append(output, scalar.encode_utf8(&mut bytes), funding)?;
            }
        }
    }
    append(output, "\"", funding)
}

fn fixed_escape(scalar: char) -> Option<&'static str> {
    match scalar {
        '"' => Some("\\\""),
        '\\' => Some("\\\\"),
        '\u{8}' => Some("\\b"),
        '\u{c}' => Some("\\f"),
        '\n' => Some("\\n"),
        '\r' => Some("\\r"),
        '\t' => Some("\\t"),
        _ => None,
    }
}

pub(crate) fn quoted_bytes<E>(text: &str, funding: &mut Funding<'_, E>) -> Result<u128, E> {
    let mut bytes = 2_u128;
    for scalar in text.chars() {
        funding.poll()?;
        let width = match fixed_escape(scalar) {
            Some(escape) => escape.len(),
            None if scalar < '\u{20}' => 6,
            None => scalar.len_utf8(),
        };
        bytes += u128::from(crate::length_amount(width));
    }
    Ok(bytes)
}

#[implements("FR-385-AC-8", "FR-385-AC-9", "FR-385-AC-10", "FR-418-AC-13")]
pub(super) fn construct<E>(
    text: &str,
    funding: &mut Funding<'_, E>,
) -> core::result::Result<core::result::Result<LeasedString, JsonObjectError>, OperationError<E>> {
    funding.poll()?;
    let result = Parser {
        text,
        at: 0,
        funding,
    }
    .parse();
    match result {
        Ok(output) => {
            funding.poll()?;
            Ok(Ok(output))
        }
        Err(Failure::Invalid) => Ok(Err(JsonObjectError::InvalidJson)),
        Err(Failure::Funding(original)) => Err(original),
    }
}
