// SPDX-License-Identifier: AGPL-3.0-or-later
//! Typed failures and checked byte counts for structural identity copies.

use alloc::string::String;
use core::alloc::Layout;
use ix_trace_rs::implements;

/// A fallible structural identity copy failed at a caller policy or native reservation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum IdentityCopyError<PolicyRefusal> {
    /// The caller's original refusal, without conversion to an allocation error.
    Policy(PolicyRefusal),
    /// A representable native reservation was denied by the allocator.
    Allocation {
        /// The minimum additional payload bytes requested at that site.
        requested: usize,
    },
    /// The requested count, byte product or layout cannot be represented.
    Capacity {
        /// The minimum additional payload bytes, or `usize::MAX` on overflow.
        requested: usize,
    },
}

pub(crate) fn payload_bytes<T>(
    count: usize,
) -> Result<usize, IdentityCopyError<core::convert::Infallible>> {
    count
        .checked_mul(core::mem::size_of::<T>())
        .ok_or(IdentityCopyError::Capacity {
            requested: usize::MAX,
        })
}

pub(crate) fn array_bytes<T>(
    count: usize,
) -> Result<usize, IdentityCopyError<core::convert::Infallible>> {
    let requested = payload_bytes::<T>(count)?;
    Layout::array::<T>(count).map_err(|_| IdentityCopyError::Capacity { requested })?;
    Ok(requested)
}

pub(crate) fn text_bytes(
    len: usize,
) -> Result<usize, IdentityCopyError<core::convert::Infallible>> {
    array_bytes::<u8>(len)
}

pub(crate) fn retype<E>(
    error: IdentityCopyError<core::convert::Infallible>,
) -> IdentityCopyError<E> {
    match error {
        IdentityCopyError::Policy(never) => match never {},
        IdentityCopyError::Allocation { requested } => IdentityCopyError::Allocation { requested },
        IdentityCopyError::Capacity { requested } => IdentityCopyError::Capacity { requested },
    }
}

pub(crate) trait CopyControl<E> {
    fn work(&mut self, units: u64) -> Result<(), IdentityCopyError<E>>;
    fn block(&mut self, bytes: usize) -> Result<(), IdentityCopyError<E>>;
    #[implements("FR-418-AC-11", "FR-418-AC-13")]
    fn initialize_payload(
        &mut self,
        _retention: crate::ValueRetention,
        _bytes: usize,
    ) -> Result<(), IdentityCopyError<E>> {
        Ok(())
    }
    /// Marks a completed native write in a test trace.
    fn wrote(&mut self) {}
    /// Units one native copy step may write before the next `Work` request;
    /// `None` copies a payload in one step.
    fn slice_units(&self) -> Option<usize> {
        None
    }
}

pub(crate) struct LegacyCopy<'a, E> {
    pub(crate) before_reserve: &'a mut dyn FnMut(usize) -> Result<(), E>,
    pub(crate) native_reserve: &'a mut dyn FnMut(usize) -> bool,
}

impl<E> CopyControl<E> for LegacyCopy<'_, E> {
    #[implements("FR-418-AC-2", "FR-418-AC-6")]
    fn work(&mut self, _: u64) -> Result<(), IdentityCopyError<E>> {
        Ok(())
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-6")]
    fn block(&mut self, requested: usize) -> Result<(), IdentityCopyError<E>> {
        (self.before_reserve)(requested).map_err(IdentityCopyError::Policy)?;
        if !(self.native_reserve)(requested) {
            return Err(IdentityCopyError::Allocation { requested });
        }
        Ok(())
    }
}

impl<E> CopyControl<E> for crate::value_funding::Funding<'_, E> {
    fn wrote(&mut self) {
        crate::value_funding::Funding::wrote(self);
    }

    fn slice_units(&self) -> Option<usize> {
        self.slice
    }

    #[implements("FR-418-AC-11", "FR-418-AC-13")]
    fn initialize_payload(
        &mut self,
        retention: crate::ValueRetention,
        bytes: usize,
    ) -> Result<(), IdentityCopyError<E>> {
        self.initialize_payload(retention, bytes)
    }
    #[implements("FR-418-AC-2", "FR-418-AC-6")]
    fn work(&mut self, units: u64) -> Result<(), IdentityCopyError<E>> {
        self.work(units)
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-6")]
    fn block(&mut self, requested: usize) -> Result<(), IdentityCopyError<E>> {
        self.block(requested)
    }
}

#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-6")]
pub(crate) fn copy_text<E>(
    text: &str,
    before_reserve: &mut impl FnMut(usize) -> Result<(), E>,
    native_reserve: &mut impl FnMut(usize) -> bool,
) -> Result<String, IdentityCopyError<E>> {
    copy_text_controlled(
        text,
        &mut LegacyCopy {
            before_reserve,
            native_reserve,
        },
        crate::ValueRetention::Kept,
    )
}

#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-6", "FR-418-AC-13")]
pub(crate) fn copy_text_controlled<E>(
    text: &str,
    control: &mut impl CopyControl<E>,
    retention: crate::ValueRetention,
) -> Result<String, IdentityCopyError<E>> {
    let mut copy = String::new();
    if !text.is_empty() {
        let requested = text_bytes(text.len()).map_err(retype)?;
        control.initialize_payload(retention, text.len())?;
        control.block(requested)?;
        copy.try_reserve_exact(text.len())
            .map_err(|_| IdentityCopyError::Allocation { requested })?;
        let slice = control.slice_units().unwrap_or(text.len());
        let mut rest = text;
        while !rest.is_empty() {
            let mut take = slice.min(rest.len());
            while !rest.is_char_boundary(take) {
                take -= 1;
            }
            let (head, tail) = rest.split_at(take);
            control.work(crate::length_amount(head.len()))?;
            copy.push_str(head);
            control.wrote();
            rest = tail;
        }
    }
    Ok(copy)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::OriginalDeclarationKey;
    use ix_trace_rs::trace;

    /// Trace: FR-391-AC-3, TC-940.
    #[trace("FR-391-AC-3", "TC-940")]
    #[test]
    fn production_count_checks_refuse_overflow_and_impossible_layout() {
        let element_size = core::mem::size_of::<OriginalDeclarationKey>();
        let max_count = usize::MAX / element_size;
        assert_eq!(
            payload_bytes::<OriginalDeclarationKey>(max_count),
            Ok(max_count * element_size)
        );
        assert_eq!(
            payload_bytes::<OriginalDeclarationKey>(max_count + 1),
            Err(IdentityCopyError::Capacity {
                requested: usize::MAX
            })
        );
        assert_eq!(
            array_bytes::<OriginalDeclarationKey>(max_count),
            Err(IdentityCopyError::Capacity {
                requested: max_count * element_size
            })
        );
    }

    #[cfg(feature = "funding-replay")]
    #[trace("FR-419-AC-8")]
    #[test]
    fn copy_text_and_boxed_owners_keep_step_order_with_native_actions_marked() {
        use crate::value_funding::{native_trace as trace, Funding};
        use crate::ValueFundingRequest;

        trace::start();
        let mut gate = |request: ValueFundingRequest| {
            trace::event(request);
            Ok::<(), usize>(())
        };
        let mut funding = Funding::new(&mut gate);
        let copy =
            copy_text_controlled("copied text", &mut funding, crate::ValueRetention::Kept).unwrap();
        assert_eq!(copy, "copied text");
        let steps = trace::finish();
        // Initialize, Reserve, allocate, Work, write.
        assert_eq!(steps.len(), 5);
        crate::funding_replay::assert_step_order(&steps, trace::class);

        trace::start();
        let mut gate = |request: ValueFundingRequest| {
            trace::event(request);
            Ok::<(), usize>(())
        };
        let mut funding = Funding::new(&mut gate);
        funding.boxed(7_u64).unwrap();
        let steps = trace::finish();
        // A moved value: Work, Reserve, allocate; no Retain and no write.
        assert_eq!(steps.len(), 3);
        crate::funding_replay::assert_step_order(&steps, trace::class);
    }
}
