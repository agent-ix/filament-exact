// SPDX-License-Identifier: AGPL-3.0-or-later
//! QSpec-FR-141 text: validated UTF-8 payloads, the six text profiles, bounded
//! `Text[min,max; profile]` admission and metered comparison.
//!
//! Normalization uses exactly the Unicode 17.0.0 data selected by
//! `filament.value.text.unicode-17.0.0/v1`. The build refuses any other
//! `unicode-normalization` table version. No locale, case folding, collation
//! or grapheme segmentation is applied.
//!
//! Decoding a source-lexer literal spelling's escapes is a source-stage
//! concern, not a value concern, so it is not here: the caller decodes a
//! literal's escapes before handing this crate the resulting scalar sequence
//! via [`TextPayload::from_utf8`]. [`TextProvenance::SourceLiteral`] is still
//! directly constructible: recording that a payload came from a source
//! literal, and which one, is a kernel-observable fact.
//! [`TextPayload::from_source_literal`] tags an already-decoded `text` with
//! `SourceLiteral` provenance -- infallible, with no JSON dependency in this
//! crate.
//!
//! [`TextProfile::length`], [`TextProfile::order`], [`TextType::admits`] and
//! [`NormalizationForm::apply`] are `pub`. Each is a pure predicate or
//! streaming decode over an already-retained/admitted sequence; none charges
//! or materializes anything unmetered, so exposing them exposes no
//! unmetered-arithmetic risk. `apply` returns `impl Iterator<Item = char>`, not
//! its concrete `Normalized` enum: that enum stays private to this module,
//! so `unicode_normalization`'s own `Recompositions`/`Decompositions` types
//! never appear in this crate's public API.

use alloc::{boxed::Box, string::String};
use core::cmp::Ordering;
use core::str::Chars;
use ix_trace_rs::implements;

use unicode_normalization::{Decompositions, Recompositions, UnicodeNormalization};

use crate::bounds::{Bounds, LimitKind, SizeChecks, length_amount};
use crate::comparison::{ComparisonOperator, IllTyped, IllTypedCause};
use crate::outcome::{Outcome, Refusal, Stop};
use crate::reservation::ReservationDenied;

/// A caller reservation denied text storage or the allocator refused an
/// admitted String buffer.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, thiserror::Error)]
pub enum TextReservationError {
    /// The caller's reservation refused a buffer request.
    #[error("text storage reservation denied")]
    Denied,
    /// The allocator refused a buffer after the reservation admitted it.
    #[error("text allocation of {requested} bytes failed")]
    Allocation {
        /// Full String capacity requested, or `usize::MAX` if it overflows.
        requested: usize,
    },
}

impl From<ReservationDenied> for TextReservationError {
    fn from(_: ReservationDenied) -> Self {
        Self::Denied
    }
}

/// A UTF-8 payload failed validation or its owned storage was refused.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, thiserror::Error)]
pub enum TextPayloadError {
    /// Input bytes are not valid UTF-8.
    #[error(transparent)]
    InvalidUtf8(#[from] InvalidUtf8),
    /// Valid input could not obtain owned storage.
    #[error(transparent)]
    Reservation(#[from] TextReservationError),
}

/// Definition identity of the normalization tables.
pub const UNICODE_TEXT_DEFINITION: &str = "filament.value.text.unicode-17.0.0/v1";

/// Unicode version the normalization tables implement.
pub const UNICODE_VERSION: (u8, u8, u8) = (17, 0, 0);

const _: () = assert!(
    matches!(unicode_normalization::UNICODE_VERSION, (17, 0, 0)),
    "filament.value.text.unicode-17.0.0/v1 requires Unicode 17.0.0 normalization tables"
);

/// A valid UTF-8 scalar has exactly one byte that is not a continuation byte.
/// Callers pass `&str`, so every byte sequence counted here is validated UTF-8.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn scalar_count(text: &str) -> usize {
    crate::value_traversal::permitting(|traversal| scalar_count_with_traversal(text, traversal))
}

#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn scalar_count_with_traversal<E>(
    text: &str,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<usize, crate::OperationError<E>> {
    let mut scalars = text.chars();
    let mut count = 0;
    loop {
        // One UTF8 scalar decode consumes at most four bytes.
        traversal.checkpoint(count)?;
        if scalars.next().is_none() {
            return Ok(count);
        }
        count += 1;
    }
}

/// One QSpec-FR-141 text profile.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum TextProfile {
    /// Decoded scalar sequence without normalization.
    UnicodeScalars,
    /// Unicode Normalization Form C.
    Nfc,
    /// Unicode Normalization Form D.
    Nfd,
    /// Unicode Normalization Form KC.
    Nfkc,
    /// Unicode Normalization Form KD.
    Nfkd,
    /// The admitted UTF-8 payload bytes.
    BinaryUtf8,
}

impl TextProfile {
    /// Every profile in QSpec-FR-141 order.
    pub const ALL: [Self; 6] = [
        Self::UnicodeScalars,
        Self::Nfc,
        Self::Nfd,
        Self::Nfkc,
        Self::Nfkd,
        Self::BinaryUtf8,
    ];

    /// Normative spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UnicodeScalars => "unicode-scalars",
            Self::Nfc => "nfc",
            Self::Nfd => "nfd",
            Self::Nfkc => "nfkc",
            Self::Nfkd => "nfkd",
            Self::BinaryUtf8 => "binary-utf8",
        }
    }

    /// Resolve a normative spelling.
    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|profile| profile.as_str() == code)
    }

    /// The normalization form this profile applies, if any.
    pub fn normalization(self) -> Option<NormalizationForm> {
        match self {
            Self::Nfc => Some(NormalizationForm::Nfc),
            Self::Nfd => Some(NormalizationForm::Nfd),
            Self::Nfkc => Some(NormalizationForm::Nfkc),
            Self::Nfkd => Some(NormalizationForm::Nfkd),
            Self::UnicodeScalars | Self::BinaryUtf8 => None,
        }
    }

    /// The Unicode table definition a normalizing profile evaluates under.
    pub fn table_definition(self) -> Option<&'static str> {
        self.normalization().map(|_| UNICODE_TEXT_DEFINITION)
    }

    /// Profile length of a retained sequence: bytes for `binary-utf8`, scalars
    /// otherwise, counted on the retained (normalized) sequence. A profile
    /// without normalization admits the retained bytes against the text-input
    /// limit; a normalizing profile admits each retained scalar against the
    /// normalized-scalar limit while counting. The count polls cancellation.
    #[implements("FR-418-AC-28")]
    pub fn length(self, retained: &str, bounds: &crate::Bounds) -> Result<u64, crate::Stop> {
        crate::value_traversal::scalar(bounds, |traversal| {
            crate::operation_result::split((|| {
                if self.normalization().is_some() {
                    let mut normalized = 0;
                    for (index, _) in retained.chars().enumerate() {
                        traversal.checkpoint(index)?;
                        normalized += 1;
                        bounds.check(crate::LimitKind::NormalizedScalars, normalized)?;
                    }
                    return Ok(normalized);
                }
                bounds.check(
                    crate::LimitKind::TextInputBytes,
                    length_amount(retained.len()),
                )?;
                Ok(self.length_with_traversal(retained, traversal)?)
            })())
        })
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn length_with_traversal<E>(
        self,
        retained: &str,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<u64, crate::OperationError<E>> {
        let count = match self {
            Self::BinaryUtf8 => retained.len(),
            Self::UnicodeScalars | Self::Nfc | Self::Nfd | Self::Nfkc | Self::Nfkd => {
                scalar_count_with_traversal(retained, traversal)?
            }
        };
        Ok(length_amount(count))
    }

    /// `pub`, not `fn`-private: a caller's own text comparison calls it
    /// directly, the same reasoning as
    /// [`Self::length`] above.
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub(crate) fn order(self, left: &str, right: &str) -> Ordering {
        crate::value_traversal::permitting(|traversal| {
            self.order_with_traversal(left, right, traversal)
        })
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn order_with_traversal<E>(
        self,
        left: &str,
        right: &str,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Ordering, crate::OperationError<E>> {
        match self {
            Self::BinaryUtf8 => traversal.bytes(left.as_bytes(), right.as_bytes()),
            Self::UnicodeScalars | Self::Nfc | Self::Nfd | Self::Nfkc | Self::Nfkd => {
                let (mut left, mut right) = (left.chars(), right.chars());
                let mut index = 0usize;
                loop {
                    traversal.checkpoint(index)?;
                    let order = left.next().cmp(&right.next());
                    if order.is_ne() {
                        return Ok(order);
                    }
                    if left.as_str().is_empty() && right.as_str().is_empty() {
                        return Ok(Ordering::Equal);
                    }
                    index = index.saturating_add(1);
                }
            }
        }
    }
}

/// A Unicode normalization form.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum NormalizationForm {
    /// Canonical decomposition then canonical composition.
    Nfc,
    /// Canonical decomposition.
    Nfd,
    /// Compatibility decomposition then canonical composition.
    Nfkc,
    /// Compatibility decomposition.
    Nfkd,
}

impl NormalizationForm {
    /// Stream the normalized scalars of `text`.
    ///
    /// `pub`, not `pub(crate)`: a caller's own text preparation, which
    /// returns its own outcome type, calls it directly rather than reimplementing
    /// Unicode normalization dispatch. This streams already-decoded scalars
    /// and charges nothing itself, so widening it exposes no unmetered
    /// materialization.
    pub(crate) fn apply(self, text: &str) -> impl Iterator<Item = char> + '_ {
        match self {
            Self::Nfc => Normalized::Composed(text.nfc()),
            Self::Nfd => Normalized::Decomposed(text.nfd()),
            Self::Nfkc => Normalized::Composed(text.nfkc()),
            Self::Nfkd => Normalized::Decomposed(text.nfkd()),
        }
    }
}

/// A streaming normalization of one scalar sequence: the concrete type
/// behind [`NormalizationForm::apply`]'s `impl Iterator` return, kept
/// private so `unicode_normalization`'s own iterator types never appear in
/// this crate's public API.
enum Normalized<'a> {
    /// A composing normalization form (NFC or NFKC).
    Composed(Recompositions<Chars<'a>>),
    /// A decomposing normalization form (NFD or NFKD).
    Decomposed(Decompositions<Chars<'a>>),
}

impl Iterator for Normalized<'_> {
    type Item = char;

    fn next(&mut self) -> Option<char> {
        match self {
            Self::Composed(scalars) => scalars.next(),
            Self::Decomposed(scalars) => scalars.next(),
        }
    }
}

/// Why parts were not admitted: the closed causes of the constructors that
/// take an already-admitted payload and retained sequence.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum TextNotAdmittedCause {
    /// The retained sequence is not the retained sequence of the payload.
    RetainedNotNormalForm,
    /// The profile length of the retained sequence is outside the type.
    LengthOutOfDomain,
}

/// Declared `Text[min,max; profile]` bounds are empty.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, thiserror::Error)]
#[error("text bounds [{min}, {max}] are empty")]
pub struct EmptyTextBounds {
    /// Declared minimum length.
    pub min: u64,
    /// Declared maximum length.
    pub max: u64,
}

/// A bounded text type `Text[min,max; profile]`. No unbounded text type exists.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct TextType {
    min: u64,
    max: u64,
    profile: TextProfile,
}

impl TextType {
    /// Declare inclusive length bounds under `profile`.
    pub fn new(min: u64, max: u64, profile: TextProfile) -> Result<Self, EmptyTextBounds> {
        if min > max {
            return Err(EmptyTextBounds { min, max });
        }
        Ok(Self { min, max, profile })
    }

    /// Inclusive minimum profile length.
    pub fn min(&self) -> u64 {
        self.min
    }

    /// Inclusive maximum profile length.
    pub fn max(&self) -> u64 {
        self.max
    }

    /// Selected profile.
    pub fn profile(&self) -> TextProfile {
        self.profile
    }

    /// `pub`, not `fn`-private: a caller's own length check calls it
    /// directly, the same reasoning as
    /// [`TextProfile::length`].
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub(crate) fn admits(&self, retained: &str) -> bool {
        crate::value_traversal::permitting(|traversal| {
            self.admits_with_traversal(retained, traversal)
        })
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn admits_with_traversal<E>(
        &self,
        retained: &str,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<bool, crate::OperationError<E>> {
        let length = self.profile.length_with_traversal(retained, traversal)?;
        Ok((self.min..=self.max).contains(&length))
    }
}

/// Bytes presented at the UTF-8 reader boundary are not valid UTF-8.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, thiserror::Error)]
#[error("invalid UTF-8 after {valid_up_to} valid bytes")]
pub struct InvalidUtf8 {
    /// Length of the longest valid prefix.
    pub valid_up_to: usize,
}

/// Runtime bytes could not become a bounded text payload.
#[derive(Debug, thiserror::Error)]
pub enum TextInputError {
    /// Input bytes failed UTF-8 validation.
    #[error(transparent)]
    InvalidUtf8(#[from] InvalidUtf8),
    /// Cancellation, a value limit, or storage stopped construction.
    #[error("text construction stopped: {0:?}")]
    Stopped(Stop),
}

/// Where a payload came from. Provenance never participates in text value
/// comparison.
#[derive(Debug, Eq, Hash, PartialEq)]
pub enum TextProvenance {
    /// A source literal with its exact quoted spelling.
    SourceLiteral(Box<str>),
    /// Validated runtime payload bytes.
    Runtime,
}

/// A validated text payload: the canonical UTF-8 encoding of a Unicode scalar
/// sequence plus its provenance.
#[derive(Debug, Eq, Hash, PartialEq)]
pub struct TextPayload {
    text: String,
    provenance: TextProvenance,
}

impl TextPayload {
    /// Validate runtime UTF-8 bytes and retain the payload under caller-owned bounds and storage.
    /// Invalid UTF-8 is refused before making a storage reservation.
    #[implements("FR-417-AC-1")]
    pub fn from_utf8(
        bytes: &[u8],
        bounds: &Bounds,
        _storage: &crate::StorageBudget,
    ) -> Result<crate::StorageBox<Self>, TextInputError> {
        bounds
            .check(LimitKind::TextInputBytes, length_amount(bytes.len()))
            .map_err(TextInputError::Stopped)?;
        let mut offset = 0;
        let mut scalars = 0;
        while offset < bytes.len() {
            let chunk = utf8_chunk(&bytes[offset..]).map_err(|error| InvalidUtf8 {
                valid_up_to: offset + error.valid_up_to,
            });
            if offset != 0 {
                bounds.poll().map_err(TextInputError::Stopped)?;
            }
            let chunk = chunk?;
            scalars += length_amount(chunk.chars().count());
            offset += chunk.len();
        }
        bounds
            .check(LimitKind::TextScalars, scalars)
            .map_err(TextInputError::Stopped)?;

        let mut text = String::new();
        if !bytes.is_empty() {
            text.try_reserve_exact(bytes.len()).map_err(|_| {
                TextInputError::Stopped(Stop::Physical(crate::PhysicalStop::Allocation {
                    requested_bytes: bytes.len(),
                }))
            })?;
            let mut remaining = bytes;
            let mut copied = 0_usize;
            while !remaining.is_empty() {
                if copied != 0 {
                    bounds.poll().map_err(TextInputError::Stopped)?;
                }
                let chunk = utf8_chunk(remaining).expect("the immutable bytes were validated");
                text.push_str(chunk);
                remaining = &remaining[chunk.len()..];
                copied += 1;
            }
        }
        crate::StorageBox::try_unowned(Self {
            text,
            provenance: TextProvenance::Runtime,
        })
        .map_err(TextInputError::Stopped)
    }

    /// Copy already-decoded UTF-8 with its optional source spelling under live admission.
    pub fn construct(
        text: &str,
        source_spelling: Option<&str>,
        bounds: &Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<crate::StorageBox<Self>, Stop> {
        crate::value_traversal::bounded(bounds, storage, |context| {
            crate::operation_result::split((|| {
                bounds.check(LimitKind::TextInputBytes, crate::length_amount(text.len()))?;
                let mut scalars = 0;
                for (index, _) in text.chars().enumerate() {
                    if index != 0 && index % 256 == 0 {
                        bounds.poll()?;
                    }
                    scalars += 1;
                    bounds.check(LimitKind::TextScalars, scalars)?;
                }
                let size = text
                    .len()
                    .checked_add(source_spelling.map_or(0, str::len))
                    .ok_or(crate::OperationError::Capacity {
                        requested: usize::MAX,
                    })?;
                let lease = if size > 256 {
                    context.workspace(size, 1)?
                } else {
                    None
                };
                let text = crate::identity_copy::copy_text_controlled(
                    text,
                    context,
                    crate::ValueRetention::Kept,
                )?;
                let provenance = if let Some(spelling) = source_spelling {
                    TextProvenance::SourceLiteral(
                        crate::identity_copy::copy_text_controlled(
                            spelling,
                            context,
                            crate::ValueRetention::Kept,
                        )?
                        .into_boxed_str(),
                    )
                } else {
                    TextProvenance::Runtime
                };
                let payload = Self { text, provenance };
                if size > 256 {
                    Ok(context.boxed_with_storage(payload, lease)?)
                } else {
                    Ok(crate::StorageBox::try_unowned(payload)?)
                }
            })())
        })
    }

    /// Copy a payload with its provenance and live allocation owner.
    pub fn checked_copy(
        &self,
        bounds: &Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<crate::StorageBox<Self>, Stop> {
        if self.text.len() <= 256 {
            bounds.check(LimitKind::TextInputBytes, length_amount(self.text.len()))?;
            bounds.check(
                LimitKind::TextScalars,
                length_amount(scalar_count(&self.text)),
            )?;
            let text = copy_small_text(&self.text)?;
            let provenance = match &self.provenance {
                TextProvenance::Runtime => TextProvenance::Runtime,
                TextProvenance::SourceLiteral(spelling) if spelling.len() <= 256 => {
                    TextProvenance::SourceLiteral(copy_small_text(spelling)?.into_boxed_str())
                }
                TextProvenance::SourceLiteral(spelling) => {
                    return Self::construct(&self.text, Some(spelling), bounds, storage);
                }
            };
            return crate::StorageBox::try_unowned(Self { text, provenance });
        }
        let source = match &self.provenance {
            TextProvenance::Runtime => None,
            TextProvenance::SourceLiteral(spelling) => Some(spelling.as_ref()),
        };
        Self::construct(&self.text, source, bounds, storage)
    }
}

fn copy_small_text(text: &str) -> Result<String, Stop> {
    let mut copy = String::new();
    copy.try_reserve_exact(text.len()).map_err(|_| {
        Stop::Physical(crate::PhysicalStop::Allocation {
            requested_bytes: text.len(),
        })
    })?;
    copy.push_str(text);
    Ok(copy)
}

impl TextPayload {
    /// Read runtime payload bytes; invalid UTF-8 refuses before any profile.
    pub(crate) fn from_utf8_unbounded(bytes: &[u8]) -> Result<Self, InvalidUtf8> {
        let text = parse_utf8(bytes)?;
        Ok(Self {
            text: String::from(text),
            provenance: TextProvenance::Runtime,
        })
    }

    /// An already-decoded scalar sequence tagged with the exact source
    /// literal `spelling` it came from.
    ///
    /// Decoding a source-lexer literal's escapes (JSON string
    /// grammar) stays a source-stage concern, per this module's own
    /// doc -- this constructor takes the already-decoded `text`, so no
    /// decode step or fallible path exists here. A caller calls this after it validates and decodes a literal's escapes
    /// itself.
    pub(crate) fn from_source_literal(
        text: impl Into<Box<str>>,
        spelling: impl Into<Box<str>>,
    ) -> Self {
        let text: Box<str> = text.into();
        Self {
            text: String::from(text),
            provenance: TextProvenance::SourceLiteral(spelling.into()),
        }
    }

    /// The payload bytes.
    pub fn bytes(&self) -> &[u8] {
        self.text.as_bytes()
    }

    /// The decoded scalar sequence.
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// Source or runtime provenance.
    pub fn provenance(&self) -> &TextProvenance {
        &self.provenance
    }

    #[implements("FR-379-AC-8")]
    pub(crate) fn retained_bytes(&self) -> usize {
        self.text.capacity().saturating_add(match &self.provenance {
            TextProvenance::SourceLiteral(spelling) => spelling.len(),
            TextProvenance::Runtime => 0,
        })
    }
}

fn parse_utf8(bytes: &[u8]) -> Result<&str, InvalidUtf8> {
    core::str::from_utf8(bytes).map_err(|error| InvalidUtf8 {
        valid_up_to: error.valid_up_to(),
    })
}

/// Validate at most 256 bytes, keeping a partial scalar for the next chunk.
fn utf8_chunk(bytes: &[u8]) -> Result<&str, InvalidUtf8> {
    let end = bytes.len().min(256);
    match core::str::from_utf8(&bytes[..end]) {
        Ok(text) => Ok(text),
        Err(error) if error.error_len().is_none() && end < bytes.len() => {
            parse_utf8(&bytes[..error.valid_up_to()])
        }
        Err(error) => Err(InvalidUtf8 {
            valid_up_to: error.valid_up_to(),
        }),
    }
}

/// A completed text value of one [`TextType`].
#[derive(Debug)]
pub struct Text {
    text_type: TextType,
    payload: TextPayload,
    retained: Option<String>,
    _storage: Option<crate::StorageLease>,
}

impl Text {
    #[cfg(kani)]
    pub(crate) fn proof_scalar(value: &str) -> Self {
        assert!(value == "a" || value == "b");
        Self {
            text_type: TextType::new(1, 1, TextProfile::UnicodeScalars).unwrap(),
            payload: TextPayload::from_source_literal(value, value),
            retained: None,
            _storage: None,
        }
    }

    /// The declared type.
    pub fn text_type(&self) -> &TextType {
        &self.text_type
    }

    /// The original admitted payload and its provenance.
    pub fn payload(&self) -> &TextPayload {
        &self.payload
    }

    /// The retained sequence: normalized under a normalizing profile, the
    /// payload otherwise.

    pub fn retained(&self) -> &str {
        self.retained_storage()
            .unwrap_or_else(|| self.payload.as_str())
    }

    /// The actual separately owned retained buffer, when present. None means
    /// the retained sequence aliases the payload. Profile and content do not
    /// establish this ownership distinction.

    pub fn retained_storage(&self) -> Option<&str> {
        self.retained.as_deref()
    }

    #[implements("FR-379-AC-8")]
    pub(crate) fn retained_bytes(&self) -> usize {
        self.payload
            .retained_bytes()
            .saturating_add(self.retained.as_ref().map_or(0, String::capacity))
    }
}

/// Admit `payload` into `text_type` under `bounded execution`.
pub fn admit_text(
    payload: &TextPayload,
    text_type: &TextType,
    bounds: &Bounds,
    storage: &crate::StorageBudget,
) -> Outcome<Text> {
    crate::value_traversal::bounded(bounds, storage, |traversal| {
        crate::operation_result::finish(admit(payload, text_type, bounds, traversal))
    })
}

/// Order two borrowed byte strings lexicographically; a proper prefix orders
/// first. Each operand's length is admitted against `text_input_bytes`
/// before comparing, cancellation is polled for every compared byte, and
/// nothing is allocated.
#[implements("FR-418-AC-31")]
pub fn compare_bytes(left: &[u8], right: &[u8], bounds: &Bounds) -> Result<Ordering, Stop> {
    bounds.poll()?;
    for operand in [left, right] {
        bounds.check(LimitKind::TextInputBytes, length_amount(operand.len()))?;
    }
    crate::value_traversal::scalar(bounds, |traversal| traversal.bytes(left, right).map(Ok))
}

/// Construct a runtime Text literal using the original caller's mechanical
/// traversal policy. This constructs a value without scalar evaluation charges;
/// Bounds-taking admission and comparison retain their original accounting.
///
/// # Errors
///
/// Returns the original policy error, native capacity failure or allocation
/// failure. Length-domain refusal remains an inner semantic [`Outcome`].
#[implements("FR-417-AC-5", "FR-418-AC-17")]
pub fn text_from_str(
    text: &str,
    text_type: &TextType,
    bounds: &Bounds,
    storage: &crate::StorageBudget,
) -> Outcome<Text> {
    crate::value_traversal::bounded(bounds, storage, |traversal| {
        crate::operation_result::finish(construct_text_with_traversal(
            text, text_type, bounds, traversal,
        ))
    })
}

#[implements("FR-417-AC-5", "FR-417-AC-6", "FR-418-AC-13")]
fn construct_text_with_traversal<E>(
    text: &str,
    text_type: &TextType,
    bounds: &Bounds,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<Text, crate::operation_result::Failure<E>> {
    bounds.check(LimitKind::TextInputBytes, length_amount(text.len()))?;
    let mut payload_lease = if text.len() > 256 {
        traversal.workspace(text.len(), 1)?
    } else {
        None
    };
    let payload = TextPayload {
        text: crate::identity_copy::copy_text_controlled(
            text,
            traversal,
            crate::ValueRetention::Kept,
        )?,
        provenance: TextProvenance::Runtime,
    };
    let PreparedText {
        sequences: [retained],
        lease,
    } = prepare_selected_with_traversal(
        text_type.profile,
        [&payload],
        Some(text_type),
        Some(bounds),
        traversal,
        TextPreparation::BorrowNonnormal,
    )?;
    if let Some(lease) = lease {
        if let Some(payload) = &mut payload_lease {
            payload
                .merge(lease)
                .expect("the same storage owner covers the text payload and retained buffer");
        } else {
            payload_lease = Some(lease);
        }
    }
    Ok(Text {
        text_type: *text_type,
        payload,
        retained,
        _storage: payload_lease,
    })
}

/// Compare two text values. Operands of different profiles are ill-typed and
/// consume nothing.
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-12")]
pub fn compare_text(
    operator: ComparisonOperator,
    left: &Text,
    right: &Text,
    bounds: &Bounds,
    storage: &crate::StorageBudget,
) -> Result<Outcome<bool>, IllTyped> {
    crate::value_traversal::bounded(bounds, storage, |traversal| {
        compare_text_with_traversal(operator, left, right, bounds, traversal)
    })
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-12")]
fn compare_text_with_traversal<E>(
    operator: ComparisonOperator,
    left: &Text,
    right: &Text,
    bounds: &Bounds,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<Result<Outcome<bool>, IllTyped>, crate::OperationError<E>> {
    let profile = left.text_type.profile;
    if profile != right.text_type.profile {
        return Ok(Err(IllTyped {
            cause: IllTypedCause::DistinctTextProfiles,
        }));
    }
    crate::operation_result::finish((|| {
        compare(
            operator,
            profile,
            [&left.payload, &right.payload],
            bounds,
            traversal,
        )
    })())
    .map(Ok)
}

fn admit<E>(
    payload: &TextPayload,
    text_type: &TextType,
    bounds: &Bounds,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<Text, crate::operation_result::Failure<E>> {
    let ([retained], mut lease) = prepare_with_traversal(
        text_type.profile,
        [payload],
        Some(text_type),
        bounds,
        traversal,
    )?;
    if payload.retained_bytes() > 256 {
        traversal.grow_workspace(&mut lease, payload.retained_bytes())?;
    }
    let payload = payload.copy_with_traversal(traversal)?;
    Ok(Text {
        text_type: *text_type,
        payload,
        retained: Some(retained),
        _storage: lease,
    })
}

fn compare<E>(
    operator: ComparisonOperator,
    profile: TextProfile,
    payloads: [&TextPayload; 2],
    bounds: &Bounds,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<bool, crate::operation_result::Failure<E>> {
    let ([left, right], _lease) =
        prepare_with_traversal(profile, payloads, None, bounds, traversal)?;
    let ordering = profile.order_with_traversal(&left, &right, traversal)?;
    Ok(operator.holds(ordering))
}

/// SizeChecks `text.input-bytes` and `text.decode-scalars`, then (for a normalizing
/// profile) `text.normalize-input` and one `text.normalize-output` before each
/// emitted scalar across all operands.
///
/// An admission's length bound refuses as soon as its profile length is
/// known: after `text.input-bytes` for `binary-utf8`, after
/// `text.decode-scalars` for `unicode-scalars`, and after every
/// `text.normalize-output` for a normalizing profile; always before
/// `text.result-retain`.
#[implements("FR-418-AC-9")]
fn prepare_with_traversal<const N: usize, E>(
    profile: TextProfile,
    payloads: [&TextPayload; N],
    bound: Option<&TextType>,
    bounds: &Bounds,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<([String; N], Option<crate::StorageLease>), crate::operation_result::Failure<E>> {
    let PreparedText { sequences, lease } = prepare_selected_with_traversal(
        profile,
        payloads,
        bound,
        Some(bounds),
        traversal,
        TextPreparation::Copy,
    )?;
    Ok((
        sequences.map(|sequence| sequence.expect("copying preparation owns each sequence")),
        lease,
    ))
}

struct PreparedText<const N: usize> {
    sequences: [Option<String>; N],
    lease: Option<crate::StorageLease>,
}

#[derive(Clone, Copy)]
enum TextPreparation {
    Copy,
    BorrowNonnormal,
}

#[implements(
    "FR-418-AC-2",
    "FR-418-AC-9",
    "FR-418-AC-12",
    "FR-417-AC-5",
    "FR-417-AC-6",
    "FR-418-AC-13",
    "FR-418-AC-21"
)]
fn prepare_selected_with_traversal<const N: usize, E>(
    profile: TextProfile,
    payloads: [&TextPayload; N],
    bound: Option<&TextType>,
    bounds: Option<&Bounds>,
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
    preparation: TextPreparation,
) -> Result<PreparedText<N>, crate::operation_result::Failure<E>> {
    let inputs = payloads.map(TextPayload::as_str);
    for input in inputs {
        if let Some(bounds) = bounds {
            bounds.check(LimitKind::TextInputBytes, length_amount(input.len()))?;
            bounds.check(LimitKind::ValueOccurrences, 1)?;
        }
    }
    for input in inputs {
        let mut count = 0_u64;
        for (index, _) in input.chars().enumerate() {
            traversal.checkpoint(index)?;
            count += 1;
            if let Some(bounds) = bounds {
                bounds.check(LimitKind::TextScalars, count)?;
            }
        }
    }
    if profile == TextProfile::BinaryUtf8 {
        check_length_with_traversal(bound, &inputs, traversal)?;
    }
    let mut lease = None;
    let mut sequences = payloads.map(|_| None);
    let Some(form) = profile.normalization() else {
        if profile == TextProfile::UnicodeScalars {
            check_length_with_traversal(bound, &inputs, traversal)?;
        }
        if let TextPreparation::Copy = preparation {
            for (input, sequence) in inputs.iter().zip(sequences.iter_mut()) {
                *sequence = Some(crate::identity_copy::copy_text_controlled(
                    input,
                    traversal,
                    crate::ValueRetention::Temporary,
                )?);
            }
        }
        return Ok(PreparedText { sequences, lease });
    };
    for (input, prepared) in inputs.iter().zip(sequences.iter_mut()) {
        *prepared = Some(String::new());
        let sequence = prepared.as_mut().expect("normalization owns its output");
        let scalars = crate::native_text::normalize_with_traversal(form, input, traversal)
            .map_err(|failure| match failure {
                crate::native_text::NormalizeFailure::Access(error) => error,
                crate::native_text::NormalizeFailure::Refusal(
                    crate::native_text::NormalizeRefusal::ExceedsCapacity,
                ) => unreachable!("the builder normalization workspace grows dynamically"),
                crate::native_text::NormalizeFailure::Refusal(
                    crate::native_text::NormalizeRefusal::InvalidUtf8,
                ) => unreachable!("the builder normalization input is already valid UTF-8"),
                crate::native_text::NormalizeFailure::Refusal(
                    crate::native_text::NormalizeRefusal::LengthAboveCapacity,
                ) => unreachable!("the builder normalization input has no fixed capacity"),
            })?;
        if let Some(bounds) = bounds {
            bounds.check(LimitKind::NormalizedScalars, length_amount(scalars.len()))?;
        }
        let mut bytes = 0_usize;
        for (index, normalized) in scalars.iter().enumerate() {
            traversal.checkpoint(index)?;
            let scalar = char::from_u32(normalized.scalar)
                .expect("the Exact normalization tables contain valid Unicode scalars");
            bytes =
                bytes
                    .checked_add(scalar.len_utf8())
                    .ok_or(crate::IdentityCopyError::Capacity {
                        requested: usize::MAX,
                    })?;
        }
        if bytes > 256 && matches!(preparation, TextPreparation::BorrowNonnormal) {
            traversal.grow_workspace(&mut lease, bytes)?;
        }
        traversal.block(bytes)?;
        sequence
            .try_reserve_exact(bytes)
            .map_err(|_| crate::IdentityCopyError::Allocation { requested: bytes })?;
        for (index, normalized) in scalars.iter().enumerate() {
            traversal.checkpoint(index)?;
            let scalar = char::from_u32(normalized.scalar)
                .expect("the Exact normalization tables contain valid Unicode scalars");
            sequence.push(scalar);
        }
    }
    check_length_with_traversal(
        bound,
        &sequences
            .each_ref()
            .map(|sequence| sequence.as_deref().expect("normalization owns its output")),
        traversal,
    )?;
    Ok(PreparedText { sequences, lease })
}

/// Refuse a retained sequence outside an admission's declared length bounds.
#[implements("FR-418-AC-2", "FR-418-AC-9")]
fn check_length_with_traversal<E>(
    bound: Option<&TextType>,
    sequences: &[&str],
    traversal: &mut crate::value_traversal::Traversal<'_, E>,
) -> Result<(), crate::operation_result::Failure<E>> {
    if let Some(text_type) = bound {
        for sequence in sequences {
            if !text_type.admits_with_traversal(sequence, traversal)? {
                return Err(Stop::Semantic(crate::SemanticStop::Refused(
                    Refusal::TextLengthOutOfDomain { target: *text_type },
                ))
                .into());
            }
        }
    }
    Ok(())
}

impl TextProvenance {
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub(crate) fn clone(&self) -> Self {
        crate::value_traversal::permitting(|traversal| self.copy_with_traversal(traversal))
    }
}

#[cfg(any(test, kani))]
impl Clone for TextProvenance {
    fn clone(&self) -> Self {
        TextProvenance::clone(self)
    }
}
impl TextProvenance {
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn copy_with_traversal<E>(
        &self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Self, crate::OperationError<E>> {
        Ok(match self {
            Self::Runtime => Self::Runtime,
            Self::SourceLiteral(spelling) => {
                let copied = crate::identity_copy::copy_text_controlled(
                    spelling,
                    traversal,
                    crate::ValueRetention::Kept,
                )?;
                // The shared copy owner creates an exact-capacity standard
                // String. Its Box conversion moves that same byte allocation.
                Self::SourceLiteral(copied.into_boxed_str())
            }
        })
    }
}
impl TextPayload {
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub(crate) fn clone(&self) -> Self {
        crate::value_traversal::permitting(|traversal| self.copy_with_traversal(traversal))
    }
}

#[cfg(any(test, kani))]
impl Clone for TextPayload {
    fn clone(&self) -> Self {
        TextPayload::clone(self)
    }
}
impl TextPayload {
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn copy_with_traversal<E>(
        &self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Self, crate::OperationError<E>> {
        let text = crate::identity_copy::copy_text_controlled(
            &self.text,
            traversal,
            crate::ValueRetention::Kept,
        )?;
        let provenance = self.provenance.copy_with_traversal(traversal)?;
        Ok(Self { text, provenance })
    }
}
impl Text {
    /// Copy the admitted payload under the caller's live owner and cancellation.
    pub fn checked_copy(
        &self,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        crate::value_traversal::bounded(bounds, storage, |context| {
            crate::operation_result::split((|| {
                bounds.check(
                    crate::LimitKind::TextInputBytes,
                    crate::length_amount(self.payload().bytes().len()),
                )?;
                let mut scalars = 0;
                for (index, _) in self.payload().as_str().chars().enumerate() {
                    if index != 0 && index % 256 == 0 {
                        bounds.poll()?;
                    }
                    scalars += 1;
                    bounds.check(crate::LimitKind::TextScalars, scalars)?;
                }
                if self.text_type().profile().normalization().is_some() {
                    let mut normalized = 0;
                    for (index, _) in self.retained().chars().enumerate() {
                        if index != 0 && index % 256 == 0 {
                            bounds.poll()?;
                        }
                        normalized += 1;
                        bounds.check(crate::LimitKind::NormalizedScalars, normalized)?;
                    }
                }
                bounds.check(crate::LimitKind::ValueOccurrences, 1)?;
                Ok(self.copy_with_traversal(context)?)
            })())
        })
    }
}

impl Text {
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub(crate) fn clone(&self) -> Self {
        crate::value_traversal::permitting(|traversal| self.copy_with_traversal(traversal))
    }
}

#[cfg(any(test, kani))]
impl Clone for Text {
    fn clone(&self) -> Self {
        Text::clone(self)
    }
}
impl Text {
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub(crate) fn copy_with_traversal<E>(
        &self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Self, crate::OperationError<E>> {
        let text_type = self.text_type;
        let payload = self.payload.copy_with_traversal(traversal)?;
        let retained = match &self.retained {
            Some(text) => Some(crate::identity_copy::copy_text_controlled(
                text,
                traversal,
                crate::ValueRetention::Kept,
            )?),
            None => None,
        };
        Ok(Self {
            text_type,
            payload,
            retained,
            _storage: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use alloc::borrow::ToOwned;

    use super::*;
    use crate::ValueLimits;
    use alloc::vec::Vec;
    use ix_trace_rs::trace;

    fn generous_meter() -> Bounds {
        Bounds::new(
            ValueLimits {
                integer_bits: u64::MAX,
                decimal_digits: u64::MAX,
                scale_expansion: u64::MAX,
                text_input_bytes: u64::MAX,
                text_scalars: u64::MAX,
                normalized_scalars: u64::MAX,
                unit_edges: u64::MAX,
                value_occurrences: u64::MAX,
            },
            crate::Cancel::new(),
        )
    }

    #[test]
    fn checked_copy_of_small_text_uses_no_storage_lease_or_entry_poll() {
        let payload = TextPayload::from_utf8_unbounded("short".as_bytes()).unwrap();
        let cancel = crate::Cancel::new();
        cancel.cancel(crate::CancelCause::Requested);
        let bounds = Bounds::new(
            ValueLimits {
                integer_bits: 128,
                decimal_digits: 128,
                scale_expansion: 128,
                text_input_bytes: 5,
                text_scalars: 128,
                normalized_scalars: 128,
                unit_edges: 128,
                value_occurrences: 128,
            },
            cancel,
        );
        let storage = crate::StorageBudget::new(crate::StorageClass::Workspace, 0);
        let copy = payload.checked_copy(&bounds, &storage).unwrap();
        assert_eq!(copy.as_str(), "short");
        assert_eq!(storage.live(), 0);
    }

    #[test]
    #[trace("FR-417-AC-5", "FR-418-AC-13")]
    fn small_text_construction_uses_no_workspace_or_entry_poll() {
        let cancel = crate::Cancel::new();
        cancel.cancel(crate::CancelCause::Requested);
        let bounds = Bounds::new(
            ValueLimits {
                integer_bits: 128,
                decimal_digits: 128,
                scale_expansion: 128,
                text_input_bytes: 8,
                text_scalars: 8,
                normalized_scalars: 8,
                unit_edges: 8,
                value_occurrences: 8,
            },
            cancel,
        );
        let storage = crate::StorageBudget::new(crate::StorageClass::Workspace, 0);
        let text_type = TextType::new(1, 1, TextProfile::UnicodeScalars).unwrap();
        let value = text_from_str("x", &text_type, &bounds, &storage)
            .completed()
            .expect("small text construction needs no workspace");
        assert_eq!(value.retained(), "x");
        let source = TextPayload::construct("x", Some("\\u0078"), &bounds, &storage)
            .expect("small source payload construction needs no workspace");
        assert_eq!(source.as_str(), "x");
        assert_eq!(storage.live(), 0);
    }

    #[test]
    fn small_normalized_text_uses_no_workspace_for_any_profile() {
        let cases = [
            (TextProfile::Nfc, "é", "é"),
            (TextProfile::Nfd, "é", "e\u{301}"),
            (TextProfile::Nfkc, "ﬁ", "fi"),
            (TextProfile::Nfkd, "ﬁ", "fi"),
        ];
        for (profile, input, expected) in cases {
            let cancel = crate::Cancel::new();
            cancel.cancel(crate::CancelCause::Requested);
            let bounds = Bounds::new(
                ValueLimits {
                    integer_bits: 128,
                    decimal_digits: 128,
                    scale_expansion: 128,
                    text_input_bytes: 8,
                    text_scalars: 8,
                    normalized_scalars: 8,
                    unit_edges: 8,
                    value_occurrences: 8,
                },
                cancel,
            );
            let storage = crate::StorageBudget::new(crate::StorageClass::Workspace, 0);
            let text_type = TextType::new(1, 8, profile).unwrap();
            let value = text_from_str(input, &text_type, &bounds, &storage)
                .completed()
                .unwrap_or_else(|| panic!("small {profile:?} normalization should complete"));
            assert_eq!(value.retained(), expected, "{profile:?}");
            assert_eq!(storage.live(), 0, "{profile:?}");
        }
    }

    #[test]
    fn small_normalized_text_keeps_normalized_scalar_bounds_without_workspace() {
        let bounds = Bounds::new(
            ValueLimits {
                integer_bits: 128,
                decimal_digits: 128,
                scale_expansion: 128,
                text_input_bytes: 8,
                text_scalars: 8,
                normalized_scalars: 1,
                unit_edges: 8,
                value_occurrences: 8,
            },
            crate::Cancel::new(),
        );
        let storage = crate::StorageBudget::new(crate::StorageClass::Workspace, 0);
        let text_type = TextType::new(1, 8, TextProfile::Nfd).unwrap();
        assert!(matches!(
            text_from_str("é", &text_type, &bounds, &storage),
            Outcome::Stopped(crate::Stop::ValueLimit {
                limit: LimitKind::NormalizedScalars,
                bound: 1,
                needed: crate::Needed::Exact(2),
            })
        ));
        assert_eq!(storage.live(), 0);
    }

    #[test]
    #[trace("FR-417-AC-5", "FR-418-AC-13")]
    fn large_text_payload_construction_keeps_workspace_admission() {
        let bounds = generous_meter();
        let text = "x".repeat(300);
        let storage = crate::StorageBudget::new(crate::StorageClass::Workspace, 0);
        assert!(matches!(
            TextPayload::construct(&text, None, &bounds, &storage),
            Err(Stop::Physical(crate::PhysicalStop::WorkspaceLimit { .. }))
        ));
        assert_eq!(storage.live(), 0);
    }

    #[test]
    fn checked_copy_of_small_text_preserves_scalar_bounds() {
        let payload = TextPayload::from_utf8_unbounded("é".as_bytes()).unwrap();
        let cancel = crate::Cancel::new();
        cancel.cancel(crate::CancelCause::Requested);
        let bounds = Bounds::new(
            ValueLimits {
                integer_bits: 128,
                decimal_digits: 128,
                scale_expansion: 128,
                text_input_bytes: 2,
                text_scalars: 0,
                normalized_scalars: 128,
                unit_edges: 128,
                value_occurrences: 128,
            },
            cancel,
        );
        let storage = crate::StorageBudget::new(crate::StorageClass::Workspace, 0);
        assert!(matches!(
            payload.checked_copy(&bounds, &storage),
            Err(Stop::ValueLimit {
                limit: LimitKind::TextScalars,
                ..
            })
        ));
    }

    /// a runtime UTF-8 payload within its declared length bounds is
    /// admitted unchanged.
    #[test]
    fn utf8_payload_within_bound_is_admitted() {
        let payload = TextPayload::from_utf8_unbounded("café".as_bytes()).unwrap();
        assert_eq!(payload.as_str(), "café");
        let text_type = TextType::new(0, 10, TextProfile::UnicodeScalars).unwrap();
        let mut meter = generous_meter();
        let outcome = admit_text(
            &payload,
            &text_type,
            &mut meter,
            &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
        );
        let text = outcome.completed().expect("within the declared bound");
        assert_eq!(text.retained(), "café");
    }

    #[test]
    #[trace("FR-417-AC-1")]
    fn bounded_utf8_payload_preserves_typed_input_without_per_value_storage_charge() {
        let meter = generous_meter();
        let storage = crate::StorageBudget::new(crate::StorageClass::Workspace, 0);
        let payload = TextPayload::from_utf8("café".as_bytes(), &meter, &storage).unwrap();
        assert_eq!(payload.as_str(), "café");
        assert_eq!(payload.provenance(), &TextProvenance::Runtime);
        assert_eq!(storage.live(), 0);

        assert!(matches!(
            TextPayload::from_utf8(&[0xff], &meter, &storage),
            Err(TextInputError::InvalidUtf8(_))
        ));
    }

    /// a payload longer than the declared maximum is refused with
    /// `TextLengthOutOfDomain`, never silently truncated.
    #[test]
    fn admit_refuses_past_the_declared_maximum() {
        let payload = TextPayload::from_utf8_unbounded("hello".as_bytes()).unwrap();
        let text_type = TextType::new(0, 3, TextProfile::UnicodeScalars).unwrap();
        let mut meter = generous_meter();
        let outcome = admit_text(
            &payload,
            &text_type,
            &mut meter,
            &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
        );
        assert!(matches!(
            outcome,
            Outcome::Stopped(crate::Stop::Semantic(crate::SemanticStop::Refused(Refusal::TextLengthOutOfDomain { target }))) if target == text_type
        ));
    }

    #[test]
    fn valid_utf8_scalar_count_matches_char_iteration() {
        for input in [
            "",
            "ASCII",
            "é",
            "€",
            "🦀",
            "e\u{301}",
            "🦀e\u{301}€",
            "\u{212B}\u{FB03}",
        ] {
            assert_eq!(scalar_count(input), input.chars().count(), "{input:?}");
            for form in [
                NormalizationForm::Nfc,
                NormalizationForm::Nfd,
                NormalizationForm::Nfkc,
                NormalizationForm::Nfkd,
            ] {
                let normalized: String = form.apply(input).collect();
                assert_eq!(
                    scalar_count(&normalized),
                    normalized.chars().count(),
                    "{form:?} of {input:?}"
                );
            }
        }
    }

    #[test]
    #[trace("FR-417-AC-6", "FR-418-AC-13", "FR-418-AC-4", "FR-418-AC-16")]
    fn native_literal_text_preserves_admitted_allocator_failure() {
        let declared = TextType::new(0, 8, TextProfile::Nfc).unwrap();
        let owner = crate::StorageBudget::new(crate::StorageClass::Workspace, 16);
        let mut context = crate::value_traversal::Traversal::<core::convert::Infallible>::new();
        context.storage(&owner);
        context.native = |_| false;
        let result = crate::operation_result::split(construct_text_with_traversal(
            "é",
            &declared,
            &generous_meter(),
            &mut context,
        ))
        .unwrap();
        assert_eq!(
            result.unwrap_err(),
            crate::Stop::Physical(crate::PhysicalStop::Allocation { requested_bytes: 2 })
        );
        assert_eq!(owner.live(), 0);
        let capacity = context.worklist_with_capacity::<u64>(isize::MAX as usize / 8 + 1);
        let capacity =
            crate::operation_result::split(capacity.map(|_| ()).map_err(Into::into)).unwrap();
        assert!(matches!(
            capacity,
            Err(crate::Stop::Physical(crate::PhysicalStop::Capacity { .. }))
        ));
        assert_eq!(owner.live(), 0);
    }
}
