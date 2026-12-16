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
use crate::value_funding::{Funding, ValueFundingError};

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
    error: Option<ValueFundingError<E>>,
}

impl<E> Funded<'_, '_, E> {
    fn keep(&mut self, result: Result<(), ValueFundingError<E>>) -> fmt::Result {
        result.map_err(|error| {
            self.error = Some(error);
            fmt::Error
        })
    }

    // Initialized length first, then the full next block when the output
    // grows, then the copy's work, then the write (FR-419).
    #[implements("FR-420-AC-2", "FR-420-AC-3", "FR-420-AC-4")]
    fn append(&mut self, text: &str) -> Result<(), ValueFundingError<E>> {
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
                self.funding
                    .work(crate::accounting::length_amount(self.out.len()))?;
            }
            self.funding.block(capacity)?;
            self.out
                .try_reserve_exact(capacity - self.out.len())
                .map_err(|_| IdentityCopyError::Allocation {
                    requested: capacity,
                })?;
        }
        self.funding
            .work(crate::accounting::length_amount(text.len()))?;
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
        let result = self.funding.work(1);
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
) -> Result<String, ValueFundingError<E>> {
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

#[cfg(test)]
mod tests {
    use core::cell::Cell;

    use alloc::boxed::Box;
    use alloc::format;
    use alloc::vec::Vec;
    use ix_trace_rs::trace;

    use super::*;
    use crate::node::{NodeKey, PathSegment};
    use crate::ValueFundingRequest;

    std::thread_local! {
        static REFUSED: Cell<usize> = const { Cell::new(usize::MAX) };
    }

    fn key() -> NodeKey {
        let inner = NodeKey::new("q", vec![PathSegment::Text("x\"y".into())], 1).unwrap();
        NodeKey::new(
            "outer-package-name",
            vec![PathSegment::Node(inner), PathSegment::Text("tail".into())],
            4,
        )
        .unwrap()
    }

    fn render(funding: &mut Funding<'_, usize>) -> Result<String, ValueFundingError<usize>> {
        super::render_funded(funding, &crate::node::DebugKey(&key()))
    }

    #[trace("FR-420-AC-4")]
    #[test]
    fn a_native_block_refusal_returns_allocation_with_the_requested_bytes() {
        let mut events = Vec::new();
        let mut record = |request| {
            events.push(request);
            Ok(())
        };
        let all = render(&mut Funding::new(&mut record)).unwrap();
        assert_eq!(all, format!("{:?}", key()));
        let blocks: Vec<usize> = events
            .iter()
            .filter_map(|event| match event {
                ValueFundingRequest::Reserve { bytes } => Some(*bytes),
                _ => None,
            })
            .collect();
        assert!(blocks.len() > 2);
        for bytes in blocks {
            let first = events
                .iter()
                .position(|event| *event == ValueFundingRequest::Reserve { bytes })
                .unwrap();
            let mut seen = Vec::new();
            let mut record = |request| {
                seen.push(request);
                Ok::<(), usize>(())
            };
            let mut funding = Funding::new(&mut record);
            REFUSED.with(|refused| refused.set(bytes));
            funding.native = |requested| REFUSED.with(|refused| refused.get() != requested);
            let result = render(&mut funding);
            REFUSED.with(|refused| refused.set(usize::MAX));
            assert_eq!(
                result,
                Err(IdentityCopyError::Allocation { requested: bytes })
            );
            // The refused block is the last request; nothing follows it.
            assert_eq!(seen, events[..=first]);
        }
    }

    fn identity() -> crate::EffectiveId {
        let root = crate::EffectiveId::new(None, crate::OriginalDeclarationKey::new("p", "Root"));
        crate::EffectiveId::new(Some(root), crate::OriginalDeclarationKey::new("p", "a\"b"))
    }

    type Route = Box<
        dyn Fn(
            &mut dyn FnMut(ValueFundingRequest) -> Result<(), usize>,
        ) -> Result<String, ValueFundingError<usize>>,
    >;

    // Each funded route, run with a gate that logs its events.
    fn routes() -> Vec<(&'static str, Route)> {
        vec![
            (
                "display",
                Box::new(|gate| key().display_with_funding(&mut |r| gate(r))),
            ),
            (
                "debug",
                Box::new(|gate| key().debug_with_funding(&mut |r| gate(r))),
            ),
            (
                "effective",
                Box::new(|gate| identity().debug_with_funding(&mut |r| gate(r))),
            ),
        ]
    }

    #[cfg(feature = "funding-replay")]
    #[trace("FR-419-AC-8", "FR-420-AC-2")]
    #[test]
    fn funded_rendering_keeps_step_order_with_native_actions_marked() {
        use crate::value_funding::native_trace as trace;
        for (name, route) in routes() {
            trace::start();
            route(&mut |request| {
                trace::event(request);
                Ok(())
            })
            .unwrap();
            let steps = trace::finish();
            assert!(steps.contains(&trace::Step::Allocate), "{name}");
            assert!(steps.contains(&trace::Step::Write), "{name}");
            crate::funding_replay::assert_step_order(&steps, trace::class);
        }
    }

    // A caller refusal of a block request is the owner's own form and stops
    // before the allocation; the native failure above is a different error.
    #[trace("FR-420-AC-4", "FR-419-AC-1")]
    #[test]
    fn a_denied_capacity_request_returns_the_callers_error_and_never_allocates() {
        use crate::value_funding::native_trace as trace;
        for (name, route) in routes() {
            let mut events = Vec::new();
            route(&mut |request| {
                events.push(request);
                Ok(())
            })
            .unwrap();
            for (denied, event) in events.iter().enumerate() {
                if !matches!(event, ValueFundingRequest::Reserve { .. }) {
                    continue;
                }
                trace::start();
                let mut seen = 0;
                let result = route(&mut |request| {
                    trace::event(request);
                    seen += 1;
                    if seen == denied + 1 {
                        Err(7)
                    } else {
                        Ok(())
                    }
                });
                let steps = trace::finish();
                assert_eq!(result, Err(IdentityCopyError::Policy(7)), "{name} {denied}");
                assert_eq!(
                    steps.last(),
                    Some(&trace::Step::Event(*event)),
                    "{name}: nothing follows the refused block, so it is never allocated"
                );
            }
        }
    }
}
