// SPDX-License-Identifier: AGPL-3.0-or-later
//! The sinks behind original `NodeKey` and `EffectiveId` rendering (FR-420).
//!
//! Ordinary `Display` and `Debug` run the rendering core over [`Plain`], which
//! forwards to the formatter. The funded route runs the same core over
//! [`Funded`], which admits each worklist step and output write first.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use ix_trace_rs::implements;

use crate::identity_copy::{retype, text_bytes, IdentityCopyError};
use crate::value_funding::{Funding, OperationError};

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

/// Funded rendering into an owned `String`. The first denial is kept in
/// `error`; the formatting core only sees `fmt::Error`.
struct Funded<'a, 'f, E> {
    funding: &'a mut Funding<'f, E>,
    out: String,
    error: Option<OperationError<E>>,
}

impl<E> Funded<'_, '_, E> {
    fn keep(&mut self, result: Result<(), OperationError<E>>) -> fmt::Result {
        result.map_err(|error| {
            self.error = Some(error);
            fmt::Error
        })
    }

    // Initialized length first, then the full next block when the output
    // grows, then the copy's work, then the write (FR-419).
    #[implements("FR-420-AC-2", "FR-420-AC-3", "FR-420-AC-4")]
    fn append(&mut self, text: &str) -> Result<(), OperationError<E>> {
        if text.is_empty() {
            return Ok(());
        }
        let needed = self
            .out
            .len()
            .checked_add(text.len())
            .ok_or(IdentityCopyError::Capacity {
                requested: usize::MAX,
            })?;
        let capacity = if needed > self.out.capacity() {
            let grown = needed.max(self.out.capacity().saturating_mul(2)).max(16);
            text_bytes(grown).map_err(retype)?;
            Some(grown)
        } else {
            None
        };
        self.funding
            .initialize_payload(crate::ValueRetention::Kept, text.len())?;
        if let Some(capacity) = capacity {
            // The reallocation copies the initialized prefix once.
            if !self.out.is_empty() {
                self.funding.poll()?;
            }
            self.funding.block(capacity)?;
            self.out
                .try_reserve_exact(capacity - self.out.len())
                .map_err(|_| IdentityCopyError::Allocation {
                    requested: capacity,
                })?;
        }
        self.funding.poll()?;
        self.out.push_str(text);
        self.funding.wrote();
        Ok(())
    }
}

impl<E> fmt::Write for Funded<'_, '_, E> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let result = self.append(text);
        self.keep(result)
    }
}

impl<E> RenderSink for Funded<'_, '_, E> {
    fn step(&mut self) -> fmt::Result {
        let result = self.funding.poll();
        if result.is_ok() {
            // The pop's Work belongs to the pop, not to a later write.
            self.funding.step_ended();
        }
        self.keep(result)
    }

    fn push<T>(&mut self, pending: &mut Vec<T>, item: T) -> fmt::Result {
        let result = self.funding.push(pending, item);
        self.keep(result)
    }
}

/// One original rendering core, generic over its sink.
pub(crate) trait Render {
    fn render<S: RenderSink>(&self, sink: &mut S) -> fmt::Result;
}

/// Run an original rendering core under the caller's funding.
#[implements("FR-420-AC-1", "FR-420-AC-2", "FR-420-AC-4")]
pub(crate) fn render_funded<E>(
    funding: &mut Funding<'_, E>,
    subject: &impl Render,
) -> Result<String, OperationError<E>> {
    let mut sink = Funded {
        funding,
        out: String::new(),
        error: None,
    };
    match subject.render(&mut sink) {
        Ok(()) => Ok(sink.out),
        // Every writer in a core is this sink, so a formatting error always
        // carries the first denial it stored.
        Err(fmt::Error) => Err(sink.error.take().unwrap_or(IdentityCopyError::Capacity {
            requested: usize::MAX,
        })),
    }
}
