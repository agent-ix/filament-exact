// SPDX-License-Identifier: AGPL-3.0-or-later
//! Ordered access to the already canonicalized spelling.

use ix_trace_rs::implements;

use super::{Failure, Parser};
use crate::json_object::{JsonEvent, JsonObjectError};
use crate::operation_result::Failure as Halt;
use crate::value_traversal::{Traversal, Worklist};
use crate::{Bounds, LimitKind, Needed, SemanticStop, Stop};

struct Frame {
    object: bool,
    count: usize,
}

struct Cursor<'a, 'f, 'p, E> {
    parser: Parser<'a, 'f, 'p, E>,
    bounds: &'f Bounds,
    frames: Worklist<Frame>,
    occurrences: u128,
}

impl<E> From<Failure<E>> for Halt<E> {
    fn from(failure: Failure<E>) -> Self {
        match failure {
            Failure::Invalid => {
                Stop::Semantic(SemanticStop::JsonObject(JsonObjectError::InvalidJson)).into()
            }
            Failure::Access(error) => error.into(),
        }
    }
}

type Visit<'visit, 'value> =
    dyn FnMut(JsonEvent<'value>) -> core::result::Result<(), Stop> + 'visit;

#[implements("FR-385-AC-11")]
pub(in crate::json_object) fn walk<'a, E>(
    text: &'a str,
    bounds: &Bounds,
    traversal: &mut Traversal<'_, E>,
    receive: &mut Visit<'_, 'a>,
) -> core::result::Result<(), Halt<E>> {
    bounds.poll()?;
    bounds.check(LimitKind::TextInputBytes, crate::length_amount(text.len()))?;
    let mut cursor = Cursor {
        parser: Parser::new(text, traversal),
        bounds,
        frames: Worklist::new(),
        occurrences: 0,
    };
    cursor.value(receive)?;
    while let Some(frame) = cursor.frames.last() {
        let object = frame.object;
        let closing = if object { b'}' } else { b']' };
        if cursor.parser.peek()? == Some(closing) {
            cursor.parser.take()?;
            let frame = cursor.frames.pop().ok_or(Failure::Invalid)?;
            let event = if object {
                JsonEvent::ObjectEnd(frame.count)
            } else {
                JsonEvent::ArrayEnd(frame.count)
            };
            receive(event)?;
            continue;
        }
        if frame.count != 0 && cursor.parser.take()? != b',' {
            return Err(Failure::Invalid.into());
        }
        if object {
            cursor.admit_occurrence()?;
            cursor.string(JsonEvent::KeyStart, receive)?;
            if cursor.parser.take()? != b':' {
                return Err(Failure::Invalid.into());
            }
        }
        cursor.frames.last_mut().ok_or(Failure::Invalid)?.count += 1;
        cursor.value(receive)?;
    }
    if cursor.parser.peek()?.is_some() {
        return Err(Failure::Invalid.into());
    }
    Ok(())
}

impl<'a, E> Cursor<'a, '_, '_, E> {
    fn admit_occurrence(&mut self) -> core::result::Result<(), Stop> {
        self.bounds.poll()?;
        self.occurrences += 1;
        self.bounds.check_needed(
            LimitKind::ValueOccurrences,
            Needed::from_size(self.occurrences),
        )
    }

    fn value(&mut self, receive: &mut Visit<'_, 'a>) -> core::result::Result<(), Halt<E>> {
        self.admit_occurrence()?;
        match self.parser.peek()? {
            Some(first @ (b'[' | b'{')) => {
                self.parser.take()?;
                let object = first == b'{';
                self.parser
                    .traversal
                    .push_pending(&mut self.frames, Frame { object, count: 0 })?;
                let event = if object {
                    JsonEvent::ObjectStart
                } else {
                    JsonEvent::ArrayStart
                };
                receive(event)?;
            }
            Some(b'"') => self.string(JsonEvent::StringStart, receive)?,
            Some(b'n') => {
                self.parser.take_keyword("null")?;
                receive(JsonEvent::Null)?;
            }
            Some(first @ (b't' | b'f')) => {
                let value = first == b't';
                self.parser
                    .take_keyword(if value { "true" } else { "false" })?;
                receive(JsonEvent::Boolean(value))?;
            }
            Some(b'-' | b'0'..=b'9') => {
                receive(JsonEvent::Number(self.parser.canonical_number()?))?;
            }
            _ => return Err(Failure::Invalid.into()),
        }
        Ok(())
    }

    fn string(
        &mut self,
        start: JsonEvent<'a>,
        receive: &mut Visit<'_, 'a>,
    ) -> core::result::Result<(), Halt<E>> {
        if self.parser.take()? != b'"' {
            return Err(Failure::Invalid.into());
        }
        receive(start)?;
        let mut count = 0;
        while let Some(character) = self.parser.string_scalar()? {
            count += 1;
            receive(JsonEvent::Scalar(character))?;
        }
        receive(JsonEvent::StringEnd(count))?;
        Ok(())
    }
}
