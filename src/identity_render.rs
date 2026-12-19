// SPDX-License-Identifier: AGPL-3.0-or-later
//! The sinks behind original `NodeKey` and `EffectiveId` rendering (FR-420).
//!
//! Ordinary `Display` and `Debug` run the rendering core over [`Plain`], which
//! forwards to the formatter.

use alloc::vec::Vec;
use core::fmt;

/// Where one rendering writes, and how it admits its private worklist.
pub(crate) trait RenderSink: fmt::Write {
    /// Admission before one pending-worklist step.
    fn step(&mut self) -> fmt::Result;
    /// Admission and growth for one worklist entry, then the push.
    fn push<T>(&mut self, pending: &mut Vec<T>, item: T) -> fmt::Result;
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
}

/// One original rendering core, generic over its sink.
pub(crate) trait Render {
    fn render<S: RenderSink>(&self, sink: &mut S) -> fmt::Result;
}
