// SPDX-License-Identifier: AGPL-3.0-or-later
//! Mathematical integers and explicit inclusive integer domains (QSpec FR-147).
//!
//! `Integer` is unbounded. A finite consumer never narrows it: membership in an
//! [`IntegerInterval`] is an explicit admission that either returns a
//! [`BoundedInteger`] or refuses.
//!
//! Seventeen `Integer`/`IntegerInterval` methods are `pub` so a caller above this
//! crate can use them: [`abs`](Integer::abs), [`pow`](Integer::pow),
//! [`split_factor_two`](Integer::split_factor_two),
//! [`shifted_left`](Integer::shifted_left), [`add`](Integer::add),
//! [`sub`](Integer::sub), [`mul`](Integer::mul), [`neg`](Integer::neg),
//! [`gcd`](Integer::gcd), [`exact_div`](Integer::exact_div),
//! [`div_rem_truncating`](Integer::div_rem_truncating),
//! [`div_mod_floor`](Integer::div_mod_floor),
//! [`power_of_ten`](Integer::power_of_ten),
//! [`power_product_bits`](Integer::power_product_bits),
//! [`spanning`](IntegerInterval::spanning), [`from_big`](Integer::from_big)
//! and [`as_big`](Integer::as_big).

use alloc::{string::String, vec::Vec};
use core::fmt;
use core::hash::{Hash, Hasher};
use core::num::NonZeroU32;
use core::str::FromStr;

use ix_trace_rs::implements;
use num_bigint::{BigInt, Sign};
use num_traits::One;
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
pub(crate) mod verus_comparison;

#[cfg(verus_keep_ghost)]
verus! {

impl Integer {
    /// The mathematical coefficient carried by the two inline representations.
    pub closed spec fn inline_view(&self) -> Option<i128> {
        match &self.0 {
            IntegerRepr::Small64 { value, .. } => Some(*value as i128),
            IntegerRepr::Small128 { value, .. } => Some(*value),
            IntegerRepr::LargeDigits { .. } => None,
        }
    }

    /// Exact size of the inline magnitude, including one bit for zero.
    pub closed spec fn inline_bits(&self) -> Option<u64> {
        match self.inline_view() {
            Some(value) => Some(crate::native_decimal::verus_proofs::bits_of(value.unsigned_abs())),
            None => None,
        }
    }

    /// The exact bounded unsigned projection of an original inline value.
    pub open spec fn inline_u64(&self) -> Option<u64> {
        match self.inline_view() {
            Some(value) if 0 <= value <= u64::MAX as i128 => Some(value as u64),
            _ => None,
        }
    }

    /// Decimal digits of the inline magnitude, including one digit for zero.
    pub(crate) closed spec fn inline_decimal_digits(&self) -> Option<u64> {
        match self.inline_view() {
            Some(value) => Some(crate::native_decimal::verus_proofs::digits_of(value.unsigned_abs())),
            None => None,
        }
    }

    /// Relate the sealed magnitude views to one known inline coefficient.
    pub(crate) proof fn inline_metadata(&self, coefficient: i128)
        requires self.inline_view() == Some(coefficient),
        ensures
            self.inline_bits() == Some(crate::native_decimal::verus_proofs::bits_of(coefficient.unsigned_abs())),
            self.inline_decimal_digits()
                == Some(crate::native_decimal::verus_proofs::digits_of(coefficient.unsigned_abs())),
    {
    }
}

impl NonZeroInteger<'_> {
    /// The numeric view of the original borrowed divisor.
    pub closed spec fn inline_view(self) -> Option<i128> {
        self.0.inline_view()
    }
}

impl Magnitude<'_> {
    pub(crate) closed spec fn has_valid_limb_length(&self) -> bool {
        match self {
            Magnitude::Inline { len, .. } => *len <= 4,
            Magnitude::Slice(_) => true,
        }
    }

    pub(crate) closed spec fn limb_view(&self) -> Seq<u32> {
        match self {
            Magnitude::Inline { limbs, len } => limbs@.take(*len as int),
            Magnitude::Slice(limbs) => limbs@,
        }
    }
}

}

/// An exact, arbitrary-precision mathematical integer.
///
/// Values that fit `i128` are stored inline, with separate private i64 and
/// i128 payloads. Ordinary values outside `i128` retain their `BigInt` directly.
/// A fallible copy of a large value instead retains separately owned limbs;
/// it does not construct a `BigInt` during [`try_clone`](Self::try_clone).
/// For inline values and fallibly copied large values, the first
/// [`as_big`](Self::as_big) call lazily initializes an immutable `BigInt` image
/// and may allocate. Later calls borrow the retained image. Cloning either
/// representation preserves its payload class and starts with an empty image
/// cache. The safe `once_cell::race::OnceBox` may construct multiple candidates
/// concurrently, retains one, and drops every losing candidate.
///
/// filament:canonical
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub struct Integer(IntegerRepr);

/// Fallible allocation for an owned integer copy failed.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum IntegerCopyError {
    /// Minimum additional payload bytes of the failed reservation.
    #[error("integer copy allocation of {requested} bytes failed")]
    Allocation {
        /// Minimum additional payload bytes requested.
        requested: usize,
    },
}

/// An admitted canonical decimal spelling whose output lease follows the text.
pub struct DecimalText {
    text: String,
    _storage: crate::StorageLease,
}

impl DecimalText {
    /// The canonical spelling.
    pub fn as_str(&self) -> &str {
        &self.text
    }
}

impl core::ops::Deref for DecimalText {
    type Target = str;
    fn deref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for DecimalText {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl fmt::Debug for DecimalText {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.text.fmt(formatter)
    }
}

/// Refusal to render an integer as bounded canonical decimal text.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum IntegerDecimalError {
    /// Minimum additional payload bytes of the failed reservation.
    #[error("integer decimal allocation of {requested} bytes failed")]
    Allocation {
        /// Minimum additional payload bytes requested.
        requested: usize,
    },
    /// The representable spelling exceeds the caller's byte limit.
    #[error("integer decimal output needs {required} bytes, limit {limit}")]
    ByteLimit {
        /// Complete decimal output bytes, including the minus sign.
        required: usize,
        /// Maximum bytes supplied by the caller.
        limit: usize,
    },
    /// The complete spelling length cannot fit `usize`.
    #[error("integer decimal output length overflows usize")]
    OutputSizeOverflow,
}

trait DecimalControl {
    type Error: From<IntegerDecimalError>;

    fn checkpoint(&mut self, index: usize) -> Result<(), Self::Error>;
    fn reserve(&mut self, additional: usize, capacity: usize) -> Result<(), Self::Error>;

    fn reserve_output(&mut self, required: usize) -> Result<(), Self::Error> {
        self.reserve(required, required)
    }
    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    fn allocation_failure(&self, additional: usize, _capacity: usize) -> Self::Error {
        IntegerDecimalError::Allocation {
            requested: additional,
        }
        .into()
    }
}

struct DecimalTraversal<'a, 'p, E> {
    traversal: &'a mut crate::value_traversal::Traversal<'p, E>,
    output_owner: Option<&'a crate::StorageBudget>,
    output: Option<crate::StorageLease>,
}
enum DecimalTraversalError<E> {
    Access(crate::OperationError<E>),
    Decimal(IntegerDecimalError),
}

impl<E> From<IntegerDecimalError> for DecimalTraversalError<E> {
    fn from(error: IntegerDecimalError) -> Self {
        Self::Decimal(error)
    }
}

impl<E> DecimalTraversalError<E> {
    fn access_error(self) -> crate::OperationError<E> {
        match self {
            Self::Access(error) => error,
            Self::Decimal(IntegerDecimalError::Allocation { requested }) => {
                if core::alloc::Layout::array::<u8>(requested).is_err() {
                    crate::IdentityCopyError::Capacity { requested }
                } else {
                    crate::IdentityCopyError::Allocation { requested }
                }
            }
            Self::Decimal(IntegerDecimalError::ByteLimit { required, .. }) => {
                crate::IdentityCopyError::Capacity {
                    requested: required,
                }
            }
            Self::Decimal(IntegerDecimalError::OutputSizeOverflow) => {
                crate::IdentityCopyError::Capacity {
                    requested: usize::MAX,
                }
            }
        }
    }
}

impl<E> DecimalControl for DecimalTraversal<'_, '_, E> {
    type Error = DecimalTraversalError<E>;

    fn checkpoint(&mut self, index: usize) -> Result<(), Self::Error> {
        self.traversal
            .checkpoint(index)
            .map_err(DecimalTraversalError::Access)
    }
    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9", "FR-418-AC-34")]
    fn reserve(&mut self, _: usize, capacity: usize) -> Result<(), Self::Error> {
        core::alloc::Layout::array::<u8>(capacity).map_err(|_| {
            DecimalTraversalError::Access(crate::IdentityCopyError::Capacity {
                requested: capacity,
            })
        })?;
        Ok(())
    }

    fn reserve_output(&mut self, required: usize) -> Result<(), Self::Error> {
        self.reserve(required, required)?;
        if let Some(owner) = self.output_owner {
            self.output = Some(
                owner
                    .reserve(crate::length_amount(required))
                    .map_err(|stop| match stop {
                        crate::Stop::Physical(cause) => {
                            DecimalTraversalError::Access(crate::IdentityCopyError::Storage(cause))
                        }
                        _ => unreachable!("a storage owner returns only a physical stop"),
                    })?,
            );
        }
        Ok(())
    }
    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    fn allocation_failure(&self, _: usize, capacity: usize) -> Self::Error {
        DecimalTraversalError::Access(crate::IdentityCopyError::Allocation {
            requested: capacity,
        })
    }
}

struct UnfundedDecimal;

impl DecimalControl for UnfundedDecimal {
    type Error = IntegerDecimalError;

    fn checkpoint(&mut self, _: usize) -> Result<(), Self::Error> {
        Ok(())
    }

    fn reserve(&mut self, _: usize, capacity: usize) -> Result<(), Self::Error> {
        core::alloc::Layout::array::<u8>(capacity)
            .map(|_| ())
            .map_err(|_| IntegerDecimalError::Allocation {
                requested: capacity,
            })
    }
}

/// The storage an [`Integer::try_clone`] or [`Clone::clone`] allocates, computed
/// without allocating.
///
/// A copy of an inline value allocates nothing. A copy of any value outside
/// the `i128` range allocates one exact-capacity vector of base-2^32 limbs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IntegerCopyFootprint {
    /// Number of 32-bit magnitude limbs the copy reserves; zero for an inline value.
    pub limbs: usize,
    /// Payload bytes of that reservation, equal to the `requested` amount a refused
    /// copy reports; `usize::MAX` if the product does not fit `usize`.
    pub bytes: usize,
}

fn reservation_bytes<T>(current: usize, additional: usize) -> usize {
    current
        .checked_add(additional)
        .and_then(|_| additional.checked_mul(core::mem::size_of::<T>()))
        .unwrap_or(usize::MAX)
}

fn decimal_length(
    chunks: usize,
    highest_digits: usize,
    negative: bool,
    limit: usize,
) -> Result<usize, IntegerDecimalError> {
    let required = chunks
        .saturating_sub(1)
        .checked_mul(9)
        .and_then(|length| length.checked_add(highest_digits))
        .and_then(|length| length.checked_add(usize::from(negative)))
        .ok_or(IntegerDecimalError::OutputSizeOverflow)?;
    if required > limit {
        Err(IntegerDecimalError::ByteLimit { required, limit })
    } else {
        Ok(required)
    }
}

const DECIMAL_CHUNK_BASE: u64 = 1_000_000_000;
const BINARY_LIMB_BASE: u64 = 1_u64 << 32;

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn append_binary_limb<C: DecimalControl>(
    chunks: &mut Vec<u32>,
    limb: u32,
    control: &mut C,
) -> Result<(), C::Error> {
    let mut carry = u64::from(limb);
    for (index, chunk) in chunks.iter_mut().enumerate() {
        control.checkpoint(index)?;
        let value = u64::from(*chunk) * BINARY_LIMB_BASE + carry;
        *chunk = (value % DECIMAL_CHUNK_BASE) as u32;
        carry = value / DECIMAL_CHUNK_BASE;
    }
    while carry != 0 {
        if chunks.len() == chunks.capacity() {
            let requested = reservation_bytes::<u32>(chunks.len(), 1);
            if requested == usize::MAX {
                return Err(IntegerDecimalError::Allocation { requested }.into());
            }
            let capacity = chunks
                .len()
                .checked_add(1)
                .and_then(|count| count.checked_mul(core::mem::size_of::<u32>()))
                .ok_or(IntegerDecimalError::Allocation {
                    requested: usize::MAX,
                })?;
            control.reserve(requested, capacity)?;
            chunks
                .try_reserve_exact(1)
                .map_err(|_| control.allocation_failure(requested, capacity))?;
        }
        chunks.push((carry % DECIMAL_CHUNK_BASE) as u32);
        carry /= DECIMAL_CHUNK_BASE;
    }
    Ok(())
}

fn write_decimal_chunk(output: &mut String, mut chunk: u32, width: usize) {
    let mut digits = [b'0'; 9];
    for digit in digits[9 - width..].iter_mut().rev() {
        *digit = b'0' + (chunk % 10) as u8;
        chunk /= 10;
    }
    for digit in &digits[9 - width..] {
        output.push(char::from(*digit));
    }
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn reserve_decimal_output<C: DecimalControl>(
    output: &mut String,
    required: usize,
    control: &mut C,
) -> Result<(), C::Error> {
    let _ = core::alloc::Layout::array::<u8>(required).map_err(|_| {
        IntegerDecimalError::Allocation {
            requested: required,
        }
    })?;
    control.reserve_output(required)?;
    output
        .try_reserve_exact(required)
        .map_err(|_| control.allocation_failure(required, required))?;
    Ok(())
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
enum IntegerRepr {
    Small64 {
        value: i64,
        cache: once_cell::race::OnceBox<BigInt>,
    },
    Small128 {
        value: i128,
        cache: once_cell::race::OnceBox<BigInt>,
    },
    // Every integer outside the i128 range: base-2^32 limbs, high limb nonzero.
    // Materialization occurs only through the infallible `as_big` API.
    LargeDigits {
        sign: Sign,
        limbs: Vec<u32>,
        _storage: Option<crate::StorageLease>,
        cache: once_cell::race::OnceBox<BigInt>,
    },
}

pub(crate) mod limbs;

pub use limbs::{IntegerError, IntegerParseError};

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Integer {
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        result.inline_view() == Some(value as i128)
    ))]
    pub(crate) fn small64(value: i64) -> Self {
        Self(IntegerRepr::Small64 {
            value,
            cache: once_cell::race::OnceBox::new(),
        })
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        result.inline_view() == Some(value)
    ))]
    pub(crate) fn small128(value: i128) -> Self {
        Self(IntegerRepr::Small128 {
            value,
            cache: once_cell::race::OnceBox::new(),
        })
    }
}

impl Integer {
    fn from_big_normalized(value: BigInt) -> Self {
        match i128::try_from(&value) {
            Ok(value) => Self::small128(value),
            Err(_) => {
                // One copy: `as_big` rebuilds the image on demand.
                let (sign, limbs) = value.to_u32_digits();
                Self(IntegerRepr::LargeDigits {
                    sign,
                    limbs,
                    _storage: None,
                    cache: once_cell::race::OnceBox::new(),
                })
            }
        }
    }

    /// Copy this integer into separately owned storage with fallible allocation.
    pub(crate) fn try_clone(&self) -> Result<Self, IntegerCopyError> {
        match self.copy_value_limbs(None) {
            Ok(copy) => Ok(copy),
            Err(IntegerError::Allocation { requested }) => {
                Err(IntegerCopyError::Allocation { requested })
            }
            Err(IntegerError::Cancelled(_) | IntegerError::Denied) => {
                unreachable!("unowned integer copies do not poll or request a budget")
            }
        }
    }
}

impl Integer {
    /// The exact-capacity base-2^32 payload needed for an owned copy, without
    /// allocating or materializing a lazy `BigInt` image.
    #[must_use]
    pub fn copy_footprint(&self) -> IntegerCopyFootprint {
        let limbs = match &self.0 {
            IntegerRepr::Small64 { .. } | IntegerRepr::Small128 { .. } => 0,
            IntegerRepr::LargeDigits { limbs, .. } => limbs.len(),
        };
        IntegerCopyFootprint {
            limbs,
            bytes: reservation_bytes::<u32>(0, limbs),
        }
    }
}

// Rust's layouts are measured from the executable types on the current target.
#[cfg_attr(verus_keep_ghost, verus_spec)]
#[cfg_attr(verus_keep_ghost, verifier::external_body)]
fn bigint_layout_bytes() -> usize {
    core::mem::size_of::<BigInt>()
}

#[cfg_attr(verus_keep_ghost, verus_spec)]
#[cfg_attr(verus_keep_ghost, verifier::external_body)]
fn bigint_box_layout_bytes() -> usize {
    core::mem::size_of::<alloc::boxed::Box<BigInt>>()
}

#[cfg_attr(verus_keep_ghost, verus_spec)]
fn cached_bigint_bytes(cache: &once_cell::race::OnceBox<BigInt>) -> usize {
    let Some(cached) = cache.get() else {
        return 0;
    };
    let limbs = cached.bits().saturating_add(31) / 32;
    let limbs = if limbs > usize::MAX as u64 {
        usize::MAX
    } else {
        limbs as usize
    };
    bigint_box_layout_bytes().saturating_add(
        bigint_layout_bytes().saturating_add(limbs.saturating_mul(limbs::LIMB_BYTES)),
    )
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Integer {
    /// Heap bytes retained by this integer, including its magnitude limbs and
    /// a materialized arbitrary-precision image when present.
    #[implements("FR-379-AC-8")]
    pub(crate) fn retained_bytes(&self) -> usize {
        match &self.0 {
            IntegerRepr::Small64 { cache, .. } | IntegerRepr::Small128 { cache, .. } => {
                cached_bigint_bytes(cache)
            }
            IntegerRepr::LargeDigits { limbs, cache, .. } => limbs
                .capacity()
                .saturating_mul(limbs::LIMB_BYTES)
                .saturating_add(cached_bigint_bytes(cache)),
        }
    }
}

impl Integer {
    /// Render canonical decimal spelling within an explicit output byte bound.
    pub(crate) fn try_to_decimal_string(
        &self,
        max_bytes: usize,
    ) -> Result<String, IntegerDecimalError> {
        self.decimal_string(max_bytes, &mut UnfundedDecimal)
    }

    /// Render the canonical decimal spelling with bounded source and output.
    pub fn to_decimal_text(
        &self,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<DecimalText, crate::Stop> {
        bounds.check(crate::LimitKind::IntegerBits, self.magnitude_bits())?;
        let mut traversal = crate::value_traversal::scalar_traversal(bounds);
        let mut control = DecimalTraversal {
            traversal: &mut traversal,
            output_owner: Some(storage),
            output: None,
        };
        let max = usize::try_from(bounds.limits().text_input_bytes).unwrap_or(usize::MAX);
        let text = match self.decimal_string(max, &mut control) {
            Ok(text) => text,
            Err(DecimalTraversalError::Decimal(IntegerDecimalError::ByteLimit {
                required,
                ..
            })) => {
                bounds.check_needed(
                    crate::LimitKind::TextInputBytes,
                    crate::Needed::from_size(required as u128),
                )?;
                unreachable!("decimal output exceeded its checked byte bound");
            }
            Err(error) => {
                return Err(
                    match crate::operation_result::access_stop(error.access_error()) {
                        Ok(stop) => stop,
                        Err(never) => match never {},
                    },
                );
            }
        };
        let lease = control
            .output
            .expect("decimal output was admitted by its owner");
        Ok(DecimalText {
            text,
            _storage: lease,
        })
    }

    /// Append this integer's canonical decimal spelling to `output` under the
    /// caller's value bounds. The appended spelling is admitted before the
    /// output buffer is changed.
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-39")]
    pub fn write_canonical_decimal(
        &self,
        output: &mut Vec<u8>,
        bounds: &crate::Bounds,
    ) -> Result<(), crate::Stop> {
        bounds.check(crate::LimitKind::IntegerBits, self.magnitude_bits())?;
        let mut traversal = crate::value_traversal::scalar_traversal(bounds);
        let mut control = DecimalTraversal {
            traversal: &mut traversal,
            output_owner: None,
            output: None,
        };
        let max = usize::try_from(bounds.limits().text_input_bytes).unwrap_or(usize::MAX);
        let text = match self.decimal_string(max, &mut control) {
            Ok(text) => text,
            Err(DecimalTraversalError::Decimal(IntegerDecimalError::ByteLimit {
                required,
                ..
            })) => {
                bounds.check_needed(
                    crate::LimitKind::TextInputBytes,
                    crate::Needed::from_size(required as u128),
                )?;
                unreachable!("decimal output exceeded its checked byte bound");
            }
            Err(error) => {
                return Err(match crate::operation_result::access_stop(error.access_error()) {
                    Ok(stop) => stop,
                    Err(never) => match never {},
                });
            }
        };
        append_decimal_output(output, text.as_bytes(), |output, additional| {
            output.try_reserve_exact(additional)
        })
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn decimal_string<C: DecimalControl>(
        &self,
        max_bytes: usize,
        control: &mut C,
    ) -> Result<String, C::Error> {
        let chunks = self.decimal_chunks(control)?;
        let negative = self.is_negative();
        let highest = chunks.last().copied().unwrap_or(0);
        let highest_digits = if highest == 0 {
            1
        } else {
            highest.ilog10() as usize + 1
        };
        let count = chunks.len().max(1);
        let required = decimal_length(count, highest_digits, negative, max_bytes)?;
        let mut output = String::new();
        reserve_decimal_output(&mut output, required, control)?;
        if negative {
            output.push('-');
        }
        write_decimal_chunk(&mut output, highest, highest_digits);
        for (index, chunk) in chunks.iter().rev().skip(1).enumerate() {
            control.checkpoint(index)?;
            write_decimal_chunk(&mut output, *chunk, 9);
        }
        Ok(output)
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    fn decimal_chunks<C: DecimalControl>(&self, control: &mut C) -> Result<Vec<u32>, C::Error> {
        let mut chunks = Vec::new();
        match &self.0 {
            IntegerRepr::Small64 { value, .. } => {
                let mut magnitude = value.unsigned_abs();
                let mut limbs = [0_u32; 2];
                let mut count = 0;
                while magnitude != 0 {
                    limbs[count] = magnitude as u32;
                    magnitude >>= 32;
                    count += 1;
                }
                for limb in limbs[..count].iter().rev() {
                    append_binary_limb(&mut chunks, *limb, control)?;
                }
            }
            IntegerRepr::Small128 { value, .. } => {
                let mut magnitude = value.unsigned_abs();
                let mut limbs = [0_u32; 4];
                let mut count = 0;
                while magnitude != 0 {
                    limbs[count] = magnitude as u32;
                    magnitude >>= 32;
                    count += 1;
                }
                for limb in limbs[..count].iter().rev() {
                    append_binary_limb(&mut chunks, *limb, control)?;
                }
            }
            IntegerRepr::LargeDigits { limbs, .. } => {
                for (index, limb) in limbs.iter().rev().enumerate() {
                    control.checkpoint(index)?;
                    append_binary_limb(&mut chunks, *limb, control)?;
                }
            }
        }
        Ok(chunks)
    }
}

#[implements("FR-390-AC-8", "FR-418-AC-39")]
fn append_decimal_output<E>(
    output: &mut Vec<u8>,
    bytes: &[u8],
    reserve: impl FnOnce(&mut Vec<u8>, usize) -> Result<(), E>,
) -> Result<(), crate::Stop> {
    let requested = output
        .len()
        .checked_add(bytes.len())
        .ok_or(crate::Stop::Physical(crate::PhysicalStop::Capacity {
            requested: crate::Needed::Unrepresentable,
        }))?;
    core::alloc::Layout::array::<u8>(requested).map_err(|_| {
        crate::Stop::Physical(crate::PhysicalStop::Capacity {
            requested: crate::Needed::Unrepresentable,
        })
    })?;
    reserve(output, bytes.len()).map_err(|_| {
        crate::Stop::Physical(crate::PhysicalStop::Allocation {
            requested_bytes: requested,
        })
    })?;
    output.extend_from_slice(bytes);
    Ok(())
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Integer {
    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        match (self.inline_decimal_digits(), result) {
            (Some(expected), Ok(actual)) => actual == expected,
            _ => true,
        }
    ))]
    pub(crate) fn decimal_digits_with_traversal<E>(
        &self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<u64, crate::OperationError<E>> {
        if let Some(inline) = self.native() {
            return Ok(crate::native_decimal::operations::digits_of(
                inline.unsigned_abs(),
            ));
        }
        self.wide_decimal_digits_with_traversal(traversal)
    }
}

impl Integer {
    #[cfg_attr(verus_keep_ghost, verus_spec)]
    #[cfg_attr(verus_keep_ghost, verifier::external_body)]
    fn wide_decimal_digits_with_traversal<E>(
        &self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<u64, crate::OperationError<E>> {
        let mut control = DecimalTraversal {
            traversal,
            output_owner: None,
            output: None,
        };
        let chunks = self
            .decimal_chunks(&mut control)
            .map_err(DecimalTraversalError::access_error)?;
        let highest = chunks.last().copied().unwrap_or(0);
        let highest_digits = if highest == 0 {
            1
        } else {
            highest.ilog10() as usize + 1
        };
        let len = decimal_length(chunks.len().max(1), highest_digits, false, usize::MAX)
            .map_err(|error| DecimalTraversalError::<E>::from(error).access_error())?;
        u64::try_from(len).map_err(|_| crate::IdentityCopyError::Capacity { requested: len })
    }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Integer {
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        result == self.inline_view()
    ))]
    pub(crate) fn native(&self) -> Option<i128> {
        match &self.0 {
            IntegerRepr::Small64 { value, .. } => Some(*value as i128),
            IntegerRepr::Small128 { value, .. } => Some(*value),
            IntegerRepr::LargeDigits { .. } => None,
        }
    }
}

impl Default for Integer {
    fn default() -> Self {
        Self::small64(0)
    }
}

impl Integer {
    pub(crate) fn clone(&self) -> Self {
        match &self.0 {
            IntegerRepr::Small64 { value, .. } => Self::small64(*value),
            IntegerRepr::Small128 { value, .. } => Self::small128(*value),
            IntegerRepr::LargeDigits { sign, limbs, .. } => Self(IntegerRepr::LargeDigits {
                sign: *sign,
                limbs: limbs.clone(),
                _storage: None,
                cache: once_cell::race::OnceBox::new(),
            }),
        }
    }
}

#[cfg(any(test, kani))]
impl Clone for Integer {
    fn clone(&self) -> Self {
        Integer::clone(self)
    }
}

impl PartialEq for Integer {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == core::cmp::Ordering::Equal
    }
}
impl Eq for Integer {}
impl PartialOrd for Integer {
    fn partial_cmp(&self, other: &Self) -> Option<core::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Integer {
    #[implements("FR-418-AC-1")]
    fn cmp(&self, other: &Self) -> core::cmp::Ordering {
        {
            let negative = self.is_negative();
            if negative != other.is_negative() {
                return if negative {
                    core::cmp::Ordering::Less
                } else {
                    core::cmp::Ordering::Greater
                };
            }
            let (left, right) = (self.magnitude(), other.magnitude());
            let (left, right) = (left.as_slice(), right.as_slice());
            let order = left
                .len()
                .cmp(&right.len())
                .then_with(|| left.iter().rev().cmp(right.iter().rev()));
            if negative {
                order.reverse()
            } else {
                order
            }
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Integer {
    /// Borrowed native integer order through the caller's original mechanical
    /// capability, without a semantic size admission or a synthetic Value.

    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        match (self.inline_view(), other.inline_view(), result) {
            (Some(left), Some(right), Ok(order)) =>
                order == verus_comparison::signed_order(left as int, right as int),
            (_, _, Err(crate::identity_copy::IdentityCopyError::Cancelled(_))) | (_, _, Ok(_)) => true,
            _ => false,
        }
    ))]
    pub(crate) fn compare_with_traversal<E>(
        &self,
        other: &Self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<core::cmp::Ordering, crate::OperationError<E>> {
        let negative = self.is_negative();
        if negative != other.is_negative() {
            return Ok(if negative {
                core::cmp::Ordering::Less
            } else {
                core::cmp::Ordering::Greater
            });
        }
        let (a, b) = (self.magnitude(), other.magnitude());
        let (a, b) = (a.as_slice(), b.as_slice());
        let order = match compare_magnitudes_with_traversal(a, b, traversal) {
            Ok(order) => order,
            Err(error) => return Err(error),
        };
        Ok(if negative { order.reverse() } else { order })
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    match result {
        Ok(order) => verus_comparison::canonical(a@) && verus_comparison::canonical(b@)
            ==> order == verus_comparison::signed_order(
                verus_comparison::limb_sum(a@), verus_comparison::limb_sum(b@)),
        Err(crate::identity_copy::IdentityCopyError::Cancelled(_)) => true,
        Err(_) => false,
    }
))]
fn compare_magnitudes_with_traversal<E>(
    a: &[u32],
    b: &[u32],
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<core::cmp::Ordering, crate::OperationError<E>> {
    if a.len() != b.len() {
        #[cfg(verus_keep_ghost)]
        proof! {
            if verus_comparison::canonical(a@) && verus_comparison::canonical(b@) {
                verus_comparison::canonical_magnitude_range(a@);
                verus_comparison::canonical_magnitude_range(b@);
                if a@.len() < b@.len() {
                    verus_comparison::radix_monotone(a@.len() as int, b@.len() as int - 1);
                } else {
                    verus_comparison::radix_monotone(b@.len() as int, a@.len() as int - 1);
                }
            }
        }
        return Ok(if a.len() < b.len() {
            core::cmp::Ordering::Less
        } else {
            core::cmp::Ordering::Greater
        });
    }

    let mut remaining = a.len();
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            remaining <= a@.len(),
            a@.len() == b@.len(),
            forall|i: int| remaining <= i < a@.len() ==> #[trigger] a@[i] == b@[i],
        decreases remaining,
    ))]
    while remaining != 0 {
        let index = remaining - 1;
        if let Err(error) = traversal.checkpoint(a.len() - remaining) {
            return Err(error);
        }
        let left = a[index];
        let right = b[index];
        if left != right {
            #[cfg(verus_keep_ghost)]
            proof! {
                if verus_comparison::canonical(a@) && verus_comparison::canonical(b@) {
                    assert(forall|i: int| index < i < a@.len() ==> #[trigger] a@[i] == b@[i]);
                    verus_comparison::differing_high_limb(a@, b@, index as int);
                }
            }
            return Ok(if left < right {
                core::cmp::Ordering::Less
            } else {
                core::cmp::Ordering::Greater
            });
        }
        #[cfg(verus_keep_ghost)]
        proof! {
            assert forall|i: int| index <= i < a@.len() implies #[trigger] a@[i] == b@[i] by {
                if i > index {
                    assert(remaining <= i);
                }
            }
        }
        remaining = index;
    }
    #[cfg(verus_keep_ghost)]
    proof! { assert(a@ =~= b@); }
    Ok(core::cmp::Ordering::Equal)
}

impl Hash for Integer {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.is_negative().hash(state);
        self.magnitude().as_slice().hash(state);
    }
}

/// A borrowed or inline view of an integer's magnitude limbs.
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Magnitude<'a> {
    Inline { limbs: [u32; 4], len: usize },
    Slice(&'a [u32]),
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Magnitude<'_> {
    #[cfg_attr(verus_keep_ghost, verus_spec(result =>
        requires self.has_valid_limb_length(),
        ensures result@ == self.limb_view()
    ))]
    pub(crate) fn as_slice(&self) -> &[u32] {
        match self {
            Self::Inline { limbs, len } => &limbs[..*len],
            Self::Slice(limbs) => limbs,
        }
    }
}

pub(crate) struct MagnitudeLimbs<'a>(MagnitudeLimbsSource<'a>);

enum MagnitudeLimbsSource<'a> {
    Small { magnitude: u128, remaining: u8 },
    Copied(core::slice::Iter<'a, u32>),
}

impl Iterator for MagnitudeLimbs<'_> {
    type Item = u32;
    fn next(&mut self) -> Option<Self::Item> {
        match &mut self.0 {
            MagnitudeLimbsSource::Small {
                magnitude,
                remaining,
            } if *remaining > 0 => {
                let limb = *magnitude as u32;
                *magnitude >>= 32;
                *remaining -= 1;
                Some(limb)
            }
            MagnitudeLimbsSource::Small { .. } => None,
            MagnitudeLimbsSource::Copied(digits) => digits.next().copied(),
        }
    }
}
impl fmt::Debug for Integer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(value) = self.native() {
            formatter.debug_tuple("Integer").field(&value).finish()
        } else {
            #[cfg(any(test, kani))]
            {
                return formatter
                    .debug_tuple("Integer")
                    .field(self.as_big())
                    .finish();
            }
            #[cfg(not(any(test, kani)))]
            {
                formatter
                    .debug_struct("Integer")
                    .field("negative", &self.is_negative())
                    .field("magnitude_bits", &self.magnitude_bits())
                    .finish()
            }
        }
    }
}

/// A shared borrow admitted as a nonzero mathematical integer (FR-374).
///
/// Trace: FR-374-AC-2
///
/// Copying the token preserves the borrow and never clones its integer.
/// External callers obtain it through TryFrom<&Integer>. The token borrows
/// its referent and rejects zero; public division takes immutable Bounds and
/// a live storage owner.
///
/// ```
/// use filament_exact::{Integer, NonZeroInteger};
/// let divisor = Integer::from(2_i64);
/// let token = NonZeroInteger::try_from(&divisor).unwrap();
/// assert_eq!(token.get(), &divisor);
/// assert!(NonZeroInteger::try_from(&Integer::zero()).is_err());
/// ```
///
/// The referent is private, immutable and cannot outlive its owner:
///
/// ```compile_fail,E0423
/// use filament_exact::{Integer, NonZeroInteger};
/// let zero = Integer::zero();
/// let token = NonZeroInteger(&zero);
/// ```
///
/// ```compile_fail,E0594
/// use filament_exact::{Integer, NonZeroInteger};
/// let two = Integer::from(2_i64);
/// let token = NonZeroInteger::try_from(&two).unwrap();
/// *token.get() = Integer::zero();
/// ```
///
/// ```compile_fail,E0597
/// use filament_exact::{Integer, NonZeroInteger};
/// let token = {
///     let two = Integer::from(2_i64);
///     NonZeroInteger::try_from(&two).unwrap()
/// };
/// let _ = token.get();
/// ```
///
/// The owner cannot be replaced while an admitted borrow remains in use:
///
/// ```compile_fail,E0506
/// use filament_exact::{Integer, NonZeroInteger};
/// let mut two = Integer::from(2_i64);
/// let token = NonZeroInteger::try_from(&two).unwrap();
/// two = Integer::zero();
/// let _ = token.get();
/// ```
///
/// Zero cannot be produced through a default or internal constructor:
///
/// ```compile_fail,E0277
/// use filament_exact::NonZeroInteger;
/// let token: NonZeroInteger<'_> = Default::default();
/// ```
///
/// ```compile_fail,E0624
/// use filament_exact::{Integer, NonZeroInteger};
/// let zero = Integer::zero();
/// let token = NonZeroInteger::from_proven_nonzero(&zero);
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub struct NonZeroInteger<'a>(&'a Integer);

/// Admission of a zero integer as a divisor was requested.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("zero integer divisor")]
pub struct ZeroDivisor;

impl<'a> TryFrom<&'a Integer> for NonZeroInteger<'a> {
    type Error = ZeroDivisor;

    fn try_from(value: &'a Integer) -> Result<Self, Self::Error> {
        if value.is_zero() {
            Err(ZeroDivisor)
        } else {
            Ok(Self(value))
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl<'a> NonZeroInteger<'a> {
    /// Borrow the original admitted integer without granting mutation.
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        result.inline_view() == self.inline_view()
    ))]
    pub fn get(self) -> &'a Integer {
        self.0
    }

    /// Borrow an integer whose owning canonical path proves it nonzero.
    /// Every caller documents that mathematical premise. A violated premise
    /// is an implementation defect, rather than a substitute arithmetic value.
    #[cfg_attr(verus_keep_ghost, verus_spec(result =>
        requires value.inline_view().is_some(), value.inline_view().unwrap() != 0,
        ensures result.inline_view() == value.inline_view()
    ))]
    pub(crate) fn from_proven_nonzero(value: &'a Integer) -> Self {
        assert!(!value.is_zero(), "canonical divisor must be nonzero");
        Self(value)
    }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Integer {
    /// Return the exact signed native value when this integer is stored inline.
    ///
    /// This conversion does not allocate. Large integers return `None` without
    /// materializing a `BigInt` image or copying their limb storage.
    pub fn to_i128(&self) -> Option<i128> {
        self.native()
    }

    /// Return the exact non-negative difference from `lower` when it fits in
    /// `u64`, without allocating or materializing a `BigInt` image.
    ///
    /// Values with opposite signs can only be represented here when both fit
    /// in the inline representation, which is handled by the checked native
    /// subtraction fast path.
    #[implements("FR-418-AC-37")]
    pub fn difference_u64(&self, lower: &Integer) -> Option<u64> {
        if let (Some(upper), Some(lower)) = (self.to_i128(), lower.to_i128()) {
            return u64::try_from(upper.checked_sub(lower)?).ok();
        }
        if self < lower || self.is_negative() != lower.is_negative() {
            return None;
        }

        let (minuend, subtrahend) = if self.is_negative() {
            (lower.magnitude(), self.magnitude())
        } else {
            (self.magnitude(), lower.magnitude())
        };
        let (minuend, subtrahend) = (minuend.as_slice(), subtrahend.as_slice());
        let mut result = 0_u64;
        let mut borrow = false;
        for index in 0..minuend.len().max(subtrahend.len()) {
            let left = minuend.get(index).copied().unwrap_or(0);
            let right = subtrahend.get(index).copied().unwrap_or(0);
            let (difference, first_borrow) = left.overflowing_sub(right);
            let (difference, second_borrow) = difference.overflowing_sub(u32::from(borrow));
            borrow = first_borrow || second_borrow;
            if index < 2 {
                result |= u64::from(difference) << (index * 32);
            } else if difference != 0 {
                return None;
            }
        }
        (!borrow).then_some(result)
    }

    /// The integer zero.
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures result.inline_view() == Some(0)))]
    pub fn zero() -> Self {
        Self::small64(0)
    }

    /// Whether this integer is zero.
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        self.inline_view().is_some() ==> result == (self.inline_view().unwrap() == 0)
    ))]
    pub fn is_zero(&self) -> bool {
        match &self.0 {
            IntegerRepr::Small64 { value, .. } => *value == 0,
            IntegerRepr::Small128 { value, .. } => *value == 0,
            IntegerRepr::LargeDigits { sign, .. } => matches!(sign, Sign::NoSign),
        }
    }

    /// Whether this integer is strictly negative.
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        self.inline_view().is_some() ==> result == (self.inline_view().unwrap() < 0)
    ))]
    pub fn is_negative(&self) -> bool {
        match &self.0 {
            IntegerRepr::Small64 { value, .. } => *value < 0,
            IntegerRepr::Small128 { value, .. } => *value < 0,
            IntegerRepr::LargeDigits { sign, .. } => matches!(sign, Sign::Minus),
        }
    }
}

impl Integer {
    /// The integer one.
    pub fn one() -> Self {
        Self::small64(1)
    }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Integer {
    /// `bits(x)` from `bounded execution`: the magnitude bit length,
    /// where zero has length one.
    #[cfg_attr(verus_keep_ghost, verus_spec(bits => ensures
        self.inline_bits().is_some() ==> bits == self.inline_bits().unwrap()
    ))]
    pub fn magnitude_bits(&self) -> u64 {
        match &self.0 {
            IntegerRepr::Small64 { value, .. } => {
                crate::native_decimal::operations::bits_of((*value as i128).unsigned_abs())
            }
            IntegerRepr::Small128 { value, .. } => {
                crate::native_decimal::operations::bits_of(value.unsigned_abs())
            }
            IntegerRepr::LargeDigits { limbs, .. } => wide_magnitude_bits(limbs),
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec)]
#[cfg_attr(verus_keep_ghost, verifier::external_body)]
fn wide_magnitude_bits(limbs: &[u32]) -> u64 {
    limbs.last().map_or(1, |top| {
        (limbs.len() as u64 - 1) * 32 + u64::from(32 - top.leading_zeros())
    })
}

impl Integer {
    /// `digits(x)` from `bounded execution`: the base-ten magnitude
    /// digit count, where zero has one digit.
    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn decimal_digits(&self) -> u64 {
        crate::value_traversal::permitting(|traversal| {
            self.decimal_digits_with_traversal(traversal)
        })
    }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Integer {
    /// The value as a `u64`, if it is one.
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures result == self.inline_u64()))]
    pub fn to_u64(&self) -> Option<u64> {
        // LargeDigits is canonical and outside the signed i128 range, so
        // none of those values can fit u64. Do not materialize a BigInt image
        // merely to reject that bounded conversion.
        match self.native() {
            Some(value) if 0 <= value && value <= u64::MAX as i128 => Some(value as u64),
            _ => None,
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Integer {
    /// The magnitude as a limb slice, least significant first, without high zero
    /// limbs and without allocating.
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        result.has_valid_limb_length(),
        self.inline_view().is_some() ==> (
            verus_comparison::canonical(result.limb_view())
            && verus_comparison::limb_sum(result.limb_view())
                == verus_comparison::unsigned_value(self.inline_view().unwrap() as int)
        )
    ))]
    pub(crate) fn magnitude(&self) -> Magnitude<'_> {
        let magnitude = match &self.0 {
            IntegerRepr::Small64 { value, .. } => (*value as i128).unsigned_abs(),
            IntegerRepr::Small128 { value, .. } => value.unsigned_abs(),
            IntegerRepr::LargeDigits { limbs, .. } => return Magnitude::Slice(limbs),
        };
        let mut limbs = [0_u32; 4];
        let mut len = 0;
        let mut rest = magnitude;
        #[cfg_attr(verus_keep_ghost, verus_spec(
            invariant
                len <= 4,
                magnitude as int == verus_comparison::limb_sum(limbs@.take(len as int))
                    + rest as int * verus_comparison::radix_power(len as int),
                rest == 0 ==> verus_comparison::canonical(limbs@.take(len as int)),
            decreases 4 - len,
        ))]
        while rest != 0 {
            #[cfg(verus_keep_ghost)]
            let before = limbs;
            #[cfg(verus_keep_ghost)]
            let previous_rest = rest;
            #[cfg(verus_keep_ghost)]
            proof! {
                let prefix = limbs@.take(len as int);
                verus_comparison::magnitude_range(prefix);
                if len == 4 {
                    let full_radix = verus_comparison::radix_power(4);
                    assert(full_radix == u128::MAX as int + 1);
                    assert(rest as int * full_radix >= full_radix) by (nonlinear_arith)
                        requires rest > 0, full_radix > 0;
                    assert(magnitude as int >= full_radix);
                }
                assert(len < 4);
                verus_comparison::split_low_limb(rest);
            }
            limbs[len] = rest as u32;
            rest >>= 32;
            #[cfg(verus_keep_ghost)]
            proof! {
                verus_comparison::extend_limb_sum(before@, limbs@, len as int);
                verus_comparison::radix_step(len as int);
                if rest == 0 {
                    assert(limbs@[len as int] != 0);
                    assert(limbs@.take(len as int + 1).last() == limbs@[len as int]);
                }
                assert(previous_rest as int == rest as int * verus_comparison::radix_power(1)
                    + limbs@[len as int] as int);
                assert(magnitude as int == verus_comparison::limb_sum(limbs@.take(len as int + 1))
                    + rest as int * verus_comparison::radix_power(len as int + 1)) by (nonlinear_arith)
                    requires
                        previous_rest as int == rest as int * verus_comparison::radix_power(1)
                            + limbs@[len as int] as int,
                        magnitude as int == verus_comparison::limb_sum(before@.take(len as int))
                            + previous_rest as int * verus_comparison::radix_power(len as int),
                        verus_comparison::limb_sum(limbs@.take(len as int + 1))
                            == verus_comparison::limb_sum(before@.take(len as int))
                                + limbs@[len as int] as int * verus_comparison::radix_power(len as int),
                        verus_comparison::radix_power(len as int + 1)
                            == verus_comparison::radix_power(len as int) * verus_comparison::radix_power(1),
                    ;
            }
            len += 1;
        }
        Magnitude::Inline { limbs, len }
    }
}

impl Integer {
    pub(crate) fn magnitude_limbs(&self) -> MagnitudeLimbs<'_> {
        let magnitude = match &self.0 {
            IntegerRepr::Small64 { value, .. } => i128::from(*value).unsigned_abs(),
            IntegerRepr::Small128 { value, .. } => value.unsigned_abs(),
            IntegerRepr::LargeDigits { limbs, .. } => {
                return MagnitudeLimbs(MagnitudeLimbsSource::Copied(limbs.iter()));
            }
        };
        let bits = 128 - magnitude.leading_zeros();
        let remaining = u8::try_from(bits.div_ceil(32)).unwrap_or(0);
        MagnitudeLimbs(MagnitudeLimbsSource::Small {
            magnitude,
            remaining,
        })
    }

    /// The magnitude `|self|`.
    pub(crate) fn abs(&self) -> Self {
        self.abs_unlimited()
    }

    /// `(self / 2^k, k)` for the greatest `k <= limit` with `2^k | self`.
    /// Zero has no greatest such `k` and is returned with `k = 0`.
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub(crate) fn split_factor_two(&self, limit: u64) -> (Self, u64) {
        crate::value_traversal::permitting(|traversal| {
            self.split_factor_prime_with_traversal(2, limit, traversal)
        })
    }

    // The ascending ladder strips prime^(1,2,4,...) while it fits and divides;
    // the descending pass strips the remaining binary multiplicity. Thus the
    // existing factorization takes logarithmically many whole divisions, and
    // each division/ladder block is admitted by its actual shared owner.
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub(crate) fn split_factor_prime_with_traversal<E>(
        &self,
        prime: u32,
        limit: u64,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<(Self, u64), crate::OperationError<E>> {
        let mut remaining = traversal.copy_integer(self)?;
        if remaining.is_zero() {
            return Ok((remaining, 0));
        }
        let mut count = 0_u64;
        let mut powers = crate::value_traversal::Worklist::new();
        traversal.push_pending(&mut powers, (Self::from(i64::from(prime)), 1_u64))?;
        loop {
            let (power, width) = powers.last().expect("the ladder starts with its prime");
            if *width > limit - count {
                break;
            }
            let divisor = NonZeroInteger::from_proven_nonzero(power);
            let (quotient, remainder) = traversal.divide_floor(&remaining, divisor)?;
            if !remainder.is_zero() {
                break;
            }
            remaining = quotient;
            count += width;
            let next_width = width
                .checked_mul(2)
                .ok_or(crate::IdentityCopyError::Capacity {
                    requested: usize::MAX,
                })?;
            let next = (traversal.multiply(power, power)?, next_width);
            traversal.push_pending(&mut powers, next)?;
        }
        for (power, width) in powers.iter().rev() {
            if *width > limit - count {
                continue;
            }
            let divisor = NonZeroInteger::from_proven_nonzero(power);
            let (quotient, remainder) = traversal.divide_floor(&remaining, divisor)?;
            traversal.poll()?;
            if remainder.is_zero() {
                remaining = quotient;
                count += width;
            }
        }
        Ok((remaining, count))
    }

    /// `self × 2^shift`. Callers bound the result size before calling.
    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn shifted_left(&self, shift: u64) -> Self {
        crate::value_traversal::permitting(|traversal| traversal.shift_left(self, shift))
    }

    /// Whether this integer is even.
    pub fn is_even(&self) -> bool {
        self.magnitude()
            .as_slice()
            .first()
            .is_none_or(|limb| limb & 1 == 0)
    }

    /// `self + other`. Exact; unbounded `Integer` addition never overflows.
    pub(crate) fn add(&self, other: &Self) -> Self {
        self.add_unlimited(other)
    }

    /// `self - other`. Exact; unbounded `Integer` subtraction never
    /// overflows.
    pub(crate) fn sub(&self, other: &Self) -> Self {
        self.sub_unlimited(other)
    }

    /// `self × other`. Exact; unbounded `Integer` multiplication never
    /// overflows.
    pub(crate) fn mul(&self, other: &Self) -> Self {
        self.mul_unlimited(other)
    }

    /// `-self`.
    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn neg(&self) -> Self {
        Self::zero().sub_unlimited(self)
    }

    /// The greatest common divisor of `self` and `other`, non-negative.
    pub(crate) fn gcd(&self, other: &Self) -> Self {
        self.gcd_unlimited(other)
    }

    /// Quotient rounded toward zero with an admitted nonzero divisor.
    /// Intended for division known to be exact; divisibility is not checked.
    pub(crate) fn exact_div(&self, divisor: NonZeroInteger<'_>) -> Self {
        self.exact_div_unlimited(divisor)
    }

    /// Truncating quotient/remainder; `divisor` is nonzero.
    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn div_rem_truncating(&self, divisor: NonZeroInteger<'_>) -> (Self, Self) {
        crate::division::DivisionProfile::Truncating.apply(self, divisor)
    }

    /// Floor quotient/remainder; `divisor` is nonzero.
    pub(crate) fn div_mod_floor(&self, divisor: NonZeroInteger<'_>) -> (Self, Self) {
        self.div_mod_floor_unlimited(divisor)
    }

    /// Exact `10^exponent`.
    pub fn power_of_ten(exponent: u64, bounds: &crate::Bounds) -> Result<Self, crate::Stop> {
        bounds.check(crate::LimitKind::ScaleExpansion, exponent)?;
        if exponent == 0 {
            bounds.check(crate::LimitKind::IntegerBits, 1)?;
            bounds.check(crate::LimitKind::ValueOccurrences, 1)?;
            return Ok(Self::one());
        }
        Self::from(10_i64).pow(&Self::from(exponent), bounds)
    }

    /// `bits(|factor| × |base|^exponent)` for a nonnegative `exponent`, derived
    /// without materializing the power.
    ///
    /// A power-of-two base is exact by shifting. Otherwise the power is bracketed
    /// by truncated lower and upper `P`-bit mantissas under a shared binary
    /// exponent, and `P` doubles until both brackets have one bit length. The
    /// product is then not a power of two, so a finite precision separates it
    /// from the nearest power of two and the loop terminates.
    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn power_product_bits(
        factor: &Self,
        base: &Self,
        exponent: &Self,
        bounds: &crate::Bounds,
    ) -> Result<Self, crate::Stop> {
        bounds.check(
            crate::LimitKind::IntegerBits,
            factor
                .magnitude_bits()
                .max(base.magnitude_bits())
                .max(exponent.magnitude_bits()),
        )?;
        bounds.check(crate::LimitKind::ValueOccurrences, 1)?;
        crate::value_traversal::scalar(bounds, |traversal| {
            crate::operation_result::split(
                Self::power_product_bits_with_traversal(factor, base, exponent, traversal)
                    .map_err(Into::into),
            )
        })
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn power_product_bits_with_traversal<E>(
        factor: &Self,
        base: &Self,
        exponent: &Self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Self, crate::OperationError<E>> {
        let factor = traversal.absolute(factor)?;
        let base = traversal.absolute(base)?;
        let exponent = traversal.absolute(exponent)?;
        if factor.is_zero() || base.is_zero() && !exponent.is_zero() {
            return traversal.integer_units(1);
        }
        if exponent.is_zero()
            || base
                .compare_with_traversal(&Self::one(), traversal)?
                .is_eq()
        {
            return traversal.integer_units(factor.magnitude_bits());
        }
        let magnitude = base.magnitude();
        let mut power_shift = None;
        let mut power_of_two = true;
        for (at, limb) in magnitude.as_slice().iter().enumerate() {
            traversal.checkpoint(at)?;
            if *limb == 0 {
                continue;
            }
            if power_shift.is_some() || !limb.is_power_of_two() {
                power_of_two = false;
                break;
            }
            let at = u64::try_from(at).map_err(|_| crate::IdentityCopyError::Capacity {
                requested: usize::MAX,
            })?;
            power_shift = Some(
                at.checked_mul(32)
                    .and_then(|value| value.checked_add(u64::from(limb.trailing_zeros())))
                    .ok_or(crate::IdentityCopyError::Capacity {
                        requested: usize::MAX,
                    })?,
            );
        }
        if power_of_two {
            if let Some(shift) = power_shift {
                let shift = traversal.integer_units(shift)?;
                let shift = traversal.multiply(&shift, &exponent)?;
                let bits = traversal.integer_units(factor.magnitude_bits())?;
                return traversal.add(&bits, &shift);
            }
        }
        // Use a finite precision ceiling derived from input widths and the
        // admitted storage owner. Never double into unbounded scratch.
        let ceiling = factor
            .magnitude_bits()
            .saturating_add(base.magnitude_bits())
            .saturating_add(exponent.magnitude_bits())
            .saturating_mul(4)
            .max(64);
        let mut precision = 64_u64.min(ceiling);
        loop {
            let (low, high) = bracket_bits(&factor, &base, &exponent, precision, traversal)?;
            if low.compare_with_traversal(&high, traversal)?.is_eq() {
                return Ok(low);
            }
            if precision == ceiling {
                return Err(crate::IdentityCopyError::Capacity {
                    requested: usize::MAX,
                });
            }
            precision = precision.saturating_mul(2).min(ceiling);
        }
    }

    /// `2^exponent`.
    fn power_of_two(exponent: u32) -> Self {
        Self::from_big_normalized(BigInt::one() << exponent)
    }
}

/// Bit lengths of a lower and upper bound of `factor × base^exponent`, each kept
/// to at most `precision` mantissa bits.
#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
fn bracket_bits<E>(
    factor: &Integer,
    base: &Integer,
    exponent: &Integer,
    precision: u64,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<(Integer, Integer), crate::OperationError<E>> {
    let (low, high, shift) = bracket(factor, base, exponent, precision, traversal)?;
    let low_bits = if low.is_zero() {
        0
    } else {
        low.magnitude_bits()
    };
    let high_bits = if high.is_zero() {
        0
    } else {
        high.magnitude_bits()
    };
    let low_bits = traversal.integer_units(low_bits)?;
    let high_bits = traversal.integer_units(high_bits)?;
    Ok((
        traversal.add(&low_bits, &shift)?,
        traversal.add(&high_bits, &shift)?,
    ))
}

/// The original bounded-mantissa interval power, sharing builder Integer
/// arithmetic instead of privately allocating BigUint operations.
#[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
fn bracket<E>(
    factor: &Integer,
    base: &Integer,
    exponent: &Integer,
    precision: u64,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<(Integer, Integer, Integer), crate::OperationError<E>> {
    let mut low = traversal.integer_units(1)?;
    let mut high = traversal.integer_units(1)?;
    let mut shift = traversal.integer_units(0)?;
    let truncate = |low: &mut Integer,
                    high: &mut Integer,
                    shift: &mut Integer,
                    traversal: &mut crate::value_traversal::Traversal<'_, E>|
     -> Result<(), crate::OperationError<E>> {
        let excess = high.magnitude_bits().saturating_sub(precision);
        if excess > 0 {
            *low = traversal.shift_right(low, excess)?;
            let power = traversal.shift_left(&Integer::one(), excess)?;
            let mask = traversal.subtract(&power, &Integer::one())?;
            let rounded = traversal.add(high, &mask)?;
            *high = traversal.shift_right(&rounded, excess)?;
            let excess = traversal.integer_units(excess)?;
            *shift = traversal.add(shift, &excess)?;
        }
        Ok(())
    };
    let limbs = exponent.magnitude();
    for (index, bit) in (0..exponent.magnitude_bits()).rev().enumerate() {
        traversal.checkpoint(index)?;
        low = traversal.multiply(&low, &low)?;
        high = traversal.multiply(&high, &high)?;
        shift = traversal.add(&shift, &shift)?;
        truncate(&mut low, &mut high, &mut shift, traversal)?;
        let at = usize::try_from(bit / 32).map_err(|_| crate::IdentityCopyError::Capacity {
            requested: usize::MAX,
        })?;
        if limbs.as_slice()[at] & (1_u32 << (bit % 32)) != 0 {
            low = traversal.multiply(&low, base)?;
            high = traversal.multiply(&high, base)?;
            truncate(&mut low, &mut high, &mut shift, traversal)?;
        }
    }
    low = traversal.multiply(&low, factor)?;
    high = traversal.multiply(&high, factor)?;
    Ok((low, high, shift))
}

impl From<i64> for Integer {
    fn from(value: i64) -> Self {
        Self::small64(value)
    }
}

impl From<i128> for Integer {
    fn from(value: i128) -> Self {
        Self::small128(value)
    }
}

impl From<usize> for Integer {
    fn from(value: usize) -> Self {
        match i128::try_from(value) {
            Ok(value) => Self::small128(value),
            Err(_) => Self::from_big_normalized(BigInt::from(value)),
        }
    }
}

impl From<u64> for Integer {
    fn from(value: u64) -> Self {
        Self::small128(i128::from(value))
    }
}

#[cfg(any(test, kani))]
impl fmt::Display for Integer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.native() {
            Some(value) => fmt::Display::fmt(&value, formatter),
            None => formatter.write_str(
                &self
                    .try_to_decimal_string(usize::MAX)
                    .map_err(|_| fmt::Error)?,
            ),
        }
    }
}

/// The canonical integer spelling `^(0|-?[1-9][0-9]*)$` was not supplied.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("non-canonical integer spelling")]
pub struct NonCanonicalInteger;

#[cfg(any(test, kani))]
impl FromStr for Integer {
    type Err = NonCanonicalInteger;

    /// Parse the canonical wire spelling used by complete-V1 schemas.
    fn from_str(spelling: &str) -> Result<Self, Self::Err> {
        Self::parse_unlimited(spelling)
    }
}

/// A nonempty inclusive integer domain `[lower, upper]`.
///
/// This is the finite domain descriptor consumed by bounded backends; it is
/// never inferred from a host integer width.
#[derive(Debug, Eq)]
pub struct IntegerInterval {
    lower: Integer,
    upper: Integer,
}

/// An interval's lower bound exceeds its upper bound.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("empty integer interval")]
pub struct EmptyInterval;

impl IntegerInterval {
    /// Copy the admitted payload under the caller's live owner and cancellation.
    pub fn checked_copy(
        &self,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        crate::value_traversal::bounded(bounds, storage, |context| {
            crate::operation_result::split((|| {
                for endpoint in [self.lower(), self.upper()] {
                    bounds.check(crate::LimitKind::IntegerBits, endpoint.magnitude_bits())?;
                }
                Ok(self.copy_with_traversal(context)?)
            })())
        })
    }
}

impl IntegerInterval {
    #[implements("FR-418-AC-9")]
    pub(crate) fn clone(&self) -> Self {
        crate::value_traversal::permitting(|traversal| self.copy_with_traversal(traversal))
    }
}

#[cfg(any(test, kani))]
impl Clone for IntegerInterval {
    fn clone(&self) -> Self {
        IntegerInterval::clone(self)
    }
}

impl IntegerInterval {
    /// Copy this validated domain into its native owned refusal target.
    /// The caller moves the box into its original semantic refusal variant;
    /// no endpoint validation is repeated.

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    pub(crate) fn copy_with_traversal<E>(
        &self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Self, crate::OperationError<E>> {
        Ok(Self {
            lower: traversal.copy_integer(&self.lower)?,
            upper: traversal.copy_integer(&self.upper)?,
        })
    }

    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn equal_with_traversal<E>(
        &self,
        other: &Self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<bool, crate::OperationError<E>> {
        Ok(self
            .lower
            .compare_with_traversal(&other.lower, traversal)?
            .is_eq()
            && self
                .upper
                .compare_with_traversal(&other.upper, traversal)?
                .is_eq())
    }
}

impl IntegerInterval {
    /// Construct `[lower, upper]`, refusing an empty interval.
    pub(crate) fn new(lower: Integer, upper: Integer) -> Result<Self, EmptyInterval> {
        if lower > upper {
            return Err(EmptyInterval);
        }
        Ok(Self { lower, upper })
    }

    /// Construct an interval, checking endpoint sizes and ordering with cancellation.
    pub fn construct(
        lower: Integer,
        upper: Integer,
        bounds: &crate::Bounds,
    ) -> Result<Self, crate::Stop> {
        crate::value_traversal::scalar(bounds, |context| {
            crate::operation_result::split((|| {
                bounds.check(
                    crate::LimitKind::IntegerBits,
                    lower.magnitude_bits().max(upper.magnitude_bits()),
                )?;
                if lower.compare_with_traversal(&upper, context)?.is_gt() {
                    return Err(
                        crate::Stop::Semantic(crate::SemanticStop::EmptyIntegerInterval).into(),
                    );
                }
                Ok(Self { lower, upper })
            })())
        })
    }

    /// Retain the ordered endpoints certified by the native interval constructor.
    pub(crate) fn from_native_interval(
        interval: crate::native_integer::NativeIntegerInterval,
    ) -> Self {
        Self {
            lower: Integer::from(interval.lower()),
            upper: Integer::from(interval.upper()),
        }
    }

    /// The smallest interval containing both `a` and `b`, in either order.
    pub(crate) fn spanning(a: Integer, b: Integer) -> Self {
        if a <= b {
            Self { lower: a, upper: b }
        } else {
            Self { lower: b, upper: a }
        }
    }

    /// The two's-complement signed domain of `width` bits,
    /// `[-(2^(width-1)), 2^(width-1) - 1]`.
    pub(crate) fn signed_twos_complement(width: NonZeroU32) -> Self {
        let magnitude = Integer::power_of_two(width.get() - 1);
        Self {
            lower: magnitude.neg(),
            upper: magnitude.sub(&Integer::one()),
        }
    }

    /// Inclusive lower bound.
    pub fn lower(&self) -> &Integer {
        &self.lower
    }

    /// Inclusive upper bound.
    pub fn upper(&self) -> &Integer {
        &self.upper
    }

    /// Whether `value` is a member.
    #[implements("FR-418-AC-2", "FR-418-AC-7")]
    pub(crate) fn contains(&self, value: &Integer) -> bool {
        crate::value_traversal::permitting(|traversal| {
            self.contains_with_traversal(value, traversal)
        })
    }

    #[implements("FR-418-AC-2", "FR-418-AC-7")]
    pub(crate) fn contains_with_traversal<E>(
        &self,
        value: &Integer,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<bool, crate::OperationError<E>> {
        Ok(self.lower.compare_with_traversal(value, traversal)?.is_le()
            && value
                .compare_with_traversal(&self.upper, traversal)?
                .is_le())
    }

    /// Admit `value` into this domain without narrowing or saturation.
    #[implements("FR-418-AC-2", "FR-418-AC-7", "FR-418-AC-9")]
    pub(crate) fn admit(&self, value: Integer) -> Result<BoundedInteger, OutOfDomain> {
        crate::value_traversal::permitting(|traversal| self.admit_with_traversal(value, traversal))
    }

    #[implements("FR-418-AC-2", "FR-418-AC-7", "FR-418-AC-9")]
    fn admit_with_traversal<E>(
        &self,
        value: Integer,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Result<BoundedInteger, OutOfDomain>, crate::OperationError<E>> {
        if self.contains_with_traversal(&value, traversal)? {
            Ok(Ok(BoundedInteger {
                value,
                domain: self.copy_with_traversal(traversal)?,
            }))
        } else {
            Ok(Err(OutOfDomain))
        }
    }
}

/// A value is outside its declared domain. The value is not retained.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("integer outside declared domain")]
pub struct OutOfDomain;

/// An integer admitted into an explicit inclusive domain.
#[cfg_attr(any(test, kani), derive(Clone))]
#[derive(Debug, Eq, PartialEq)]
pub struct BoundedInteger {
    value: Integer,
    domain: IntegerInterval,
}

impl BoundedInteger {
    /// The admitted mathematical value.
    pub fn value(&self) -> &Integer {
        &self.value
    }

    /// The domain that admitted it.
    pub fn domain(&self) -> &IntegerInterval {
        &self.domain
    }
}

/// The domain of an integer consumer.
#[cfg_attr(any(test, kani), derive(Clone))]
#[derive(Debug, Eq, PartialEq)]
pub enum IntegerDomain {
    /// Unbounded mathematical integers; evaluation has no overflow.
    Mathematical,
    /// A finite consumer that must prove membership of every exposed result.
    Bounded(IntegerInterval),
}

impl IntegerDomain {
    /// Whether `value` belongs to this domain.
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub(crate) fn contains(&self, value: &Integer) -> bool {
        crate::value_traversal::permitting(|traversal| {
            self.contains_with_traversal(value, traversal)
        })
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub(crate) fn contains_with_traversal<E>(
        &self,
        value: &Integer,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<bool, crate::OperationError<E>> {
        match self {
            Self::Mathematical => Ok(true),
            Self::Bounded(interval) => interval.contains_with_traversal(value, traversal),
        }
    }
}

impl Integer {
    /// Wrap an arbitrary-precision integer (IEEE exact conversions).
    pub(crate) fn from_big(value: BigInt) -> Self {
        Self::from_big_normalized(value)
    }

    /// The arbitrary-precision integer (IEEE exact conversions).
    ///
    /// For an inline value or a large value held as limbs (a copy, or the result
    /// of a parse, sum, product, quotient or divisor), the first access
    /// initializes and retains an immutable `BigInt` image. That may allocate.
    /// A large value built by [`from_big`](Self::from_big) already retains its
    /// `BigInt`. Later borrows return the same object for the lifetime of
    /// `self`.
    pub(crate) fn as_big(&self) -> &BigInt {
        match &self.0 {
            IntegerRepr::Small64 { value, cache } => {
                cache.get_or_init(|| alloc::boxed::Box::new(BigInt::from(*value)))
            }
            IntegerRepr::Small128 { value, cache } => {
                cache.get_or_init(|| alloc::boxed::Box::new(BigInt::from(*value)))
            }
            IntegerRepr::LargeDigits {
                sign, limbs, cache, ..
            } => cache.get_or_init(|| alloc::boxed::Box::new(BigInt::new(*sign, limbs.clone()))),
        }
    }
}

impl PartialEq for IntegerInterval {
    #[implements("FR-418-AC-1")]
    fn eq(&self, other: &Self) -> bool {
        self.lower == other.lower && self.upper == other.upper
    }
}

impl core::hash::Hash for IntegerInterval {
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        core::hash::Hash::hash(&self.lower, state);
        core::hash::Hash::hash(&self.upper, state);
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::ToString;
    use core::str::FromStr;

    use ix_trace_rs::trace;

    use super::*;

    #[test]
    fn public_i128_conversion_preserves_inline_extremes_and_rejects_large_values() {
        let min = Integer::from(i128::MIN);
        let mut min_result = None;
        let min_allocation = allocation_counter::measure(|| {
            min_result = min.to_i128();
        });
        assert_eq!(min_result, Some(i128::MIN));
        assert_eq!(min_allocation.count_total, 0);
        assert_eq!(min_allocation.bytes_total, 0);
        assert_eq!(Integer::from(i128::MAX).to_i128(), Some(i128::MAX));
        assert_eq!(Integer::from(-7_i64).to_i128(), Some(-7));
        let large: Integer = "170141183460469231731687303715884105728".parse().unwrap();
        assert!(matches!(
            &large.0,
            IntegerRepr::LargeDigits { cache, .. } if cache.get().is_none()
        ));
        let mut large_result = Some(i128::MIN);
        let large_allocation = allocation_counter::measure(|| {
            large_result = large.to_i128();
        });
        assert_eq!(large_result, None);
        assert_eq!(large_allocation.count_total, 0);
        assert_eq!(large_allocation.bytes_total, 0);
        assert!(matches!(
            &large.0,
            IntegerRepr::LargeDigits { cache, .. } if cache.get().is_none()
        ));
    }

    #[test]
    #[trace("FR-418-AC-37")]
    fn checked_u64_difference_is_allocation_free_and_sign_correct() {
        assert_eq!(
            Integer::from(9_i64).difference_u64(&Integer::from(4_i64)),
            Some(5)
        );
        assert_eq!(
            Integer::from(4_i64).difference_u64(&Integer::from(9_i64)),
            None
        );
        assert_eq!(
            Integer::from(0_i64).difference_u64(&Integer::from(-1_i64)),
            Some(1)
        );
        assert_eq!(
            Integer::from(-1_i64).difference_u64(&Integer::from(0_i64)),
            None
        );

        let high: Integer = "340282366920938463463374607431768211466".parse().unwrap();
        let low: Integer = "340282366920938463463374607431768211456".parse().unwrap();
        assert_eq!(high.difference_u64(&low), Some(10));
        assert_eq!(low.difference_u64(&high), None);

        let negative_high: Integer = "-340282366920938463463374607431768211456".parse().unwrap();
        let negative_low: Integer = "-340282366920938463463374607431768211466".parse().unwrap();
        assert_eq!(negative_high.difference_u64(&negative_low), Some(10));
        assert_eq!(negative_low.difference_u64(&negative_high), None);

        let too_wide: Integer = "18446744073709551616".parse().unwrap();
        assert_eq!(too_wide.difference_u64(&Integer::zero()), None);
    }

    #[test]
    #[trace("FR-418-AC-37")]
    fn checked_u64_difference_borrows_across_limbs_without_allocating() {
        let unsigned_span = i128::from(u64::MAX);
        let wide: BigInt = BigInt::from(1_u8) << 224_u32;
        let below_wide = &wide - 1_u8;
        let wide_exact_fit = &wide - u64::MAX;
        let wide_overflow = &wide - (BigInt::from(u64::MAX) + 1_u8);

        for (upper, lower, expected) in [
            (Integer::from(9_i64), Integer::from(4_i64), Some(5)),
            (
                Integer::from(i128::MAX),
                Integer::from(i128::MAX - unsigned_span),
                Some(u64::MAX),
            ),
            (
                Integer::from(i128::MIN + unsigned_span + 1),
                Integer::from(i128::MIN),
                None,
            ),
            (Integer::from(i128::MAX), Integer::from(i128::MIN), None),
            (
                Integer::from_big(BigInt::from(i128::MAX) + 1_u8),
                Integer::from(i128::MAX),
                Some(1),
            ),
            (
                Integer::from(i128::MIN),
                Integer::from_big(BigInt::from(i128::MIN) - 1_u8),
                Some(1),
            ),
            (
                Integer::from_big(wide.clone()),
                Integer::from_big(wide.clone()),
                Some(0),
            ),
            (
                Integer::from_big(wide.clone()),
                Integer::from_big(below_wide.clone()),
                Some(1),
            ),
            (
                Integer::from_big(wide.clone()),
                Integer::from_big(wide_exact_fit.clone()),
                Some(u64::MAX),
            ),
            (
                Integer::from_big(wide.clone()),
                Integer::from_big(wide_overflow),
                None,
            ),
            (
                Integer::from_big(-wide_exact_fit),
                Integer::from_big(-&wide),
                Some(u64::MAX),
            ),
            (
                Integer::from_big(-below_wide),
                Integer::from_big(-&wide),
                Some(1),
            ),
            (
                Integer::from_big(wide.clone()),
                Integer::from_big(-wide),
                None,
            ),
        ] {
            let original_upper = upper.clone();
            let original_lower = lower.clone();
            let mut actual = None;
            let allocation = allocation_counter::measure(|| {
                actual = upper.difference_u64(&lower);
            });
            assert_eq!(actual, expected);
            assert_eq!(allocation.count_total, 0);
            assert_eq!(allocation.bytes_total, 0);
            for value in [&upper, &lower] {
                let cache = match &value.0 {
                    IntegerRepr::Small64 { cache, .. }
                    | IntegerRepr::Small128 { cache, .. }
                    | IntegerRepr::LargeDigits { cache, .. } => cache,
                };
                assert!(cache.get().is_none());
            }
            assert_eq!(upper, original_upper);
            assert_eq!(lower, original_lower);
        }
    }

    fn assert_small128(value: &Integer) {
        assert!(matches!(&value.0, IntegerRepr::Small128 { .. }));
    }

    /// A heap-backed value, whichever of the two outside-`i128` forms holds it.
    fn assert_large(value: &Integer) {
        assert!(matches!(&value.0, IntegerRepr::LargeDigits { .. }));
    }

    fn assert_empty_inline_cache(value: &Integer) {
        match &value.0 {
            IntegerRepr::Small64 { cache, .. } | IntegerRepr::Small128 { cache, .. } => {
                assert!(cache.get().is_none());
            }
            IntegerRepr::LargeDigits { .. } => {
                panic!("expected an inline value")
            }
        }
    }

    #[test]
    #[trace("FR-371-AC-7")]
    fn genuine_large_construction_and_results_stay_outside_i128() {
        let above = BigInt::from(i128::MAX) + 1_u8;
        let below = BigInt::from(i128::MIN) - 1_u8;
        let huge = BigInt::from(1_u8) << 200_u32;
        for expected in [above, below, huge.clone(), -huge] {
            for actual in [
                Integer::from_big(expected.clone()),
                Integer::from_str(&expected.to_string()).unwrap(),
            ] {
                assert_large(&actual);
                assert!(i128::try_from(actual.as_big()).is_err());
                assert_eq!(actual.as_big(), &expected);
                let cloned = actual.clone();
                assert!(
                    matches!(&cloned.0, IntegerRepr::LargeDigits { cache, .. } if cache.get().is_none())
                );
                assert_eq!(cloned.as_big(), &expected);
            }
        }
        let min = Integer::from(i128::MIN);
        let max = Integer::from(i128::MAX);
        for (actual, expected) in [
            (
                max.add(&Integer::one()),
                "170141183460469231731687303715884105728",
            ),
            (
                min.sub(&Integer::one()),
                "-170141183460469231731687303715884105729",
            ),
            (min.neg(), "170141183460469231731687303715884105728"),
            (
                min.mul(&Integer::from(-1_i64)),
                "170141183460469231731687303715884105728",
            ),
        ] {
            assert_large(&actual);
            assert!(i128::try_from(actual.as_big()).is_err());
            assert_eq!(actual.to_string(), expected);
        }
        let large = Integer::from_big(BigInt::from(1_u8) << 200_u32);
        let fitting = large.add(&Integer::from(42_i64)).sub(&large);
        assert_small128(&fitting);
        assert_eq!(fitting.as_big(), &BigInt::from(42_i64));
    }

    #[test]
    #[trace("FR-384-AC-1", "FR-384-AC-4", "FR-371-AC-2")]
    fn native_interval_egress_preserves_exact_endpoints_and_stable_borrows() {
        let mut endpoints = std::vec![
            i128::MIN,
            i128::MIN + 1,
            i64::MIN.into(),
            -1,
            0,
            1,
            i64::MAX.into(),
            i128::MAX - 1,
            i128::MAX,
        ];
        let mut state = 0x7053_8400_0000_0001_u128;
        for _ in 0..64 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            endpoints.push(i128::from_le_bytes(state.to_le_bytes()));
        }
        for &lower in &endpoints {
            for &upper in &endpoints {
                let Ok(native) = crate::NativeIntegerInterval::new(lower, upper) else {
                    continue;
                };
                let actual = IntegerInterval::from_native_interval(native);
                assert_eq!(actual.lower().native(), Some(lower));
                assert_eq!(actual.upper().native(), Some(upper));
                for (value, expected) in [(actual.lower(), lower), (actual.upper(), upper)] {
                    assert_small128(value);
                    assert_empty_inline_cache(value);
                    let borrowed = value.as_big();
                    assert_eq!(borrowed, &BigInt::from(expected));
                    assert!(core::ptr::eq(borrowed, value.as_big()));
                    let cloned = value.clone();
                    assert_empty_inline_cache(&cloned);
                    assert_eq!(cloned.as_big(), borrowed);
                }
                assert_eq!(
                    actual,
                    IntegerInterval::spanning(Integer::from(lower), Integer::from(upper))
                );
            }
        }
    }

    #[test]
    #[trace("FR-371-AC-2", "FR-371-AC-7")]
    fn mixed_comparisons_preserve_empty_inline_caches_and_later_borrows() {
        let positive = Integer::from_big(BigInt::from(1_u8) << 200_u32);
        let negative = positive.neg();
        for inline in [
            Integer::from(i64::MIN),
            Integer::from(i64::MAX),
            Integer::from(i128::MIN),
            Integer::from(i128::MAX),
        ] {
            assert_empty_inline_cache(&inline);
            assert!(negative < inline);
            assert!(inline < positive);
            assert_ne!(inline, negative);
            assert_ne!(positive, inline);
            assert_empty_inline_cache(&inline);
            let borrowed = inline.as_big();
            let expected = borrowed.clone();
            assert!(negative < inline);
            assert!(inline < positive);
            assert_eq!(borrowed, &expected);
            assert!(core::ptr::eq(borrowed, inline.as_big()));
            let cloned = inline.clone();
            assert_empty_inline_cache(&cloned);
            assert_eq!(cloned.as_big(), borrowed);
        }
    }

    #[test]
    #[trace("FR-371-AC-7")]
    fn constructor_routes_preserve_the_selected_storage_class() {
        for value in [i64::MIN, -1, 0, 1, i64::MAX] {
            let integer = Integer::from(value);
            assert!(
                matches!(&integer.0, IntegerRepr::Small64 { value: stored, .. } if *stored == value)
            );
            assert_empty_inline_cache(&integer);
            assert_eq!(integer.as_big(), &BigInt::from(value));
        }
        for value in [
            i128::MIN,
            i128::from(i64::MIN) - 1,
            -1,
            0,
            1,
            i128::from(i64::MAX) + 1,
            i128::MAX,
        ] {
            for integer in [
                Integer::from(value),
                Integer::from_big(BigInt::from(value)),
                Integer::from_str(&value.to_string()).unwrap(),
            ] {
                assert_small128(&integer);
                assert_empty_inline_cache(&integer);
                assert_eq!(integer.as_big(), &BigInt::from(value));
            }
        }
        for value in [0_u64, 1, u64::MAX] {
            let integer = Integer::from(value);
            assert_small128(&integer);
            assert_empty_inline_cache(&integer);
            assert_eq!(integer.as_big(), &BigInt::from(value));
        }
        for value in [0_usize, 1, usize::MAX] {
            let integer = Integer::from(value);
            // The existing platform-sized conversion preserves non-fitting
            // continuation rather than assuming a pointer width.
            if i128::try_from(value).is_ok() {
                assert_small128(&integer);
                assert_empty_inline_cache(&integer);
            } else {
                assert_large(&integer);
            }
            assert_eq!(integer.as_big(), &BigInt::from(value));
        }
        for (integer, expected) in [
            (Integer::zero(), 0),
            (Integer::one(), 1),
            (Integer::default(), 0),
        ] {
            assert!(matches!(&integer.0, IntegerRepr::Small64 { value, .. } if *value == expected));
            assert_empty_inline_cache(&integer);
        }
        for value in [
            BigInt::from(1_u8) << 200_u32,
            -(BigInt::from(1_u8) << 200_u32),
        ] {
            for integer in [
                Integer::from_big(value.clone()),
                Integer::from_str(&value.to_string()).unwrap(),
            ] {
                assert_large(&integer);
                assert_eq!(integer.as_big(), &value);
                let cloned = integer.clone();
                assert!(
                    matches!(&cloned.0, IntegerRepr::LargeDigits { cache, .. } if cache.get().is_none())
                );
                assert_eq!(cloned.as_big(), &value);
            }
        }
    }

    #[test]
    #[trace("FR-371-AC-7")]
    fn storage_pair_transitions_keep_fitting_results_wide() {
        for left in [i64::MIN, -1, 0, 1, i64::MAX] {
            for right in [i64::MIN, -1, 0, 1, i64::MAX] {
                for a in [Integer::from(left), Integer::from(i128::from(left))] {
                    for b in [Integer::from(right), Integer::from(i128::from(right))] {
                        for (actual, expected) in [
                            (a.add(&b), BigInt::from(left) + BigInt::from(right)),
                            (a.sub(&b), BigInt::from(left) - BigInt::from(right)),
                            (a.mul(&b), BigInt::from(left) * BigInt::from(right)),
                            (a.neg(), -BigInt::from(left)),
                        ] {
                            assert_small128(&actual);
                            assert_empty_inline_cache(&actual);
                            assert_eq!(actual.as_big(), &expected);
                        }
                    }
                }
            }
        }
        for outside in [i128::from(i64::MIN) - 1, i128::from(i64::MAX) + 1] {
            let wide = Integer::from(outside);
            let narrow = Integer::from(1_i64);
            for actual in [
                wide.add(&narrow),
                narrow.add(&wide),
                wide.sub(&narrow),
                narrow.sub(&wide),
                wide.mul(&narrow),
                narrow.mul(&wide),
                wide.neg(),
            ] {
                assert_small128(&actual);
            }
        }
        let zero = Integer::zero().add(&Integer::zero());
        assert_small128(&zero);
        assert_small128(&zero.add(&Integer::one()));
        assert_eq!(zero.add(&Integer::one()), Integer::one());
        let min = Integer::from(i128::MIN);
        let max = Integer::from(i128::MAX);
        for (actual, expected) in [
            (
                max.add(&Integer::one()),
                "170141183460469231731687303715884105728",
            ),
            (
                min.sub(&Integer::one()),
                "-170141183460469231731687303715884105729",
            ),
            (min.neg(), "170141183460469231731687303715884105728"),
            (
                min.mul(&Integer::from(-1_i64)),
                "170141183460469231731687303715884105728",
            ),
        ] {
            assert_large(&actual);
            assert_eq!(actual.to_string(), expected);
        }
        let large = Integer::from_big(BigInt::from(1_u8) << 200_u32);
        let cancellation = large.add(&Integer::from(42_i64)).sub(&large);
        assert_small128(&cancellation);
        assert_eq!(cancellation, Integer::from(42_i64));
        let zero = large.sub(&large);
        assert_small128(&zero);
        assert!(zero.is_zero());
    }

    #[test]
    #[trace("FR-371-AC-2", "FR-371-AC-5", "FR-371-AC-7")]
    fn both_inline_classes_retain_borrows_and_reset_only_clone_caches() {
        for original in [Integer::from(42_i64), Integer::from(42_i128)] {
            assert_empty_inline_cache(&original);
            let start = std::sync::Barrier::new(4);
            std::thread::scope(|scope| {
                let workers = (0..4)
                    .map(|_| {
                        let original = &original;
                        let start = &start;
                        scope.spawn(move || {
                            start.wait();
                            let borrowed = original.as_big();
                            assert_eq!(borrowed, &BigInt::from(42_i64));
                            borrowed as *const BigInt as usize
                        })
                    })
                    .collect::<alloc::vec::Vec<_>>();
                let addresses = workers
                    .into_iter()
                    .map(|worker| worker.join().unwrap())
                    .collect::<alloc::vec::Vec<_>>();
                assert!(addresses.iter().all(|address| *address == addresses[0]));
            });
            let borrowed = original.as_big();
            let mut cloned = None;
            let allocations = allocation_counter::measure(|| {
                cloned = Some(original.clone());
            });
            assert_eq!(allocations.count_total, 0);
            assert_eq!(allocations.bytes_total, 0);
            let cloned = cloned.unwrap();
            assert_eq!(
                core::mem::discriminant(&cloned.0),
                core::mem::discriminant(&original.0)
            );
            assert_empty_inline_cache(&cloned);
            assert_eq!(cloned.as_big(), borrowed);
            drop(cloned);
            assert_eq!(borrowed, &BigInt::from(42_i64));
            assert!(core::ptr::eq(borrowed, original.as_big()));
        }
    }

    /// Trace: FR-374-AC-5
    #[test]
    #[should_panic(expected = "canonical divisor must be nonzero")]
    fn canonical_nonzero_premise_rejects_zero_with_its_own_message() {
        NonZeroInteger::from_proven_nonzero(&Integer::zero());
    }

    /// Trace: FR-360-AC-1
    #[test]
    fn minimum_i64_absolute_value_is_positive_two_to_the_63rd() {
        let input = Integer::from(i64::MIN);
        let magnitude = input.abs();
        assert_eq!(magnitude, Integer::from_str("9223372036854775808").unwrap());
        assert!(!magnitude.is_negative());
        assert_ne!(magnitude, input);
        assert!(input.is_negative());
    }

    /// `IntegerInterval::admit` accepts a value inside the declared
    /// domain, and `BoundedInteger` reports back the exact value and domain
    /// that admitted it.
    #[test]
    fn bounded_integer_admits_within_domain() {
        let domain = IntegerInterval::new(Integer::zero(), Integer::from(10_u64)).unwrap();
        let admitted = domain.admit(Integer::from(7_u64)).unwrap();
        assert_eq!(admitted.value(), &Integer::from(7_u64));
        assert_eq!(admitted.domain(), &domain);
    }

    /// a value outside the declared domain is refused with
    /// `OutOfDomain`, never silently narrowed or saturated.
    #[test]
    fn bounded_integer_refuses_outside_domain() {
        let domain = IntegerInterval::new(Integer::zero(), Integer::from(10_u64)).unwrap();
        assert_eq!(domain.admit(Integer::from(11_u64)), Err(OutOfDomain));
    }

    /// parsing round-trips through `Display` for a canonical
    /// decimal integer literal, negative sign included.
    #[test]
    fn integer_parse_display_round_trips() {
        let parsed = Integer::from_str("-42").unwrap();
        assert_eq!(parsed.to_string(), "-42");
    }

    /// Trace: FR-371-AC-1, FR-371-AC-4
    #[test]
    fn native_arithmetic_stays_inline_and_overflow_refines_exactly() {
        let zero = Integer::zero();
        let min = Integer::from(i128::MIN);
        let max = Integer::from(i128::MAX);
        assert_eq!(zero.add(&Integer::one()), Integer::one());
        assert_eq!(
            max.add(&Integer::one()).to_string(),
            "170141183460469231731687303715884105728"
        );
        assert_eq!(
            min.sub(&Integer::one()).to_string(),
            "-170141183460469231731687303715884105729"
        );
        assert_eq!(
            min.neg().to_string(),
            "170141183460469231731687303715884105728"
        );
        assert_eq!(
            Integer::from(i64::MIN)
                .mul(&Integer::from(i64::MIN))
                .to_string(),
            "85070591730234615865843651857942052864"
        );
        assert_eq!(min.magnitude_bits(), 128);
        assert_eq!(
            min.magnitude_limbs().collect::<alloc::vec::Vec<_>>(),
            [0, 0, 0, 0x8000_0000]
        );
        assert!(matches!(&zero.0, IntegerRepr::Small64 { value: 0, .. }));
        assert!(matches!(
            &zero.add(&Integer::one()).0,
            IntegerRepr::Small128 { value: 1, .. }
        ));
    }

    /// Trace: FR-371-AC-2, FR-371-AC-5
    #[test]
    fn cache_is_invisible_to_traits_clones_and_concurrent_borrows() {
        fn assert_send_sync<T: Send + Sync>() {}
        fn assert_unwind_safe<T: core::panic::UnwindSafe + core::panic::RefUnwindSafe>() {}
        assert_send_sync::<Integer>();

        let value = Integer::from(42_i128);
        let parsed = Integer::from_str("42").unwrap();
        let from_big = Integer::from_big(BigInt::from(42));
        let arithmetic = Integer::from(40_i128).add(&Integer::from(2_i128));
        let narrow = Integer::from(42_i64);
        assert_eq!(value, narrow);
        assert_eq!(value, parsed);
        assert_eq!(value, from_big);
        assert_eq!(value, arithmetic);
        assert_eq!(
            value.cmp(&Integer::from(43_i128)),
            core::cmp::Ordering::Less
        );
        assert_eq!(value.to_string(), "42");
        assert_eq!(alloc::format!("{value:?}"), "Integer(42)");

        let retained = value.as_big();
        assert_eq!(retained, &BigInt::from(42));
        assert!(core::ptr::eq(retained, value.as_big()));
        let clone = value.clone();
        assert!(matches!(&clone.0, IntegerRepr::Small128 { cache, .. } if cache.get().is_none()));

        std::thread::scope(|scope| {
            let first = scope.spawn(|| value.as_big() as *const BigInt as usize);
            let second = scope.spawn(|| value.as_big() as *const BigInt as usize);
            assert_eq!(first.join().unwrap(), retained as *const BigInt as usize);
            assert_eq!(second.join().unwrap(), retained as *const BigInt as usize);
        });

        let mut left = std::collections::hash_map::DefaultHasher::new();
        let mut right = std::collections::hash_map::DefaultHasher::new();
        value.hash(&mut left);
        arithmetic.hash(&mut right);
        assert_eq!(left.finish(), right.finish());
    }

    /// Trace: FR-371-AC-5
    #[test]
    fn once_box_race_retains_one_candidate_and_releases_losers() {
        const CANDIDATES: usize = 8;
        let cache = once_cell::race::OnceBox::<BigInt>::new();
        let barrier = std::sync::Barrier::new(CANDIDATES);
        let initialized = std::sync::atomic::AtomicUsize::new(0);

        std::thread::scope(|scope| {
            let readers = (0..CANDIDATES)
                .map(|_| {
                    let barrier = &barrier;
                    let cache = &cache;
                    let initialized = &initialized;
                    scope.spawn(move || {
                        let mut address = 0;
                        let allocations = allocation_counter::measure(|| {
                            address = cache.get_or_init(|| {
                                initialized.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                                barrier.wait();
                                alloc::boxed::Box::new(BigInt::from(1_234_567_i128))
                            }) as *const BigInt as usize;
                        });
                        (address, allocations)
                    })
                })
                .collect::<alloc::vec::Vec<_>>();
            let observations = readers
                .into_iter()
                .map(|reader| reader.join().unwrap())
                .collect::<alloc::vec::Vec<_>>();

            assert_eq!(
                initialized.load(core::sync::atomic::Ordering::Relaxed),
                CANDIDATES
            );
            let retained_address = observations[0].0;
            assert!(observations
                .iter()
                .all(|(address, _)| *address == retained_address));

            let workers_with_retained_allocations = observations
                .iter()
                .filter(|(_, allocation)| allocation.count_current > 0)
                .count();
            assert_eq!(workers_with_retained_allocations, 1);
            let total_allocations = observations
                .iter()
                .map(|(_, allocation)| allocation.count_total)
                .sum::<u64>();
            let retained_allocations = observations
                .iter()
                .map(|(_, allocation)| allocation.count_current.max(0) as u64)
                .sum::<u64>();
            assert!(total_allocations > retained_allocations);
        });

        assert_eq!(cache.get(), Some(&BigInt::from(1_234_567_i128)));
    }

    /// Trace: FR-371-AC-4
    #[test]
    #[trace("FR-371-AC-7")]
    fn magnitude_limb_stream_does_not_materialize_small_cache() {
        let values = [
            Integer::zero(),
            Integer::from(-1_i128),
            Integer::from(1_i128 << 32),
            Integer::from(i128::MIN),
            Integer::from(i128::MAX),
            Integer::from(i64::MIN),
            Integer::from(1_i64 << 32),
            Integer::from(0_i128),
        ];
        let expected = [
            [0, 0, 0, 0],
            [1, 0, 0, 0],
            [0, 1, 0, 0],
            [0, 0, 0, 0x8000_0000],
            [u32::MAX, u32::MAX, u32::MAX, 0x7fff_ffff],
            [0, 0x8000_0000, 0, 0],
            [0, 1, 0, 0],
            [0, 0, 0, 0],
        ];
        let expected_lengths = [0, 1, 2, 4, 4, 2, 2, 0];
        let mut observed = [[0_u32; 4]; 8];
        let mut lengths = [0_usize; 8];
        let allocations = allocation_counter::measure(|| {
            for (index, value) in values.iter().enumerate() {
                for limb in value.magnitude_limbs() {
                    observed[index][lengths[index]] = limb;
                    lengths[index] += 1;
                }
            }
        });
        assert_eq!(allocations.bytes_total, 0);
        assert_eq!(allocations.count_total, 0);
        assert_eq!(lengths, expected_lengths);
        assert_eq!(observed, expected);
        assert!(values.iter().all(|value| matches!(
            &value.0,
            IntegerRepr::Small64 { cache, .. } | IntegerRepr::Small128 { cache, .. }
                if cache.get().is_none()
        )));
    }

    /// Trace: FR-390-AC-1, FR-390-AC-2, FR-390-AC-3, FR-390-AC-5
    #[test]
    #[trace("FR-390-AC-1", "FR-390-AC-2", "FR-390-AC-3", "FR-390-AC-5")]
    fn fallible_integer_copy_and_decimal_public_controls() {
        const POSITIVE: &str = "12345678901234567890123456789012345678901234567890123456789012345678901234567890123456789012345678901234567890";
        const NEGATIVE: &str = "-98765432109876543210987654321098765432109876543210987654321098765432109876543210987654321098765432109876543210";
        for spelling in ["0", "1", "-1", POSITIVE, NEGATIVE] {
            let source = Integer::from_str(spelling).unwrap();
            let copied = source.try_clone().unwrap();
            assert_eq!(copied, source);
            assert_eq!(
                copied.try_to_decimal_string(spelling.len()).unwrap(),
                spelling
            );
            assert_eq!(copied.try_clone().unwrap(), source);
            drop(copied);
            assert_eq!(source.to_string(), spelling);
            assert_eq!(
                source.try_to_decimal_string(spelling.len()).unwrap(),
                spelling
            );
            assert_eq!(source.to_string(), spelling);
            assert_eq!(
                source.try_to_decimal_string(spelling.len() - 1),
                Err(IntegerDecimalError::ByteLimit {
                    required: spelling.len(),
                    limit: spelling.len() - 1,
                })
            );
        }
        let small = Integer::from(77_i64);
        assert_eq!(
            small.try_clone().unwrap().add(&Integer::one()),
            Integer::from(78_i64)
        );
        assert_eq!(small, Integer::from(77_i64));
    }

    #[test]
    #[trace("FR-418-AC-9", "FR-418-AC-39")]
    fn canonical_decimal_writer_appends_and_preserves_output_on_refusal() {
        let limits = |text_input_bytes| crate::ValueLimits {
            integer_bits: 128,
            decimal_digits: 80,
            scale_expansion: 80,
            text_input_bytes,
            text_scalars: 0,
            normalized_scalars: 80,
            unit_edges: 16,
            value_occurrences: 16,
        };
        let value = Integer::from_str("-12345678901234567890").unwrap();
        let bounds = crate::Bounds::new(limits(21), crate::Cancel::new());
        let mut output = b"prefix:".to_vec();
        value
            .write_canonical_decimal(&mut output, &bounds)
            .unwrap();
        assert_eq!(output, b"prefix:-12345678901234567890");

        let tight_text = crate::Bounds::new(limits(20), crate::Cancel::new());
        let mut unchanged = b"prefix:".to_vec();
        assert!(matches!(
            value.write_canonical_decimal(&mut unchanged, &tight_text),
            Err(crate::Stop::ValueLimit {
                limit: crate::LimitKind::TextInputBytes,
                ..
            })
        ));
        assert_eq!(unchanged, b"prefix:");

        let tight_integer = crate::Bounds::new(
            crate::ValueLimits {
                integer_bits: 6,
                ..limits(32)
            },
            crate::Cancel::new(),
        );
        assert!(matches!(
            value.write_canonical_decimal(&mut unchanged, &tight_integer),
            Err(crate::Stop::ValueLimit {
                limit: crate::LimitKind::IntegerBits,
                ..
            })
        ));
        assert_eq!(unchanged, b"prefix:");
    }

    #[test]
    #[trace("FR-390-AC-8", "FR-418-AC-39")]
    fn decimal_writer_allocation_refusal_preserves_existing_output() {
        let mut output = b"prefix:".to_vec();
        assert_eq!(
            append_decimal_output(&mut output, b"-123", |_, _| Err(())),
            Err(crate::Stop::Physical(crate::PhysicalStop::Allocation {
                requested_bytes: 11,
            }))
        );
        assert_eq!(output, b"prefix:");
    }

    /// Trace: FR-390-AC-3, FR-390-AC-4
    #[test]
    #[trace("FR-390-AC-3", "FR-390-AC-4")]
    fn checked_integer_copy_size_and_output_length_overflow() {
        assert_eq!(reservation_bytes::<u32>(0, usize::MAX / 4), usize::MAX - 3);
        assert_eq!(reservation_bytes::<u32>(0, usize::MAX / 4 + 1), usize::MAX);
        assert_eq!(reservation_bytes::<u32>(usize::MAX, 1), usize::MAX);
        for limit in [7, usize::MAX] {
            assert_eq!(
                decimal_length(usize::MAX, 9, true, limit),
                Err(IntegerDecimalError::OutputSizeOverflow)
            );
        }
        assert_eq!(
            decimal_length(2, 3, true, 12),
            Err(IntegerDecimalError::ByteLimit {
                required: 13,
                limit: 12
            })
        );
    }
}
