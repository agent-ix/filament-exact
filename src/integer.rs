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

/// Storage for an owned integer copy could not be reserved.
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

/// Admission of decimal conversion work and storage before either is performed.
///
/// Reservations count the full capacity of every requested block, including
/// conversion scratch and the returned string. Nothing is credited when a block
/// is released. Work counts one unit per binary limb visited, radix chunk
/// multiply-add or append, and output digit, plus one setup unit. Implementations can poll their
/// cancellation handle at these admission points and retain the precise cause
/// of a denial. The enclosing consumer admits the source's scalar bit size.
pub(crate) trait IntegerDecimalBudget: crate::Reservation {}

/// A budgeted decimal conversion was denied by its caller or by the decimal
/// output's byte bound or allocator.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum IntegerDecimalBudgetError {
    /// Caller admission denied work or storage; the budget retains its cause.
    #[error("integer decimal budget denied")]
    Denied,
    /// A byte, output-size or actual allocator refusal.
    #[error(transparent)]
    Decimal(#[from] IntegerDecimalError),
}

trait DecimalControl {
    type Error: From<IntegerDecimalError>;

    fn poll(&mut self) -> Result<(), Self::Error>;
    fn reserve(&mut self, additional: usize, capacity: usize) -> Result<(), Self::Error>;

    fn chunk_growth_completed(&mut self) {}

    fn initialize_integer(&mut self, _previous: usize, _limbs: usize) -> Result<(), Self::Error> {
        Ok(())
    }

    fn initialize_payload(
        &mut self,
        _retention: crate::ValueRetention,
        _bytes: usize,
    ) -> Result<(), Self::Error> {
        Ok(())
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
    live_chunks: Option<crate::StorageLease>,
    incoming_chunks: Option<crate::StorageLease>,
}
struct DecimalTraversalError<E>(crate::OperationError<E>);
impl<E> From<IntegerDecimalError> for DecimalTraversalError<E> {
    #[implements("FR-418-AC-4", "FR-418-AC-9")]
    fn from(error: IntegerDecimalError) -> Self {
        Self(match error {
            IntegerDecimalError::Allocation { requested } => {
                if core::alloc::Layout::array::<u8>(requested).is_err() {
                    crate::IdentityCopyError::Capacity { requested }
                } else {
                    crate::IdentityCopyError::Allocation { requested }
                }
            }
            IntegerDecimalError::ByteLimit { required, .. } => crate::IdentityCopyError::Capacity {
                requested: required,
            },
            IntegerDecimalError::OutputSizeOverflow => crate::IdentityCopyError::Capacity {
                requested: usize::MAX,
            },
        })
    }
}
impl<E> DecimalControl for DecimalTraversal<'_, '_, E> {
    type Error = DecimalTraversalError<E>;

    fn initialize_integer(&mut self, previous: usize, limbs: usize) -> Result<(), Self::Error> {
        self.traversal
            .initialize_integer(previous, limbs)
            .map_err(DecimalTraversalError)
    }

    fn initialize_payload(
        &mut self,
        retention: crate::ValueRetention,
        bytes: usize,
    ) -> Result<(), Self::Error> {
        self.traversal
            .initialize_payload(retention, bytes)
            .map_err(DecimalTraversalError)
    }
    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    fn poll(&mut self) -> Result<(), Self::Error> {
        self.traversal.poll().map_err(DecimalTraversalError)
    }
    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9", "FR-418-AC-34")]
    fn reserve(&mut self, _: usize, capacity: usize) -> Result<(), Self::Error> {
        core::alloc::Layout::array::<u8>(capacity).map_err(|_| {
            DecimalTraversalError(crate::IdentityCopyError::Capacity {
                requested: capacity,
            })
        })?;
        self.traversal.poll().map_err(DecimalTraversalError)?;
        self.incoming_chunks = self
            .traversal
            .workspace(capacity, 1)
            .map_err(DecimalTraversalError)?;
        self.traversal
            .block(capacity)
            .map_err(DecimalTraversalError)
    }

    fn chunk_growth_completed(&mut self) {
        // Reallocation can keep the old block alive until the new block is ready.
        self.live_chunks = self.incoming_chunks.take();
    }
    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    fn allocation_failure(&self, _: usize, capacity: usize) -> Self::Error {
        DecimalTraversalError(crate::IdentityCopyError::Allocation {
            requested: capacity,
        })
    }
}

struct LegacyDecimal<'a, F>(&'a mut F);

impl<F: FnMut(usize) -> Result<(), IntegerDecimalError>> DecimalControl for LegacyDecimal<'_, F> {
    type Error = IntegerDecimalError;

    fn poll(&mut self) -> Result<(), Self::Error> {
        Ok(())
    }

    fn reserve(&mut self, additional: usize, _capacity: usize) -> Result<(), Self::Error> {
        self.0(additional)
    }
}

struct BudgetedDecimal<'a, B: ?Sized>(&'a mut B);

impl<B: IntegerDecimalBudget + ?Sized> DecimalControl for BudgetedDecimal<'_, B> {
    type Error = IntegerDecimalBudgetError;

    fn initialize_integer(&mut self, previous: usize, limbs: usize) -> Result<(), Self::Error> {
        self.0
            .initialize_integer(previous, limbs)
            .map_err(|_| IntegerDecimalBudgetError::Denied)
    }

    fn initialize_payload(
        &mut self,
        retention: crate::ValueRetention,
        bytes: usize,
    ) -> Result<(), Self::Error> {
        self.0
            .initialize_payload(retention, bytes)
            .map_err(|_| IntegerDecimalBudgetError::Denied)
    }
    fn poll(&mut self) -> Result<(), Self::Error> {
        self.0.poll().map_err(|_| IntegerDecimalBudgetError::Denied)
    }

    fn reserve(&mut self, _additional: usize, capacity: usize) -> Result<(), Self::Error> {
        self.0
            .reserve(capacity)
            .map_err(|_| IntegerDecimalBudgetError::Denied)
    }
}

/// The storage an [`Integer::try_clone`] or [`Clone::clone`] reserves, computed
/// without allocating.
///
/// A copy of an inline value reserves nothing. A copy of any value outside
/// the `i128` range reserves one exact-capacity vector of base-2^32 limbs.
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
    control.poll()?;
    let mut carry = u64::from(limb);
    for chunk in chunks.iter_mut() {
        control.poll()?;
        let value = u64::from(*chunk) * BINARY_LIMB_BASE + carry;
        *chunk = (value % DECIMAL_CHUNK_BASE) as u32;
        carry = value / DECIMAL_CHUNK_BASE;
    }
    while carry != 0 {
        control.poll()?;
        // One new initialized radix chunk; an existing prefix is only moved.
        control.initialize_integer(chunks.len(), 1)?;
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
            control.chunk_growth_completed();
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
    control.initialize_payload(crate::ValueRetention::Kept, required)?;
    control.reserve(required, required)?;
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

    /// Copy this integer into separately owned storage, refusing a failed reservation.
    pub(crate) fn try_clone(&self) -> Result<Self, IntegerCopyError> {
        self.try_clone_with(&mut |_| Ok(()))
    }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Integer {
    /// Copy this integer after admitting its copy work and exact limb storage.
    #[implements("FR-390-AC-10")]
    #[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
        self.inline_view().is_some() && result is Ok
            ==> result->Ok_0.inline_view() == self.inline_view(),
    ))]
    pub(crate) fn try_clone_with_budget(
        &self,
        budget: &mut (impl crate::Reservation + ?Sized),
    ) -> Result<Self, crate::IntegerError> {
        if budget.poll().is_err() {
            return Err(IntegerError::Denied);
        }
        let magnitude = self.magnitude();
        let len = magnitude.as_slice().len();
        if budget
            .initialize_integer(0, if len == 0 { 1 } else { len })
            .is_err()
        {
            return Err(IntegerError::Denied);
        }
        match &self.0 {
            IntegerRepr::Small64 { value, .. } => Ok(Self::small64(*value)),
            IntegerRepr::Small128 { value, .. } => Ok(Self::small128(*value)),
            IntegerRepr::LargeDigits { sign, limbs, .. } => {
                Self::try_clone_wide_with_budget(*sign, limbs, budget)
            }
        }
    }

    // The inline-copy theorem does not assert any wide limb/allocator result.
    #[cfg_attr(verus_keep_ghost, verus_spec)]
    #[cfg_attr(verus_keep_ghost, verifier::external_body)]
    fn try_clone_wide_with_budget(
        sign: Sign,
        limbs: &[u32],
        budget: &mut (impl crate::Reservation + ?Sized),
    ) -> Result<Self, crate::IntegerError> {
        let requested = limbs.len().checked_mul(core::mem::size_of::<u32>()).ok_or(
            crate::IntegerError::Allocation {
                requested: usize::MAX,
            },
        )?;
        let lease = budget
            .reserve_block(requested)
            .map_err(|_| IntegerError::Denied)?;
        let mut copied = Vec::new();
        copied
            .try_reserve_exact(limbs.len())
            .map_err(|_| crate::IntegerError::Allocation { requested })?;
        for limb in limbs {
            budget.poll().map_err(|_| IntegerError::Denied)?;
            copied.push(*limb);
        }
        Ok(Self(IntegerRepr::LargeDigits {
            sign,
            limbs: copied,
            _storage: lease,
            cache: once_cell::race::OnceBox::new(),
        }))
    }
}

impl Integer {
    #[cfg(test)]
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn try_clone_with_budget_using(
        &self,
        budget: &mut (impl IntegerDecimalBudget + ?Sized),
        copy: impl FnOnce(&Self) -> Result<Self, IntegerCopyError>,
    ) -> Result<Self, crate::IntegerError> {
        budget.poll().map_err(|_| crate::IntegerError::Denied)?;
        let requested = self.copy_footprint().bytes;
        if requested == usize::MAX {
            return Err(crate::IntegerError::Allocation { requested });
        }
        budget
            .initialize_integer(0, self.magnitude().as_slice().len().max(1))
            .map_err(|_| crate::IntegerError::Denied)?;
        if requested > 0 {
            budget
                .reserve(requested)
                .map_err(|_| crate::IntegerError::Denied)?;
        }
        copy(self).map_err(|error| match error {
            IntegerCopyError::Allocation { requested } => {
                crate::IntegerError::Allocation { requested }
            }
        })
    }

    /// The storage [`try_clone`](Self::try_clone) or [`Clone::clone`] reserves,
    /// without allocating or materializing a lazy `BigInt` image. Both copy paths
    /// retain the same exact-capacity base-2^32 payload, including for cold values.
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
    fn try_clone_with(
        &self,
        before_reserve: &mut impl FnMut(usize) -> Result<(), IntegerCopyError>,
    ) -> Result<Self, IntegerCopyError> {
        match &self.0 {
            IntegerRepr::Small64 { value, .. } => Ok(Self::small64(*value)),
            IntegerRepr::Small128 { value, .. } => Ok(Self::small128(*value)),
            IntegerRepr::LargeDigits { sign, limbs, .. } => {
                Self::clone_large(*sign, limbs, before_reserve)
            }
        }
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn clone_large(
        sign: Sign,
        limbs: &[u32],
        before_reserve: &mut impl FnMut(usize) -> Result<(), IntegerCopyError>,
    ) -> Result<Self, IntegerCopyError> {
        let requested = reservation_bytes::<u32>(0, limbs.len());
        if requested == usize::MAX {
            return Err(IntegerCopyError::Allocation { requested });
        }
        let mut copy = Vec::new();
        before_reserve(requested)?;
        copy.try_reserve_exact(limbs.len())
            .map_err(|_| IntegerCopyError::Allocation { requested })?;
        copy.extend_from_slice(limbs);
        Ok(Self(IntegerRepr::LargeDigits {
            sign,
            limbs: copy,
            _storage: None,
            cache: once_cell::race::OnceBox::new(),
        }))
    }

    /// Render canonical decimal spelling within an explicit output byte bound.
    pub(crate) fn try_to_decimal_string(
        &self,
        max_bytes: usize,
    ) -> Result<String, IntegerDecimalError> {
        self.try_to_decimal_string_with(max_bytes, &mut |_| Ok(()))
    }

    /// Render the canonical decimal spelling with bounded source and output.
    pub fn to_decimal_text(
        &self,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<DecimalText, crate::Stop> {
        bounds.poll()?;
        bounds.check(crate::LimitKind::IntegerBits, self.magnitude_bits())?;
        let mut budget = crate::reservation::BoundedReservation::new(bounds, storage);
        let max = usize::try_from(bounds.limits().text_input_bytes).unwrap_or(usize::MAX);
        let result = self.try_to_decimal_string_with_budget(max, &mut budget);
        match result {
            Ok(value) => {
                let lease = budget.transfer_output(value.capacity())?;
                Ok(DecimalText {
                    text: value,
                    _storage: lease,
                })
            }
            Err(IntegerDecimalBudgetError::Denied) => budget.finish(Err(IntegerError::Denied)),
            Err(IntegerDecimalBudgetError::Decimal(IntegerDecimalError::Allocation {
                requested,
            })) => budget.finish(Err(IntegerError::Allocation { requested })),
            Err(IntegerDecimalBudgetError::Decimal(IntegerDecimalError::ByteLimit {
                required,
                ..
            })) => {
                bounds.check_needed(
                    crate::LimitKind::TextInputBytes,
                    crate::Needed::from_size(required as u128),
                )?;
                unreachable!("decimal output exceeded its checked byte bound")
            }
            Err(IntegerDecimalBudgetError::Decimal(IntegerDecimalError::OutputSizeOverflow)) => {
                Err(crate::Stop::Physical(crate::PhysicalStop::Capacity {
                    requested: crate::Needed::Unrepresentable,
                }))
            }
        }
    }

    /// Render the same canonical decimal text as [`Self::try_to_decimal_string`],
    /// admitting every scratch/output reservation and conversion step first.
    ///
    /// The budget's reservations are cumulative full-capacity bytes; work
    /// admission can poll cancellation. No lazy `BigInt` image is materialized.
    /// `max_bytes` bounds the final spelling, including its sign. Conversion
    /// scratch is needed to determine that length and is independently admitted.
    ///
    /// # Errors
    ///
    /// [`IntegerDecimalBudgetError::Denied`] preserves a caller denial separately
    /// from decimal byte bounds, size overflow and failed actual allocations.
    pub(crate) fn try_to_decimal_string_with_budget(
        &self,
        max_bytes: usize,
        budget: &mut (impl IntegerDecimalBudget + ?Sized),
    ) -> Result<String, IntegerDecimalBudgetError> {
        self.decimal_string(max_bytes, &mut BudgetedDecimal(budget))
    }

    fn try_to_decimal_string_with(
        &self,
        max_bytes: usize,
        before_reserve: &mut impl FnMut(usize) -> Result<(), IntegerDecimalError>,
    ) -> Result<String, IntegerDecimalError> {
        self.decimal_string(max_bytes, &mut LegacyDecimal(before_reserve))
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
            control.poll()?;
            output.push('-');
        }
        control.poll()?;
        write_decimal_chunk(&mut output, highest, highest_digits);
        for chunk in chunks.iter().rev().skip(1) {
            control.poll()?;
            write_decimal_chunk(&mut output, *chunk, 9);
        }
        Ok(output)
    }

    #[implements("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9")]
    fn decimal_chunks<C: DecimalControl>(&self, control: &mut C) -> Result<Vec<u32>, C::Error> {
        control.poll()?;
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
                for limb in limbs.iter().rev() {
                    append_binary_limb(&mut chunks, *limb, control)?;
                }
            }
        }
        Ok(chunks)
    }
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
            live_chunks: None,
            incoming_chunks: None,
        };
        let chunks = self.decimal_chunks(&mut control).map_err(|error| error.0)?;
        control.traversal.poll()?;
        let highest = chunks.last().copied().unwrap_or(0);
        let highest_digits = if highest == 0 {
            1
        } else {
            highest.ilog10() as usize + 1
        };
        let len = decimal_length(chunks.len().max(1), highest_digits, false, usize::MAX)
            .map_err(|error| DecimalTraversalError::<E>::from(error).0)?;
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
    #[implements("FR-396-AC-9")]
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
        traversal.poll()?;
        let mut remaining = traversal.copy_integer(self)?;
        if remaining.is_zero() {
            return Ok((remaining, 0));
        }
        let mut count = 0_u64;
        let mut powers = crate::value_traversal::Worklist::new();
        traversal.push_pending(&mut powers, (Self::from(i64::from(prime)), 1_u64))?;
        loop {
            traversal.poll()?;
            let (power, width) = powers.last().expect("the ladder starts with its prime");
            if *width > limit - count {
                break;
            }
            let divisor = NonZeroInteger::from_proven_nonzero(power);
            let (quotient, remainder) = traversal.divide_floor(&remaining, divisor)?;
            traversal.poll()?;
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
            traversal.poll()?;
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
    #[implements("FR-396-AC-9")]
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
    #[implements("FR-396-AC-11")]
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
        traversal.poll()?;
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
            traversal.poll()?;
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
            traversal.poll()?;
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
    traversal.poll()?;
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
        traversal.poll()?;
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
    for bit in (0..exponent.magnitude_bits()).rev() {
        traversal.poll()?;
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
                bounds.poll()?;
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
        traversal.poll()?;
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
        storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        crate::value_traversal::bounded(bounds, storage, |context| {
            crate::operation_result::split((|| {
                bounds.poll()?;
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
        traversal.poll()?;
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

    #[cfg(not(kani))]
    #[test]
    #[trace("FR-418-AC-1", "FR-418-AC-2")]
    fn funded_inline_order_keeps_the_entry_and_compared_limb_polls() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let high = 1i128 << 96;
        let cases = [
            (-1, 1, 1),
            (1, 1i128 << 32, 1),
            (high, high * 2, 2),
            (high + 1, high + 2, 5),
            (i128::MIN, i128::MIN, 5),
            (0, 0, 1),
        ];
        for (left, right, polls) in cases {
            for deadline_at in 1..=polls + 1 {
                let observed = Arc::new(AtomicUsize::new(0));
                let cancel = crate::Cancel::observing({
                    let observed = Arc::clone(&observed);
                    move || {
                        observed.fetch_add(1, Ordering::Relaxed);
                    }
                })
                .with_deadline({
                    let observed = Arc::clone(&observed);
                    move || observed.load(Ordering::Relaxed) >= deadline_at
                });
                let mut traversal =
                    crate::value_traversal::Traversal::<core::convert::Infallible>::new();
                traversal.observe(&cancel);
                let result = Integer::from(left)
                    .compare_with_traversal(&Integer::from(right), &mut traversal);
                if deadline_at <= polls {
                    assert!(matches!(
                        result,
                        Err(crate::identity_copy::IdentityCopyError::Cancelled(
                            crate::CancelCause::Deadline,
                        )),
                    ));
                } else {
                    assert_eq!(result, Ok(left.cmp(&right)));
                }
                assert_eq!(observed.load(Ordering::Relaxed), polls.min(deadline_at));
            }
        }
    }

    use super::*;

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

    #[trace("FR-418-AC-2")]
    #[test]
    fn canonical_copy_separates_twenty_physical_bytes_from_twenty_four_logical_bytes() {
        struct CopyBudget {
            initialized: usize,
            physical: usize,
            denied: bool,
        }
        impl crate::Reservation for CopyBudget {
            fn reserve(&mut self, bytes: usize) -> Result<(), crate::ReservationDenied> {
                assert_eq!(
                    self.initialized, 5,
                    "logical admission precedes native allocation"
                );
                self.physical += bytes;
                Ok(())
            }
            fn initialize_integer(
                &mut self,
                previous: usize,
                limbs: usize,
            ) -> Result<(), crate::ReservationDenied> {
                assert_eq!(previous, 0);
                self.initialized += limbs;
                if self.denied {
                    Err(crate::ReservationDenied)
                } else {
                    Ok(())
                }
            }
        }
        impl IntegerDecimalBudget for CopyBudget {}
        let source: Integer = "340282366920938463463374607431768211456".parse().unwrap();
        let mut budget = CopyBudget {
            initialized: 0,
            physical: 0,
            denied: false,
        };
        assert_eq!(source.try_clone_with_budget(&mut budget).unwrap(), source);
        assert_eq!(budget.physical, 20);
        assert_eq!(budget.initialized.div_ceil(2) * 8, 24);
        let mut denied = CopyBudget {
            initialized: 0,
            physical: 0,
            denied: true,
        };
        let actual = allocation_counter::measure(|| {
            assert_eq!(
                source.try_clone_with_budget(&mut denied),
                Err(crate::IntegerError::Denied)
            );
        });
        assert_eq!(denied.physical, 0);
        assert_eq!(
            actual.count_total, 0,
            "no allocator call follows denied initialization"
        );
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

    /// Trace: FR-390-AC-1, FR-390-AC-4
    #[test]
    #[trace("FR-390-AC-1", "FR-390-AC-4")]
    fn every_integer_reservation_reports_its_actual_additional_bytes() {
        let source = Integer::from_str("-98765432109876543210987654321098765432109876543210987654321098765432109876543210987654321098765432109876543210").unwrap();
        let expected = source.to_string();
        let mut copy_requests = Vec::new();
        source
            .try_clone_with(&mut |requested| {
                copy_requests.push(requested);
                Ok(())
            })
            .unwrap();
        assert_eq!(copy_requests, [source.magnitude_limbs().count() * 4]);
        assert_eq!(
            source.try_clone_with(&mut |requested| {
                Err(IntegerCopyError::Allocation { requested })
            }),
            Err(IntegerCopyError::Allocation {
                requested: copy_requests[0]
            })
        );
        let retained_limbs = source.try_clone().unwrap();
        assert_eq!(
            retained_limbs.try_clone_with(&mut |requested| {
                Err(IntegerCopyError::Allocation { requested })
            }),
            Err(IntegerCopyError::Allocation {
                requested: copy_requests[0]
            })
        );
        assert_eq!(retained_limbs, source);
        Integer::from(3_i64)
            .try_clone_with(&mut |_| panic!("inline copy must not reserve"))
            .unwrap();

        for spelling in [
            "0",
            "1",
            "-1",
            "12345678901234567890123456789012345678901234567890123456789012345678901234567890123456789012345678901234567890",
            expected.as_str(),
        ] {
            let value = Integer::from_str(spelling).unwrap();
            let mut decimal_requests = Vec::new();
            value
                .try_to_decimal_string_with(spelling.len(), &mut |requested| {
                    decimal_requests.push(requested);
                    Ok(())
                })
                .unwrap();
            assert!(!decimal_requests.is_empty());
            assert!(decimal_requests[..decimal_requests.len() - 1]
                .iter()
                .all(|requested| *requested == core::mem::size_of::<u32>()));
            assert_eq!(decimal_requests.last(), Some(&spelling.len()));
            for (denied_index, expected_request) in decimal_requests.iter().enumerate() {
                let mut seen = 0;
                assert_eq!(
                    value.try_to_decimal_string_with(spelling.len(), &mut |requested| {
                        let index = seen;
                        seen += 1;
                        if index == denied_index {
                            Err(IntegerDecimalError::Allocation { requested })
                        } else {
                            Ok(())
                        }
                    }),
                    Err(IntegerDecimalError::Allocation {
                        requested: *expected_request
                    })
                );
                assert_eq!(value.to_string(), spelling);
            }
        }
    }

    /// Trace: FR-390-AC-3, FR-390-AC-4
    #[test]
    #[trace("FR-390-AC-3", "FR-390-AC-4")]
    fn checked_integer_reservation_and_output_length_overflow() {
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

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    enum DecimalDenial {
        Storage,
        Work,
        Cancelled(crate::CancelCause),
    }

    struct DecimalAdmission {
        storage: usize,
        work: u64,
        storage_limit: usize,
        work_limit: u64,
        requests: Vec<usize>,
        denial: Option<DecimalDenial>,
        cancel: crate::Cancel,
        cancel_after_scratch: bool,
    }

    impl DecimalAdmission {
        fn new(storage_limit: usize, work_limit: u64) -> Self {
            Self {
                storage: 0,
                work: 0,
                storage_limit,
                work_limit,
                requests: Vec::new(),
                denial: None,
                cancel: crate::Cancel::new(),
                cancel_after_scratch: false,
            }
        }
    }

    impl crate::Reservation for DecimalAdmission {
        fn reserve(&mut self, bytes: usize) -> Result<(), crate::ReservationDenied> {
            self.requests.push(bytes);
            let next = self.storage.checked_add(bytes);
            match next.filter(|total| *total <= self.storage_limit) {
                Some(total) => {
                    self.storage = total;
                    Ok(())
                }
                None => {
                    self.denial = Some(DecimalDenial::Storage);
                    Err(crate::ReservationDenied)
                }
            }
        }
        fn poll(&mut self) -> Result<(), crate::ReservationDenied> {
            if self.cancel_after_scratch && self.storage != 0 {
                self.cancel.cancel(crate::CancelCause::Deadline);
            }
            if self.cancel.poll() {
                self.denial = self.cancel.tripped().map(DecimalDenial::Cancelled);
                return Err(crate::ReservationDenied);
            }
            let next = self.work.checked_add(1);
            match next.filter(|total| *total <= self.work_limit) {
                Some(total) => {
                    self.work = total;
                    Ok(())
                }
                None => {
                    self.denial = Some(DecimalDenial::Work);
                    Err(crate::ReservationDenied)
                }
            }
        }
    }

    impl IntegerDecimalBudget for DecimalAdmission {}

    #[test]
    #[trace("FR-390-AC-10", "FR-418-AC-9")]
    fn budgeted_native_copy_failure_keeps_the_exact_allocator_request() {
        let source = Integer::from_str("340282366920938463463374607431768211456")
            .expect("valid multi-limb integer");
        let source_value = source.to_string();
        let requested = source.copy_footprint().bytes;
        let mut budget = DecimalAdmission::new(requested, u64::MAX);

        let result = source.try_clone_with_budget_using(&mut budget, |_| {
            Err(IntegerCopyError::Allocation { requested })
        });

        assert_eq!(result, Err(crate::IntegerError::Allocation { requested }));
        assert_eq!(budget.requests, [requested]);
        assert_eq!(
            budget.work, 1,
            "the native allocation failed before any limb-copy poll"
        );
        assert_eq!(source.to_string(), source_value);
    }

    #[test]
    #[trace("TC-945", "FR-390-AC-2", "FR-390-AC-3", "FR-390-AC-8")]
    fn budgeted_decimal_preserves_literal_bytes_and_exact_bounds() {
        for spelling in [
            "0", "1", "-1", "170141183460469231731687303715884105727",
            "-98765432109876543210987654321098765432109876543210987654321098765432109876543210987654321098765432109876543210",
        ] {
            let value = Integer::from_str(spelling).unwrap();
            let mut control = DecimalAdmission::new(usize::MAX, u64::MAX);
            assert_eq!(value.try_to_decimal_string_with_budget(spelling.len(), &mut control).unwrap(), spelling);
            assert_eq!(value.try_to_decimal_string(spelling.len()).unwrap(), spelling);
            let mut exact = DecimalAdmission::new(control.storage, control.work);
            assert_eq!(value.try_to_decimal_string_with_budget(spelling.len(), &mut exact).unwrap(), spelling);
            let mut bytes = DecimalAdmission::new(usize::MAX, u64::MAX);
            assert_eq!(value.try_to_decimal_string_with_budget(spelling.len() - 1, &mut bytes), Err(IntegerDecimalBudgetError::Decimal(IntegerDecimalError::ByteLimit { required: spelling.len(), limit: spelling.len() - 1 })));
            assert_eq!(bytes.denial, None);
            assert_eq!(value.to_string(), spelling);
        }
    }

    #[test]
    #[trace("TC-945", "FR-390-AC-8", "FR-390-AC-9")]
    fn budgeted_decimal_denies_each_actual_growth_and_work_without_losing_its_cause() {
        let spelling = "98765432109876543210987654321098765432109876543210987654321098765432109876543210987654321098765432109876543210";
        let value = Integer::from_str(spelling).unwrap();
        let mut control = DecimalAdmission::new(usize::MAX, u64::MAX);
        assert_eq!(
            value
                .try_to_decimal_string_with_budget(spelling.len(), &mut control)
                .unwrap(),
            spelling
        );
        assert!(control.requests.len() > 2);
        assert_eq!(control.requests.last(), Some(&spelling.len()));
        let mut prefix = 0;
        for request in &control.requests {
            let mut denied = DecimalAdmission::new(prefix, u64::MAX);
            assert_eq!(
                value.try_to_decimal_string_with_budget(spelling.len(), &mut denied),
                Err(IntegerDecimalBudgetError::Denied)
            );
            assert_eq!(denied.denial, Some(DecimalDenial::Storage));
            assert_eq!(denied.storage, prefix);
            assert_eq!(denied.requests.last(), Some(request));
            assert_eq!(value.to_string(), spelling);
            prefix += request;
        }
        let mut one_short = DecimalAdmission::new(control.storage - 1, u64::MAX);
        assert_eq!(
            value.try_to_decimal_string_with_budget(spelling.len(), &mut one_short),
            Err(IntegerDecimalBudgetError::Denied)
        );
        assert_eq!(one_short.denial, Some(DecimalDenial::Storage));
        assert_eq!(one_short.requests.last(), Some(&spelling.len()));
        for work_limit in [0, control.work - 1] {
            let mut denied = DecimalAdmission::new(usize::MAX, work_limit);
            assert_eq!(
                value.try_to_decimal_string_with_budget(spelling.len(), &mut denied),
                Err(IntegerDecimalBudgetError::Denied)
            );
            assert_eq!(denied.denial, Some(DecimalDenial::Work));
            assert!(denied.work <= work_limit);
            if work_limit == 0 {
                assert_eq!(denied.storage, 0);
                assert!(denied.requests.is_empty());
            }
        }
    }

    #[test]
    #[trace("TC-945", "FR-390-AC-8", "FR-390-AC-9")]
    fn decimal_reservations_charge_full_scratch_capacity_not_growth_increment() {
        // 2^32 has two base-10^9 chunks. Their requested u32 capacities
        // are one and two elements, followed by the ten-byte spelling.
        let value = Integer::from(4_294_967_296_i64);
        let mut exact = DecimalAdmission::new(4 + 8 + 10, u64::MAX);
        assert_eq!(
            value
                .try_to_decimal_string_with_budget(10, &mut exact)
                .unwrap(),
            "4294967296"
        );
        assert_eq!(exact.requests, [4, 8, 10]);
        assert_eq!(exact.storage, 22);

        let mut scratch_short = DecimalAdmission::new(4 + 8 - 1, u64::MAX);
        assert_eq!(
            value.try_to_decimal_string_with_budget(10, &mut scratch_short),
            Err(IntegerDecimalBudgetError::Denied)
        );
        assert_eq!(scratch_short.requests, [4, 8]);
        assert_eq!(scratch_short.storage, 4);
        assert_eq!(scratch_short.denial, Some(DecimalDenial::Storage));

        let mut output_short = DecimalAdmission::new(4 + 8 + 10 - 1, u64::MAX);
        assert_eq!(
            value.try_to_decimal_string_with_budget(10, &mut output_short),
            Err(IntegerDecimalBudgetError::Denied)
        );
        assert_eq!(output_short.requests, [4, 8, 10]);
        assert_eq!(output_short.storage, 12);
        assert_eq!(output_short.denial, Some(DecimalDenial::Storage));
    }

    #[test]
    #[trace("TC-945", "FR-390-AC-9")]
    fn decimal_scratch_denial_precedes_growth_and_cancellation_interrupts_conversion() {
        let mut chunks = Vec::new();
        let mut denied = DecimalAdmission::new(0, u64::MAX);
        assert_eq!(
            append_binary_limb(&mut chunks, u32::MAX, &mut BudgetedDecimal(&mut denied)),
            Err(IntegerDecimalBudgetError::Denied)
        );
        assert!(chunks.is_empty());
        assert_eq!(chunks.capacity(), 0, "denied storage must not grow scratch");

        let mut output = String::new();
        let mut denied = DecimalAdmission::new(0, u64::MAX);
        assert_eq!(
            reserve_decimal_output(&mut output, 1, &mut BudgetedDecimal(&mut denied)),
            Err(IntegerDecimalBudgetError::Denied)
        );
        assert!(output.is_empty());
        assert_eq!(output.capacity(), 0, "denied storage must not grow output");

        let spelling = "98765432109876543210987654321098765432109876543210987654321098765432109876543210987654321098765432109876543210";
        let value = Integer::from_str(spelling).unwrap();
        let mut cancelled = DecimalAdmission::new(usize::MAX, u64::MAX);
        cancelled.cancel_after_scratch = true;
        assert_eq!(
            value.try_to_decimal_string_with_budget(spelling.len(), &mut cancelled),
            Err(IntegerDecimalBudgetError::Denied)
        );
        assert!(
            cancelled.storage > 0,
            "conversion must have admitted real scratch before cancellation"
        );
        assert_eq!(
            cancelled.denial,
            Some(DecimalDenial::Cancelled(crate::CancelCause::Deadline))
        );
        let mut control = DecimalAdmission::new(usize::MAX, u64::MAX);
        assert_eq!(
            value
                .try_to_decimal_string_with_budget(spelling.len(), &mut control)
                .unwrap(),
            spelling
        );
        assert!(control.work > cancelled.work);
        assert_eq!(value.to_string(), spelling);
    }

    #[test]
    #[trace("TC-945", "FR-390-AC-8", "FR-390-AC-9")]
    fn large_decimal_tiny_caps_stop_at_admission_without_materializing_source_cache() {
        let spelling = "9".repeat(4096);
        let value = Integer::from_str(&spelling).unwrap();
        let mut storage = DecimalAdmission::new(0, u64::MAX);
        assert_eq!(
            value.try_to_decimal_string_with_budget(1, &mut storage),
            Err(IntegerDecimalBudgetError::Denied)
        );
        assert_eq!(storage.denial, Some(DecimalDenial::Storage));
        assert_eq!(storage.storage, 0);
        assert_eq!(storage.requests.len(), 1);
        let mut work = DecimalAdmission::new(usize::MAX, 0);
        assert_eq!(
            value.try_to_decimal_string_with_budget(1, &mut work),
            Err(IntegerDecimalBudgetError::Denied)
        );
        assert_eq!(work.denial, Some(DecimalDenial::Work));
        assert!(work.requests.is_empty());
        let mut cancelled = DecimalAdmission::new(usize::MAX, u64::MAX);
        cancelled.cancel.cancel(crate::CancelCause::Requested);
        assert_eq!(
            value.try_to_decimal_string_with_budget(1, &mut cancelled),
            Err(IntegerDecimalBudgetError::Denied)
        );
        assert_eq!(
            cancelled.denial,
            Some(DecimalDenial::Cancelled(crate::CancelCause::Requested))
        );
        assert!(cancelled.requests.is_empty());
        let mut bytes = DecimalAdmission::new(usize::MAX, u64::MAX);
        assert_eq!(
            value.try_to_decimal_string_with_budget(1, &mut bytes),
            Err(IntegerDecimalBudgetError::Decimal(
                IntegerDecimalError::ByteLimit {
                    required: spelling.len(),
                    limit: 1
                }
            ))
        );
        assert_eq!(bytes.denial, None);
        assert_ne!(bytes.requests.last(), Some(&spelling.len()));
        if let IntegerRepr::LargeDigits { cache, .. } = &value.0 {
            assert!(
                cache.get().is_none(),
                "bounded refusal must leave the lazy image untouched"
            );
        } else {
            panic!("large fixture must use owned limbs");
        }
        let mut control = DecimalAdmission::new(usize::MAX, u64::MAX);
        assert_eq!(
            value
                .try_to_decimal_string_with_budget(spelling.len(), &mut control)
                .unwrap(),
            spelling
        );
    }
}
