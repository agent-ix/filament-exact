// SPDX-License-Identifier: AGPL-3.0-or-later
//! Unicode 17 normalization over this crate's constant tables and one shared
//! decomposition, ordering and composition core. The fixed proof entrypoint
//! uses const-capacity arrays; ordinary Text uses caller-builder dynamic
//! workspace storage. Neither path reads normalization decisions from the
//! `unicode-normalization` dependency.

use alloc::vec::Vec;
use ix_trace_rs::implements;

use crate::identity_copy::IdentityCopyError;
use crate::text::NormalizationForm;
use crate::value_traversal::{OperationError, Traversal};

mod tables;
#[cfg(test)]
mod trips;

#[cfg(test)]
mod trip_tests;

/// One trip of the loop at `$site`, counted under `cfg(test)` only.
macro_rules! trip {
    ($site:ident) => {
        #[cfg(test)]
        trips::hit(trips::$site);
    };
}

/// A loop at `$site` is entered, counted under `cfg(test)` only.
macro_rules! entry {
    ($site:ident) => {
        #[cfg(test)]
        trips::enter(trips::$site);
    };
}

const CANON_STEPS: usize = tables::CANON_STEPS;
const COMPAT_STEPS: usize = tables::COMPAT_STEPS;
const CCC_STEPS: usize = tables::CCC_STEPS;
const COMPOSE_STEPS: usize = tables::COMPOSE_STEPS;

const HANGUL_SYLLABLE_BASE: u32 = 0xAC00;
const HANGUL_SYLLABLE_COUNT: u32 = 11172;
const HANGUL_LEAD_BASE: u32 = 0x1100;
const HANGUL_LEAD_COUNT: u32 = 19;
const HANGUL_VOWEL_BASE: u32 = 0x1161;
const HANGUL_VOWEL_COUNT: u32 = 21;
const HANGUL_TRAIL_BASE: u32 = 0x11A7;
const HANGUL_TRAIL_COUNT: u32 = 28;
const HANGUL_VOWEL_TRAIL: u32 = 588;
const SCALAR_MAX: u32 = 0x10_FFFF;

/// The refusals of [`normalize_text`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum NormalizeRefusal {
    /// The intermediate form needs more than D scalars or the output more
    /// than R bytes.
    #[error("normalization exceeds the buffer capacity")]
    ExceedsCapacity,
    /// The payload bytes are not UTF-8.
    #[error("payload is not UTF-8")]
    InvalidUtf8,
    /// The length is above the payload capacity N.
    #[error("payload length exceeds the payload capacity")]
    LengthAboveCapacity,
}

/// The size of a normalized text written by [`normalize_text`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NormalizedSize {
    /// The number of retained scalars.
    pub scalars: usize,
    /// The number of UTF-8 bytes written to the output buffer.
    pub bytes: usize,
}

/// One retained scalar and its canonical combining class in the shared core.
#[derive(Clone, Copy)]
pub(crate) struct NormalizedScalar {
    pub(crate) scalar: u32,
    class: u8,
}

/// The internal refusal or first caller traversal error from the shared core.
#[derive(Debug)]
pub(crate) enum NormalizeFailure<E> {
    Refusal(NormalizeRefusal),
    Access(OperationError<E>),
}

trait Workspace<E> {
    fn len(&self) -> usize;
    fn truncate(&mut self, len: usize);
    fn loop_bound(&self, live: usize) -> usize;
    fn scalar(&self, index: usize) -> u32;
    fn class(&self, index: usize) -> u8;
    fn set_scalar(&mut self, index: usize, scalar: u32);
    fn set_class(&mut self, index: usize, class: u8);
    fn push(&mut self, scalar: u32, class: u8) -> Result<(), NormalizeFailure<E>>;
    fn poll(&mut self) -> Result<(), NormalizeFailure<E>>;
}

struct FixedWorkspace<'a, const D: usize> {
    scalars: &'a mut [u32; D],
    classes: &'a mut [u8; D],
    len: usize,
}

impl<E, const D: usize> Workspace<E> for FixedWorkspace<'_, D> {
    fn len(&self) -> usize {
        self.len
    }

    fn truncate(&mut self, len: usize) {
        self.len = len;
    }

    fn loop_bound(&self, _: usize) -> usize {
        D
    }

    fn scalar(&self, index: usize) -> u32 {
        self.scalars[index]
    }

    fn class(&self, index: usize) -> u8 {
        self.classes[index]
    }

    fn set_scalar(&mut self, index: usize, scalar: u32) {
        self.scalars[index] = scalar;
    }

    fn set_class(&mut self, index: usize, class: u8) {
        self.classes[index] = class;
    }

    fn push(&mut self, scalar: u32, class: u8) -> Result<(), NormalizeFailure<E>> {
        if self.len >= D {
            return Err(NormalizeFailure::Refusal(NormalizeRefusal::ExceedsCapacity));
        }
        self.scalars[self.len] = scalar;
        self.classes[self.len] = class;
        self.len += 1;
        Ok(())
    }

    fn poll(&mut self) -> Result<(), NormalizeFailure<E>> {
        Ok(())
    }
}

struct FundedWorkspace<'a, 'p, E> {
    values: Vec<NormalizedScalar>,
    lease: Option<crate::StorageLease>,
    traversal: &'a mut Traversal<'p, E>,
    poll_steps: usize,
}

const UNMETERED_NORMALIZED_SCALARS: usize = 256;

pub(crate) struct NormalizedScalars {
    values: Vec<NormalizedScalar>,
    _lease: Option<crate::StorageLease>,
}

impl core::ops::Deref for NormalizedScalars {
    type Target = [NormalizedScalar];

    fn deref(&self) -> &Self::Target {
        &self.values
    }
}

impl<E> Workspace<E> for FundedWorkspace<'_, '_, E> {
    fn len(&self) -> usize {
        self.values.len()
    }

    fn truncate(&mut self, len: usize) {
        self.values.truncate(len);
    }

    fn loop_bound(&self, live: usize) -> usize {
        live
    }

    fn scalar(&self, index: usize) -> u32 {
        self.values[index].scalar
    }

    fn class(&self, index: usize) -> u8 {
        self.values[index].class
    }

    fn set_scalar(&mut self, index: usize, scalar: u32) {
        self.values[index].scalar = scalar;
    }

    fn set_class(&mut self, index: usize, class: u8) {
        self.values[index].class = class;
    }

    fn push(&mut self, scalar: u32, class: u8) -> Result<(), NormalizeFailure<E>> {
        let required = self.values.len().checked_add(1).ok_or_else(|| {
            NormalizeFailure::Access(IdentityCopyError::Capacity {
                requested: usize::MAX,
            })
        })?;
        if required > self.values.capacity() {
            let capacity = self
                .values
                .capacity()
                .checked_mul(2)
                .unwrap_or(required)
                .max(required);
            let bytes = capacity
                .checked_mul(core::mem::size_of::<NormalizedScalar>())
                .ok_or(NormalizeFailure::Access(IdentityCopyError::Capacity {
                    requested: usize::MAX,
                }))?;
            let previous = self.values.capacity() * core::mem::size_of::<NormalizedScalar>();
            if capacity > UNMETERED_NORMALIZED_SCALARS {
                let additional = if self.lease.is_some() {
                    bytes - previous
                } else {
                    bytes
                };
                self.traversal
                    .grow_workspace(&mut self.lease, additional)
                    .map_err(NormalizeFailure::Access)?;
            }
            self.traversal
                .reserve(&mut self.values, capacity)
                .map_err(NormalizeFailure::Access)?;
        }
        self.values.push(NormalizedScalar { scalar, class });
        Ok(())
    }

    fn poll(&mut self) -> Result<(), NormalizeFailure<E>> {
        self.poll_steps = self.poll_steps.wrapping_add(1);
        if self.poll_steps % UNMETERED_NORMALIZED_SCALARS == 0 {
            self.traversal.poll().map_err(NormalizeFailure::Access)?;
        }
        Ok(())
    }
}

/// The unwind bound a Kani harness needs at the instantiation `N`, `D`, `R`:
/// the largest declared loop bound plus one.
pub const fn unwind_bound<const N: usize, const D: usize, const R: usize>() -> usize {
    let mut largest = N;
    if D > largest {
        largest = D;
    }
    if R > largest {
        largest = R;
    }
    if CANON_STEPS > largest {
        largest = CANON_STEPS;
    }
    if COMPAT_STEPS > largest {
        largest = COMPAT_STEPS;
    }
    if CCC_STEPS > largest {
        largest = CCC_STEPS;
    }
    if COMPOSE_STEPS > largest {
        largest = COMPOSE_STEPS;
    }
    largest + 1
}

/// Normalize `payload[..len]` under `form` into `output` as UTF-8, with `D`
/// scalars of intermediate form. Bytes of `output` past the returned size
/// are left as they were.
#[implements("FR-401-AC-1", "FR-401-AC-2", "FR-401-AC-3", "FR-401-AC-7")]
pub(crate) fn normalize_text<const N: usize, const D: usize, const R: usize>(
    form: NormalizationForm,
    payload: &[u8; N],
    len: usize,
    output: &mut [u8; R],
) -> Result<NormalizedSize, NormalizeRefusal> {
    if len > N {
        return Err(NormalizeRefusal::LengthAboveCapacity);
    }
    let compatibility = match form {
        NormalizationForm::Nfkc | NormalizationForm::Nfkd => true,
        NormalizationForm::Nfc | NormalizationForm::Nfd => false,
    };
    let mut scalars: [u32; D] = [0; D];
    let mut classes: [u8; D] = [0; D];
    let count = {
        let mut workspace = FixedWorkspace {
            scalars: &mut scalars,
            classes: &mut classes,
            len: 0,
        };
        normalize_core::<core::convert::Infallible, _, _>(
            compatibility,
            matches!(form, NormalizationForm::Nfc | NormalizationForm::Nfkc),
            FixedScalarIter::new(payload, len),
            &mut workspace,
        )
        .map_err(|failure| match failure {
            NormalizeFailure::Refusal(refusal) => refusal,
            NormalizeFailure::Access(IdentityCopyError::Policy(never)) => match never {},
            NormalizeFailure::Access(IdentityCopyError::Cancelled(_)) => {
                unreachable!("fixed normalization has no cancellation handle")
            }
            NormalizeFailure::Access(IdentityCopyError::Storage(_)) => {
                unreachable!("fixed normalization has no storage owner")
            }
            NormalizeFailure::Access(
                IdentityCopyError::Capacity { .. } | IdentityCopyError::Allocation { .. },
            ) => NormalizeRefusal::ExceedsCapacity,
        })?
    };
    let bytes = encode(count, &scalars, output)?;
    Ok(NormalizedSize {
        scalars: count,
        bytes,
    })
}

/// Normalize ordinary Text through the same Exact-owned Unicode decision core
/// as the fixed proof path, admitting each workspace action to the caller.
#[implements("FR-418-AC-12", "FR-418-AC-13")]
pub(crate) fn normalize_with_traversal<E>(
    form: NormalizationForm,
    input: &str,
    traversal: &mut Traversal<'_, E>,
) -> Result<NormalizedScalars, NormalizeFailure<E>> {
    let compatibility = matches!(form, NormalizationForm::Nfkc | NormalizationForm::Nfkd);
    let compose = matches!(form, NormalizationForm::Nfc | NormalizationForm::Nfkc);
    let mut workspace = FundedWorkspace {
        values: Vec::new(),
        lease: None,
        traversal,
        poll_steps: 0,
    };
    normalize_core(
        compatibility,
        compose,
        SliceScalarInput {
            payload: input.as_bytes(),
            position: 0,
        },
        &mut workspace,
    )?;
    Ok(NormalizedScalars {
        values: workspace.values,
        _lease: workspace.lease,
    })
}

struct FixedScalarIter<'a, const N: usize> {
    payload: &'a [u8; N],
    len: usize,
    position: usize,
    failed: bool,
}

impl<'a, const N: usize> FixedScalarIter<'a, N> {
    fn new(payload: &'a [u8; N], len: usize) -> Self {
        Self {
            payload,
            len,
            position: 0,
            failed: false,
        }
    }
}

impl<const N: usize> FixedScalarIter<'_, N> {
    fn loop_bound(&self) -> usize {
        N
    }

    fn next_scalar(&mut self) -> Result<Option<u32>, NormalizeRefusal> {
        if self.failed || self.position >= self.len {
            return Ok(None);
        }
        match decode(self.payload, self.position, self.len) {
            Some((scalar, width)) => {
                self.position += width;
                Ok(Some(scalar))
            }
            None => {
                self.failed = true;
                Err(NormalizeRefusal::InvalidUtf8)
            }
        }
    }
}

struct SliceScalarInput<'a> {
    payload: &'a [u8],
    position: usize,
}

impl SliceScalarInput<'_> {
    fn loop_bound(&self) -> usize {
        self.payload.len().saturating_add(1)
    }

    fn stop_after_none(&self) -> bool {
        true
    }

    fn next_scalar(&mut self) -> Result<Option<u32>, NormalizeRefusal> {
        if self.position >= self.payload.len() {
            return Ok(None);
        }
        let Some((scalar, width)) = decode(self.payload, self.position, self.payload.len()) else {
            return Err(NormalizeRefusal::InvalidUtf8);
        };
        self.position += width;
        Ok(Some(scalar))
    }
}

trait ScalarInput {
    fn loop_bound(&self) -> usize;
    fn next_scalar(&mut self) -> Result<Option<u32>, NormalizeRefusal>;
    fn stop_after_none(&self) -> bool;
}

impl<const N: usize> ScalarInput for FixedScalarIter<'_, N> {
    fn loop_bound(&self) -> usize {
        FixedScalarIter::loop_bound(self)
    }

    fn next_scalar(&mut self) -> Result<Option<u32>, NormalizeRefusal> {
        FixedScalarIter::next_scalar(self)
    }

    fn stop_after_none(&self) -> bool {
        false
    }
}

impl ScalarInput for SliceScalarInput<'_> {
    fn loop_bound(&self) -> usize {
        SliceScalarInput::loop_bound(self)
    }

    fn next_scalar(&mut self) -> Result<Option<u32>, NormalizeRefusal> {
        SliceScalarInput::next_scalar(self)
    }

    fn stop_after_none(&self) -> bool {
        SliceScalarInput::stop_after_none(self)
    }
}

/// The single Unicode decision core used by the fixed proof and builder Text
/// workspaces. Input decoding and storage ownership are adapters; decomposition,
/// ordering and composition decisions live here.
#[implements("FR-418-AC-12")]
fn normalize_core<E, W, I>(
    compatibility: bool,
    compose: bool,
    mut input: I,
    workspace: &mut W,
) -> Result<usize, NormalizeFailure<E>>
where
    W: Workspace<E>,
    I: ScalarInput,
{
    entry!(DECODE);
    for _slot in 0..input.loop_bound() {
        trip!(DECODE);
        workspace.poll()?;
        let Some(scalar) = input.next_scalar().map_err(NormalizeFailure::Refusal)? else {
            if input.stop_after_none() {
                break;
            }
            continue;
        };
        push_decomposed(compatibility, scalar, workspace)?;
    }
    let count = workspace.len();
    reorder(count, workspace)?;
    if compose {
        recompose(count, workspace)
    } else {
        Ok(count)
    }
}

/// The byte of `payload` at `index`, zero at or after `len`.
fn byte_at(payload: &[u8], index: usize, len: usize) -> u8 {
    if index < len && index < payload.len() {
        payload[index]
    } else {
        0
    }
}

/// The six payload bits of the continuation byte at `index`.
fn continuation(payload: &[u8], index: usize, len: usize) -> Option<u32> {
    let byte = u32::from(byte_at(payload, index, len));
    if byte >= 0x80 && byte < 0xC0 {
        Some(byte & 0x3F)
    } else {
        None
    }
}

/// Decode the scalar at `position`: its value and its width in bytes, or
/// `None` for bytes that are not UTF-8.
fn decode(payload: &[u8], position: usize, len: usize) -> Option<(u32, usize)> {
    let lead = u32::from(byte_at(payload, position, len));
    if lead < 0x80 {
        return Some((lead, 1));
    }
    let (width, minimum, initial) = if lead >= 0xC2 && lead < 0xE0 {
        (2, 0x80, lead & 0x1F)
    } else if lead >= 0xE0 && lead < 0xF0 {
        (3, 0x800, lead & 0x0F)
    } else if lead >= 0xF0 && lead < 0xF5 {
        (4, 0x1_0000, lead & 0x07)
    } else {
        return None;
    };
    if position + width > len {
        return None;
    }
    let mut value = (initial << 6) | continuation(payload, position + 1, len)?;
    if width >= 3 {
        value = (value << 6) | continuation(payload, position + 2, len)?;
    }
    if width >= 4 {
        value = (value << 6) | continuation(payload, position + 3, len)?;
    }
    let surrogate = value >= 0xD800 && value < 0xE000;
    if value < minimum || value > SCALAR_MAX || surrogate {
        return None;
    }
    Some((value, width))
}

/// Append the full decomposition of `scalar` to the selected workspace.
fn push_decomposed<E, W: Workspace<E>>(
    compatibility: bool,
    scalar: u32,
    workspace: &mut W,
) -> Result<(), NormalizeFailure<E>> {
    workspace.poll()?;
    let offset = scalar.wrapping_sub(HANGUL_SYLLABLE_BASE);
    if offset < HANGUL_SYLLABLE_COUNT {
        let lead = HANGUL_LEAD_BASE + offset / HANGUL_VOWEL_TRAIL;
        let vowel = HANGUL_VOWEL_BASE + (offset % HANGUL_VOWEL_TRAIL) / HANGUL_TRAIL_COUNT;
        let trail = HANGUL_TRAIL_BASE + offset % HANGUL_TRAIL_COUNT;
        workspace.poll()?;
        workspace.push(lead, 0)?;
        workspace.poll()?;
        workspace.push(vowel, 0)?;
        if trail != HANGUL_TRAIL_BASE {
            workspace.poll()?;
            workspace.push(trail, 0)?;
        }
        return Ok(());
    }
    let (from_compatibility, start, width, found) = lookup(compatibility, scalar, workspace)?;
    if !found {
        let class = class_of(scalar, workspace)?;
        return workspace.push(scalar, class);
    }
    if width > workspace.loop_bound(width) {
        return Err(NormalizeFailure::Refusal(NormalizeRefusal::ExceedsCapacity));
    }
    entry!(COPY);
    for k in 0..workspace.loop_bound(width) {
        trip!(COPY);
        if k < width {
            workspace.poll()?;
            let (member, class) = if from_compatibility {
                (
                    tables::COMPAT_POOL[start + k],
                    tables::COMPAT_POOL_CLASS[start + k],
                )
            } else {
                (
                    tables::CANON_POOL[start + k],
                    tables::CANON_POOL_CLASS[start + k],
                )
            };
            workspace.push(member, class)?;
        }
    }
    Ok(())
}

/// The table entry of `scalar`: whether it is in the compatibility table,
/// its start in that pool, its width, and whether it was found.
fn lookup<E, W: Workspace<E>>(
    compatibility: bool,
    scalar: u32,
    workspace: &mut W,
) -> Result<(bool, usize, usize, bool), NormalizeFailure<E>> {
    if compatibility {
        let (start, width, found) = search_compat(scalar, workspace)?;
        if found {
            return Ok((true, start, width, true));
        }
    }
    let (start, width, found) = search_canon(scalar, workspace)?;
    Ok((false, start, width, found))
}

fn search_canon<E, W: Workspace<E>>(
    scalar: u32,
    workspace: &mut W,
) -> Result<(usize, usize, bool), NormalizeFailure<E>> {
    let mut low = 0;
    let mut high = tables::CANON_COUNT;
    entry!(CANON_SEARCH);
    for _step in 0..CANON_STEPS {
        trip!(CANON_SEARCH);
        if low < high {
            workspace.poll()?;
            let middle = (low + high) / 2;
            if tables::CANON_KEYS[middle] < scalar {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
    }
    workspace.poll()?;
    if low < tables::CANON_COUNT && tables::CANON_KEYS[low] == scalar {
        Ok((
            usize::from(tables::CANON_START[low]),
            usize::from(tables::CANON_LEN[low]),
            true,
        ))
    } else {
        Ok((0, 0, false))
    }
}

fn search_compat<E, W: Workspace<E>>(
    scalar: u32,
    workspace: &mut W,
) -> Result<(usize, usize, bool), NormalizeFailure<E>> {
    let mut low = 0;
    let mut high = tables::COMPAT_COUNT;
    entry!(COMPAT_SEARCH);
    for _step in 0..COMPAT_STEPS {
        trip!(COMPAT_SEARCH);
        if low < high {
            workspace.poll()?;
            let middle = (low + high) / 2;
            if tables::COMPAT_KEYS[middle] < scalar {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
    }
    workspace.poll()?;
    if low < tables::COMPAT_COUNT && tables::COMPAT_KEYS[low] == scalar {
        Ok((
            usize::from(tables::COMPAT_START[low]),
            usize::from(tables::COMPAT_LEN[low]),
            true,
        ))
    } else {
        Ok((0, 0, false))
    }
}

/// The canonical combining class of `scalar`.
fn class_of<E, W: Workspace<E>>(scalar: u32, workspace: &mut W) -> Result<u8, NormalizeFailure<E>> {
    let mut low = 0;
    let mut high = tables::CCC_COUNT;
    entry!(CCC_SEARCH);
    for _step in 0..CCC_STEPS {
        trip!(CCC_SEARCH);
        if low < high {
            workspace.poll()?;
            let middle = (low + high) / 2;
            if tables::CCC_START[middle] <= scalar {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
    }
    workspace.poll()?;
    if low > 0 && scalar <= tables::CCC_END[low - 1] {
        Ok(tables::CCC_CLASS[low - 1])
    } else {
        Ok(0)
    }
}

/// Canonical ordering: a stable sort of every run of non-starters by class.
fn reorder<E, W: Workspace<E>>(count: usize, workspace: &mut W) -> Result<(), NormalizeFailure<E>> {
    entry!(SORT_OUTER);
    for _pass in 0..workspace.loop_bound(count) {
        trip!(SORT_OUTER);
        entry!(SORT_INNER);
        for index in 0..workspace.loop_bound(count) {
            trip!(SORT_INNER);
            if index >= 1 && index < count {
                workspace.poll()?;
                let before = workspace.class(index - 1);
                let after = workspace.class(index);
                if after != 0 && before > after {
                    workspace.poll()?;
                    let before_scalar = workspace.scalar(index - 1);
                    let after_scalar = workspace.scalar(index);
                    workspace.set_class(index - 1, after);
                    workspace.set_class(index, before);
                    workspace.set_scalar(index - 1, after_scalar);
                    workspace.set_scalar(index, before_scalar);
                }
            }
        }
    }
    Ok(())
}

/// Canonical composition in place. Returns the new count.
fn recompose<E, W: Workspace<E>>(
    count: usize,
    workspace: &mut W,
) -> Result<usize, NormalizeFailure<E>> {
    let mut written = 0;
    let mut starter = 0;
    let mut has_starter = false;
    let mut last_class = 0;
    entry!(COMPOSE);
    for index in 0..workspace.loop_bound(count) {
        trip!(COMPOSE);
        if index < count {
            let scalar = workspace.scalar(index);
            let class = workspace.class(index);
            let mut merged = false;
            workspace.poll()?;
            if has_starter && (written == starter + 1 || last_class < class) {
                if let Some(composite) = compose_pair(workspace.scalar(starter), scalar, workspace)?
                {
                    workspace.poll()?;
                    workspace.set_scalar(starter, composite);
                    merged = true;
                }
            }
            if !merged {
                workspace.poll()?;
                workspace.set_scalar(written, scalar);
                workspace.set_class(written, class);
                if class == 0 {
                    starter = written;
                    has_starter = true;
                    last_class = 0;
                } else {
                    last_class = class;
                }
                written += 1;
            }
        }
    }
    workspace.truncate(written);
    Ok(written)
}

/// The primary composite of `first` and `second`, if any.
fn compose_pair<E, W: Workspace<E>>(
    first: u32,
    second: u32,
    workspace: &mut W,
) -> Result<Option<u32>, NormalizeFailure<E>> {
    workspace.poll()?;
    let lead = first.wrapping_sub(HANGUL_LEAD_BASE);
    let vowel = second.wrapping_sub(HANGUL_VOWEL_BASE);
    if lead < HANGUL_LEAD_COUNT && vowel < HANGUL_VOWEL_COUNT {
        let index = lead * HANGUL_VOWEL_COUNT + vowel;
        return Ok(Some(HANGUL_SYLLABLE_BASE + index * HANGUL_TRAIL_COUNT));
    }
    workspace.poll()?;
    let syllable = first.wrapping_sub(HANGUL_SYLLABLE_BASE);
    let trail = second.wrapping_sub(HANGUL_TRAIL_BASE);
    if syllable < HANGUL_SYLLABLE_COUNT
        && syllable % HANGUL_TRAIL_COUNT == 0
        && trail >= 1
        && trail < HANGUL_TRAIL_COUNT
    {
        return Ok(Some(first + trail));
    }
    let mut low = 0;
    let mut high = tables::COMPOSE_COUNT;
    entry!(COMPOSE_SEARCH);
    for _step in 0..COMPOSE_STEPS {
        trip!(COMPOSE_SEARCH);
        if low < high {
            workspace.poll()?;
            let middle = (low + high) / 2;
            let left = tables::COMPOSE_LEFT[middle];
            if left < first || (left == first && tables::COMPOSE_RIGHT[middle] < second) {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
    }
    workspace.poll()?;
    if low < tables::COMPOSE_COUNT
        && tables::COMPOSE_LEFT[low] == first
        && tables::COMPOSE_RIGHT[low] == second
    {
        Ok(Some(tables::COMPOSE_RESULT[low]))
    } else {
        Ok(None)
    }
}

/// Write the scalars as UTF-8. Returns the byte length.
fn encode<const D: usize, const R: usize>(
    count: usize,
    scalars: &[u32; D],
    output: &mut [u8; R],
) -> Result<usize, NormalizeRefusal> {
    let mut bytes = 0;
    entry!(ENCODE);
    for index in 0..D {
        trip!(ENCODE);
        if index < count {
            bytes = write_scalar(scalars[index], bytes, output)?;
        }
    }
    Ok(bytes)
}

/// Write one scalar at `at`. Returns the next offset.
fn write_scalar<const R: usize>(
    scalar: u32,
    at: usize,
    output: &mut [u8; R],
) -> Result<usize, NormalizeRefusal> {
    let width = if scalar < 0x80 {
        1
    } else if scalar < 0x800 {
        2
    } else if scalar < 0x1_0000 {
        3
    } else {
        4
    };
    if at + width > R {
        return Err(NormalizeRefusal::ExceedsCapacity);
    }
    if width == 1 {
        output[at] = scalar as u8;
    } else if width == 2 {
        output[at] = (0xC0 | (scalar >> 6)) as u8;
        output[at + 1] = (0x80 | (scalar & 0x3F)) as u8;
    } else if width == 3 {
        output[at] = (0xE0 | (scalar >> 12)) as u8;
        output[at + 1] = (0x80 | ((scalar >> 6) & 0x3F)) as u8;
        output[at + 2] = (0x80 | (scalar & 0x3F)) as u8;
    } else {
        output[at] = (0xF0 | (scalar >> 18)) as u8;
        output[at + 1] = (0x80 | ((scalar >> 12) & 0x3F)) as u8;
        output[at + 2] = (0x80 | ((scalar >> 6) & 0x3F)) as u8;
        output[at + 3] = (0x80 | (scalar & 0x3F)) as u8;
    }
    Ok(at + width)
}
