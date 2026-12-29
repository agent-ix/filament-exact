// SPDX-License-Identifier: AGPL-3.0-or-later
//! Typed failures and checked byte counts for structural identity copies.

use alloc::string::String;
use core::alloc::Layout;
use ix_trace_rs::implements;
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

/// A fallible structural identity copy failed at a caller policy or native reservation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum IdentityCopyError<PolicyRefusal> {
    /// The caller's original refusal, without conversion to an allocation error.
    Policy(PolicyRefusal),
    /// The operation observed cancellation.
    Cancelled(crate::CancelCause),
    /// A live storage owner refused an allocation request.
    Storage(crate::PhysicalStop),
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

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result matches Ok(bytes) ==> bytes as int == count as int * crate::verus_kernel_model::element_bytes::<T>() as int,
))]
pub(crate) fn payload_bytes<T>(
    count: usize,
) -> Result<usize, IdentityCopyError<core::convert::Infallible>> {
    match count.checked_mul(core::mem::size_of::<T>()) {
        Some(bytes) => Ok(bytes),
        None => Err(IdentityCopyError::Capacity {
            requested: usize::MAX,
        }),
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result matches Ok(bytes) ==> bytes as int == count as int * crate::verus_kernel_model::element_bytes::<T>() as int,
))]
pub(crate) fn array_bytes<T>(
    count: usize,
) -> Result<usize, IdentityCopyError<core::convert::Infallible>> {
    let requested = match payload_bytes::<T>(count) {
        Ok(bytes) => bytes,
        Err(error) => return Err(error),
    };
    if array_layout_admits::<T>(count) {
        Ok(requested)
    } else {
        Err(IdentityCopyError::Capacity { requested })
    }
}

// The standard library owns target alignment and native layout limits.
#[cfg_attr(verus_keep_ghost, verus_spec)]
#[cfg_attr(verus_keep_ghost, verifier::external_body)]
fn array_layout_admits<T>(count: usize) -> bool {
    Layout::array::<T>(count).is_ok()
}

pub(crate) fn text_bytes(
    len: usize,
) -> Result<usize, IdentityCopyError<core::convert::Infallible>> {
    array_bytes::<u8>(len)
}

pub(crate) fn try_storage_box<T, E>(
    value: T,
) -> Result<crate::StorageBox<T>, IdentityCopyError<E>> {
    let requested = crate::StorageBox::<T>::allocation_bytes().map_err(|_| {
        IdentityCopyError::Capacity {
            requested: usize::MAX,
        }
    })?;
    crate::StorageBox::try_new(value, None)
        .map_err(|_| IdentityCopyError::Allocation { requested })
}

#[cfg_attr(verus_keep_ghost, verus_spec)]
pub(crate) fn retype<E>(
    error: IdentityCopyError<core::convert::Infallible>,
) -> IdentityCopyError<E> {
    match error {
        IdentityCopyError::Policy(never) => eliminate_infallible(never),
        IdentityCopyError::Cancelled(cause) => IdentityCopyError::Cancelled(cause),
        IdentityCopyError::Storage(cause) => IdentityCopyError::Storage(cause),
        IdentityCopyError::Allocation { requested } => IdentityCopyError::Allocation { requested },
        IdentityCopyError::Capacity { requested } => IdentityCopyError::Capacity { requested },
    }
}

// Rust's empty match is exhaustive for Infallible. The verifier does not
// translate a match with no arms.
#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures false))]
#[cfg_attr(verus_keep_ghost, verifier::external_body)]
pub(crate) fn eliminate_infallible<T>(never: core::convert::Infallible) -> T {
    match never {}
}

pub(crate) trait CopyControl<E> {
    fn poll(&mut self) -> Result<(), IdentityCopyError<E>>;
    fn block(&mut self, bytes: usize) -> Result<(), IdentityCopyError<E>>;
    #[implements("FR-418-AC-13")]
    fn initialize_payload(
        &mut self,
        _retention: crate::ValueRetention,
        _bytes: usize,
    ) -> Result<(), IdentityCopyError<E>> {
        Ok(())
    }
}

pub(crate) struct NativeCopy<'a> {
    pub(crate) native_reserve: &'a mut dyn FnMut(usize) -> bool,
}

impl CopyControl<core::convert::Infallible> for NativeCopy<'_> {
    #[implements("FR-418-AC-2", "FR-418-AC-6")]
    fn poll(&mut self) -> Result<(), IdentityCopyError<core::convert::Infallible>> {
        Ok(())
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-6")]
    fn block(
        &mut self,
        requested: usize,
    ) -> Result<(), IdentityCopyError<core::convert::Infallible>> {
        if !(self.native_reserve)(requested) {
            return Err(IdentityCopyError::Allocation { requested });
        }
        Ok(())
    }
}

impl<E> CopyControl<E> for crate::value_traversal::Traversal<'_, E> {
    #[implements("FR-418-AC-13")]
    fn initialize_payload(
        &mut self,
        retention: crate::ValueRetention,
        bytes: usize,
    ) -> Result<(), IdentityCopyError<E>> {
        self.initialize_payload(retention, bytes)
    }
    #[implements("FR-418-AC-2", "FR-418-AC-6")]
    fn poll(&mut self) -> Result<(), IdentityCopyError<E>> {
        self.poll()
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-6")]
    fn block(&mut self, requested: usize) -> Result<(), IdentityCopyError<E>> {
        self.block(requested)
    }
}

#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-6")]
pub(crate) fn copy_text(
    text: &str,
    native_reserve: &mut impl FnMut(usize) -> bool,
) -> Result<String, IdentityCopyError<core::convert::Infallible>> {
    copy_text_controlled(
        text,
        &mut NativeCopy { native_reserve },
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
        for scalar in text.chars() {
            control.poll()?;
            copy.push(scalar);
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
}
