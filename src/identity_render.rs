// SPDX-License-Identifier: AGPL-3.0-or-later
//! The sinks behind original `NodeKey` and `EffectiveId` rendering (FR-420).
//!
//! Ordinary `Display` and `Debug` run the rendering core over [`Plain`], which
//! forwards to the formatter.

use crate::{Bounds, Needed, PhysicalStop, Stop, StorageBudget, StorageLease};
use alloc::{string::String, vec::Vec};
use core::fmt;
use core::fmt::Write;

/// Where one rendering writes, and how it admits its private worklist.
pub(crate) trait RenderSink: fmt::Write {
    /// Admission before one pending-worklist step.
    fn step(&mut self) -> fmt::Result;
    /// Admission and growth for one worklist entry, then the push.
    fn push<T>(&mut self, pending: &mut Vec<T>, item: T) -> fmt::Result;
    fn debug_text(&mut self, text: &str) -> fmt::Result;
}

/// Ordinary rendering: forwards to the formatter with no admission.
pub(crate) struct Plain<'a, 'b>(pub(crate) &'a mut fmt::Formatter<'b>);

impl fmt::Write for Plain<'_, '_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.0.write_str(text)
    }
}

impl RenderSink for Plain<'_, '_> {
    fn step(&mut self) -> fmt::Result {
        Ok(())
    }

    fn push<T>(&mut self, pending: &mut Vec<T>, item: T) -> fmt::Result {
        pending.push(item);
        Ok(())
    }
    fn debug_text(&mut self, text: &str) -> fmt::Result {
        write!(self, "{text:?}")
    }
}

/// One original rendering core, generic over its sink.
pub(crate) trait Render {
    fn render<S: RenderSink>(&self, sink: &mut S) -> fmt::Result;
}

/// The canonical rendered identity with its live output storage owner.
pub struct IdentityText {
    text: String,
    _storage: Option<StorageLease>,
}
impl IdentityText {
    /// The complete canonical spelling.
    pub fn as_str(&self) -> &str {
        &self.text
    }
}
impl core::ops::Deref for IdentityText {
    type Target = str;
    fn deref(&self) -> &str {
        self.as_str()
    }
}
impl fmt::Debug for IdentityText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.text.fmt(f)
    }
}

struct BoundedSink<'a> {
    bounds: &'a Bounds,
    storage: &'a StorageBudget,
    text: String,
    output: Option<StorageLease>,
    pending: Option<StorageLease>,
    failure: Option<Stop>,
}

impl BoundedSink<'_> {
    fn latch<T>(&mut self, result: Result<T, Stop>) -> Result<T, fmt::Error> {
        result.map_err(|stop| {
            self.failure = Some(stop);
            fmt::Error
        })
    }
    fn capacity<T>(&mut self, length: usize, required: usize) -> Result<usize, fmt::Error> {
        let limit = length
            .checked_mul(2)
            .unwrap_or(usize::MAX)
            .max(required)
            .max(4);
        self.latch(
            core::alloc::Layout::array::<T>(limit)
                .map(|_| limit)
                .map_err(|_| {
                    Stop::Physical(PhysicalStop::Capacity {
                        requested: Needed::Unrepresentable,
                    })
                }),
        )
    }
}

impl fmt::Write for BoundedSink<'_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.step()?;
        let needed = self.latch(
            self.text
                .len()
                .checked_add(text.len())
                .ok_or(Stop::Physical(PhysicalStop::Capacity {
                    requested: Needed::Unrepresentable,
                })),
        )?;
        if needed > self.text.capacity() {
            let capacity = self.capacity::<u8>(self.text.capacity(), needed)?;
            let lease = self.latch(self.storage.reserve(crate::length_amount(capacity)))?;
            let mut next = String::new();
            self.latch(next.try_reserve_exact(capacity).map_err(|_| {
                Stop::Physical(PhysicalStop::Allocation {
                    requested_bytes: capacity,
                })
            }))?;
            let old = core::mem::take(&mut self.text);
            for character in old.chars() {
                self.step()?;
                next.push(character);
            }
            drop(old);
            self.output = Some(lease);
            self.text = next;
        }
        for character in text.chars() {
            self.step()?;
            self.text.push(character);
        }
        Ok(())
    }
}

impl RenderSink for BoundedSink<'_> {
    fn step(&mut self) -> fmt::Result {
        self.latch(self.bounds.poll())
    }
    fn push<T>(&mut self, pending: &mut Vec<T>, item: T) -> fmt::Result {
        self.step()?;
        if pending.len() == pending.capacity() {
            let capacity =
                self.capacity::<T>(pending.capacity(), pending.len().saturating_add(1))?;
            let bytes = capacity * core::mem::size_of::<T>();
            let lease = self.latch(self.storage.reserve(crate::length_amount(bytes)))?;
            let mut next = Vec::new();
            self.latch(next.try_reserve_exact(capacity).map_err(|_| {
                Stop::Physical(PhysicalStop::Allocation {
                    requested_bytes: bytes,
                })
            }))?;
            for item in core::mem::take(pending) {
                self.step()?;
                next.push(item);
            }
            *pending = next;
            self.pending = Some(lease);
        }
        pending.push(item);
        Ok(())
    }
    fn debug_text(&mut self, text: &str) -> fmt::Result {
        self.write_char('"')?;
        // str::escape_debug preserves Rust's string escaping, except a single
        // quote is left raw in a double-quoted debug string.
        let mut escaped = text.escape_debug().peekable();
        while let Some(character) = escaped.next() {
            self.step()?;
            if character == '\\' && escaped.peek() == Some(&'\'') {
                escaped.next();
                self.write_char('\'')?;
            } else {
                self.write_char(character)?;
            }
        }
        self.write_char('"')
    }
}

pub(crate) fn render_bounded(
    value: &impl Render,
    bounds: &Bounds,
    storage: &StorageBudget,
) -> Result<IdentityText, Stop> {
    let mut sink = BoundedSink {
        bounds,
        storage,
        text: String::new(),
        output: None,
        pending: None,
        failure: None,
    };
    value.render(&mut sink).map_err(|_| {
        sink.failure
            .take()
            .expect("rendering failure has a typed cause")
    })?;
    Ok(IdentityText {
        text: sink.text,
        _storage: sink.output,
    })
}
