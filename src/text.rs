// SPDX-License-Identifier: AGPL-3.0-or-later
//! QSpec-FR-141 text: validated UTF-8 payloads, the six text profiles, bounded
//! `Text[min,max; profile]` admission and cursor-routed comparison.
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

use alloc::{alloc::Layout, boxed::Box, string::String};
use core::cmp::Ordering;
use core::str::Chars;
use ix_trace_rs::implements;

use unicode_normalization::{Decompositions, Recompositions, UnicodeNormalization};

use crate::accounting::v2::{
    AdmissionResult, BulkPhase, Cursor, EventDescriptor, EventKind, GrantRequest, PreflightOutcome,
    PreflightStop, SizeIncrement,
};
use crate::accounting::{length_amount, LimitKind};
use crate::outcome::{Outcome, Refusal, Stop};
use crate::reservation::{Reservation, ReservationDenied, Unlimited};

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

/// Failure while admitting text through the caller's ordered cursor.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TextV2Error {
    /// A semantic-size or cancellation stop occurred before result admission.
    Preflight(PreflightStop),
    /// A logical grant was denied or cancelled.
    Admission(AdmissionResult),
    /// Cancellation was observed while the normalization kernel was running.
    CancellationObserved,
    /// The size-derived schedule does not fit its exact integer representation.
    SizeOverflow,
    /// The kernel exceeded its derived capacity or work envelope.
    EnvelopeExceeded,
    /// Unicode normalization rejected input or its bounded intermediate form.
    Normalize(crate::native_text::NormalizeRefusal),
    /// Physical text storage failed after logical admission.
    Storage(TextReservationError),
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

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
fn scalar_count_funded<E>(
    text: &str,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<usize, crate::ValueFundingError<E>> {
    let mut scalars = text.chars();
    let mut count = 0;
    loop {
        // One UTF8 scalar decode consumes at most four bytes.
        funding.work(1)?;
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
    /// otherwise, counted on the retained (normalized) sequence.
    ///
    /// `pub`, not `fn`-private: a caller's own text length calls it
    /// directly. It is a pure counted
    /// length over an already-retained sequence, so widening it charges or
    /// bounds nothing that was not already the caller's job.
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    pub fn length(self, retained: &str) -> u64 {
        crate::value_funding::permitting(|funding| self.length_funded(retained, funding))
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    fn length_funded<E>(
        self,
        retained: &str,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<u64, crate::ValueFundingError<E>> {
        funding.work(1)?;
        let count = match self {
            Self::BinaryUtf8 => retained.len(),
            Self::UnicodeScalars | Self::Nfc | Self::Nfd | Self::Nfkc | Self::Nfkd => {
                scalar_count_funded(retained, funding)?
            }
        };
        Ok(length_amount(count))
    }

    /// `pub`, not `fn`-private: a caller's own text comparison calls it
    /// directly, the same reasoning as
    /// [`Self::length`] above.
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    pub fn order(self, left: &str, right: &str) -> Ordering {
        crate::value_funding::permitting(|funding| self.order_funded(left, right, funding))
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    fn order_funded<E>(
        self,
        left: &str,
        right: &str,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Ordering, crate::ValueFundingError<E>> {
        funding.work(1)?;
        match self {
            Self::BinaryUtf8 => funding.bytes(left.as_bytes(), right.as_bytes()),
            Self::UnicodeScalars | Self::Nfc | Self::Nfd | Self::Nfkc | Self::Nfkd => {
                let (mut left, mut right) = (left.chars(), right.chars());
                loop {
                    funding.work(1)?;
                    let order = left.next().cmp(&right.next());
                    if order.is_ne() {
                        return Ok(order);
                    }
                    if left.as_str().is_empty() && right.as_str().is_empty() {
                        return Ok(Ordering::Equal);
                    }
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
    pub fn apply(self, text: &str) -> impl Iterator<Item = char> + '_ {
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
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    pub fn admits(&self, retained: &str) -> bool {
        crate::value_funding::permitting(|funding| self.admits_funded(retained, funding))
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    fn admits_funded<E>(
        &self,
        retained: &str,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<bool, crate::ValueFundingError<E>> {
        let length = self.profile.length_funded(retained, funding)?;
        funding.work(1)?;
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
    /// Read runtime payload bytes; invalid UTF-8 refuses before any profile.
    pub fn from_utf8(bytes: &[u8]) -> Result<Self, InvalidUtf8> {
        match Self::from_utf8_reserved(bytes, &mut Unlimited) {
            Ok(payload) => Ok(payload),
            Err(TextPayloadError::InvalidUtf8(error)) => Err(error),
            Err(TextPayloadError::Reservation(TextReservationError::Denied)) => {
                unreachable!("the unlimited text reservation never denies")
            }
            Err(TextPayloadError::Reservation(TextReservationError::Allocation { requested })) => {
                alloc::alloc::handle_alloc_error(
                    Layout::from_size_align(requested, 1).unwrap_or(Layout::new::<u8>()),
                )
            }
        }
    }

    /// Read runtime payload bytes, reserving the full owned String capacity
    /// before copying valid UTF-8.
    #[implements("FR-417-AC-1", "FR-418-AC-11")]
    pub fn from_utf8_reserved(
        bytes: &[u8],
        reservation: &mut (impl Reservation + ?Sized),
    ) -> Result<Self, TextPayloadError> {
        let text = core::str::from_utf8(bytes).map_err(|error| {
            TextPayloadError::InvalidUtf8(InvalidUtf8 {
                valid_up_to: error.valid_up_to(),
            })
        })?;
        Self::from_str_reserved(text, reservation)
    }

    /// Copy already validated Rust UTF-8 through the original reservation.
    /// The general byte constructor still owns its InvalidUtf8 decision;
    /// this typed route performs no redundant byte validation. It retains
    /// the same TextPayloadError family and Runtime provenance.
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11", "FR-417-AC-1")]
    pub fn from_str_reserved(
        text: &str,
        reservation: &mut (impl Reservation + ?Sized),
    ) -> Result<Self, TextPayloadError> {
        let text = copy_text_reserved(text, reservation)?;
        Ok(Self {
            text,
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
    pub fn from_source_literal(text: impl Into<Box<str>>, spelling: impl Into<Box<str>>) -> Self {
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

/// A completed text value of one [`TextType`].
#[derive(Debug)]
pub struct Text {
    text_type: TextType,
    payload: TextPayload,
    retained: Option<String>,
    /// Scalars of the retained sequence, counted once when it is built.
    scalar_count: u64,
}

impl Text {
    #[cfg(kani)]
    pub(crate) fn proof_scalar(value: &str) -> Self {
        assert!(value == "a" || value == "b");
        Self {
            text_type: TextType::new(1, 1, TextProfile::UnicodeScalars).unwrap(),
            payload: TextPayload::from_source_literal(value, value),
            retained: None,
            scalar_count: 1,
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
    #[implements("FR-418-AC-11")]
    pub fn retained(&self) -> &str {
        self.retained_storage()
            .unwrap_or_else(|| self.payload.as_str())
    }

    /// The actual separately owned retained buffer, when present. None means
    /// the retained sequence aliases the payload. Profile and content do not
    /// establish this ownership distinction.
    #[implements("FR-418-AC-11")]
    pub fn retained_storage(&self) -> Option<&str> {
        self.retained.as_deref()
    }

    /// Scalars of the retained sequence, from the count taken at admission.
    pub(crate) fn retained_scalar_count(&self) -> u64 {
        self.scalar_count
    }

    /// Profile length of the retained sequence.
    pub fn length(&self) -> u64 {
        self.text_type.profile.length(self.retained())
    }

    #[implements("FR-379-AC-8")]
    pub(crate) fn retained_bytes(&self) -> usize {
        self.payload
            .retained_bytes()
            .saturating_add(self.retained.as_ref().map_or(0, String::capacity))
    }
}

/// Admit `payload` through the caller's ordered cursor. The Unicode 17 table
/// bound is applied before normalization, and oversized work is admitted in
/// fixed blocks before entering the reference kernel.
#[doc(hidden)]
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-12")]
pub fn admit_text_v2(
    payload: TextPayload,
    text_type: &TextType,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
) -> Result<Outcome<Text>, TextV2Error> {
    admit_text_v2_with_census(payload, text_type, cursor, next_pending, text_scalar_census, || {})
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-12")]
fn admit_text_v2_with_census(
    payload: TextPayload,
    text_type: &TextType,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
    mut scalar_census: impl FnMut(&str, &mut Cursor<'_>) -> Result<u64, TextV2Error>,
    mut before_retained_copy: impl FnMut(),
) -> Result<Outcome<Text>, TextV2Error> {
    let profile = text_type.profile;
    let input = payload.as_str();
    let input_bytes = u64::try_from(input.len()).map_err(|_| TextV2Error::SizeOverflow)?;
    let input_size_event = text_size_event(cursor);
    let input_size_next = text_successor(cursor, EventKind::ScalarSize, None)?;
    match cursor.preflight(GrantRequest {
        event: input_size_event,
        next_pending: input_size_next,
        work: 0,
        results: 0,
        projection: 0,
        sizes: alloc::vec![SizeIncrement {
            kind: LimitKind::TextInputBytes,
            amount: input_bytes,
        }],
    }) {
        PreflightOutcome::Ready(_token) => {}
        PreflightOutcome::Stopped(stopped) => return Err(TextV2Error::Preflight(stopped)),
    }
    let input_scalars = scalar_census(input, cursor)?;
    let normalization = profile.normalization();
    let normalized_bound = if normalization.is_some() {
        input_bytes
            .checked_mul(crate::native_text::MAX_DECOMPOSITION_EXPANSION)
            .ok_or(TextV2Error::SizeOverflow)?
    } else {
        input_scalars
    };
    let mut sizes = alloc::vec![
        SizeIncrement {
            kind: LimitKind::TextInputBytes,
            amount: input_bytes,
        },
        SizeIncrement {
            kind: LimitKind::TextScalars,
            amount: input_scalars,
        },
        SizeIncrement {
            kind: LimitKind::ValueOccurrences,
            amount: 1,
        },
    ];
    if normalization.is_some() {
        sizes.push(SizeIncrement {
            kind: LimitKind::NormalizedScalars,
            amount: normalized_bound,
        });
    }

    let (capacity_bytes, compute_slots) = if normalization.is_some() {
        let capacity = text_capacity_bound(normalized_bound)?;
        let length = input_bytes
            .checked_add(normalized_bound)
            .and_then(|sum| sum.checked_add(1))
            .ok_or(TextV2Error::SizeOverflow)?;
        let compute = text_compute_envelope(length)?;
        (capacity, compute)
    } else {
        (0, 0)
    };
    let capacity_blocks = capacity_bytes.div_ceil(512);
    let bulk = normalization.is_some() && (capacity_bytes > 512 || compute_slots > 256);
    let compute_blocks = if bulk { compute_slots.div_ceil(256) } else { 0 };
    let first_after_result = if !bulk {
        if normalization.is_some() {
            EventKind::ProjectionRetention
        } else {
            next_pending.kind
        }
    } else if capacity_blocks > 0 {
        EventKind::BulkCapacity(BulkPhase::TextCapacity)
    } else {
        EventKind::BulkCompute(BulkPhase::TextNormalize)
    };
    let first_block = if first_after_result == EventKind::BulkCapacity(BulkPhase::TextCapacity) {
        Some(0)
    } else if first_after_result == EventKind::BulkCompute(BulkPhase::TextNormalize) {
        Some(0)
    } else {
        None
    };
    let size_token = match cursor.preflight(GrantRequest {
        event: text_size_event(cursor),
        next_pending: text_successor(cursor, EventKind::ResultRetention, None)?,
        work: 0,
        results: 0,
        projection: 0,
        sizes,
    }) {
        PreflightOutcome::Ready(token) => token,
        PreflightOutcome::Stopped(stopped) => return Err(TextV2Error::Preflight(stopped)),
    };
    if normalization.is_none() {
        let length = if profile == TextProfile::BinaryUtf8 {
            input_bytes
        } else {
            input_scalars
        };
        if length < text_type.min || length > text_type.max {
            return Ok(Outcome::Refused(Refusal::TextLengthOutOfDomain {
                target: *text_type,
            }));
        }
    } else if text_type.min > normalized_bound {
        return Ok(Outcome::Refused(Refusal::TextLengthOutOfDomain {
            target: *text_type,
        }));
    }
    match cursor.commit(size_token) {
        AdmissionResult::Granted(_) => {}
        stopped => return Err(TextV2Error::Admission(stopped)),
    }
    let result_next = if first_block.is_some() {
        text_successor(cursor, first_after_result, first_block)?
    } else if normalization.is_some() {
        text_successor(cursor, EventKind::ProjectionRetention, None)?
    } else {
        next_pending.clone()
    };
    let result_token = match cursor.preflight(GrantRequest {
        event: text_result_event(cursor),
        next_pending: result_next,
        work: 0,
        results: 1,
        projection: 0,
        sizes: alloc::vec::Vec::new(),
    }) {
        PreflightOutcome::Ready(token) => token,
        PreflightOutcome::Stopped(stopped) => return Err(TextV2Error::Preflight(stopped)),
    };
    match cursor.commit(result_token) {
        AdmissionResult::Granted(_) => {}
        stopped => return Err(TextV2Error::Admission(stopped)),
    }

    if bulk {
        for block in 0..capacity_blocks {
            let (next_kind, next_block) = if block + 1 < capacity_blocks {
                (
                    EventKind::BulkCapacity(BulkPhase::TextCapacity),
                    Some(block + 1),
                )
            } else {
                (EventKind::BulkCompute(BulkPhase::TextNormalize), Some(0))
            };
            text_grant(
                cursor,
                EventKind::BulkCapacity(BulkPhase::TextCapacity),
                block,
                next_kind,
                next_block,
            )?;
        }
        for block in 0..compute_blocks {
            let (next_kind, next_block) = if block + 1 < compute_blocks {
                (
                    EventKind::BulkCompute(BulkPhase::TextNormalize),
                    Some(block + 1),
                )
            } else if normalization.is_some() {
                (EventKind::ProjectionRetention, None)
            } else {
                (next_pending.kind, next_pending.phase_block)
            };
            let next = if block + 1 == compute_blocks && normalization.is_none() {
                next_pending.clone()
            } else {
                text_successor(cursor, next_kind, next_block)?
            };
            text_grant_to(
                cursor,
                EventKind::BulkCompute(BulkPhase::TextNormalize),
                block,
                next,
            )?;
        }
    }

    let Some(form) = normalization else {
        return Ok(Outcome::Completed(Text {
            text_type: *text_type,
            payload,
            retained: None,
            scalar_count: input_scalars,
        }));
    };

    let capacity_bytes = usize::try_from(capacity_bytes).map_err(|_| TextV2Error::SizeOverflow)?;
    if cursor.observe_cancellation().is_some() {
        return Err(TextV2Error::CancellationObserved);
    }
    let mut work_seen = 0_u64;
    let mut since_poll = 0_u64;
    let mut requested_capacity = 0_usize;
    let mut cancelled = false;
    let mut envelope_exceeded = false;
    let mut before = |request| match request {
        crate::ValueFundingRequest::Work { units } => {
            work_seen = match work_seen.checked_add(units) {
                Some(value) if value <= compute_slots => value,
                _ => {
                    envelope_exceeded = true;
                    return Err(());
                }
            };
            let mut remaining = units;
            while remaining > 0 {
                let take = remaining.min(256 - since_poll);
                since_poll += take;
                remaining -= take;
                if since_poll == 256 {
                    if cursor.observe_cancellation().is_some() {
                        cancelled = true;
                        return Err(());
                    }
                    since_poll = 0;
                }
            }
            Ok(())
        }
        crate::ValueFundingRequest::Reserve { bytes } => {
            requested_capacity = match requested_capacity.checked_add(bytes) {
                Some(value) if value <= capacity_bytes => value,
                _ => {
                    envelope_exceeded = true;
                    return Err(());
                }
            };
            Ok(())
        }
        crate::ValueFundingRequest::InitializePayload { .. }
        | crate::ValueFundingRequest::InitializeInteger { .. } => Ok(()),
    };
    let normalized = crate::native_text::normalize_funded(
        form,
        input,
        &mut crate::value_funding::Funding::new(&mut before),
    );
    drop(before);
    if cancelled {
        return Err(TextV2Error::CancellationObserved);
    }
    if envelope_exceeded {
        return Err(TextV2Error::EnvelopeExceeded);
    }
    let normalized = match normalized {
        Ok(normalized) => normalized,
        Err(crate::native_text::NormalizeFailure::Refusal(refusal)) => {
            return Err(TextV2Error::Normalize(refusal));
        }
        Err(crate::native_text::NormalizeFailure::Funding(error)) => {
            return Err(TextV2Error::Storage(match error {
                crate::IdentityCopyError::Policy(()) => TextReservationError::Denied,
                crate::IdentityCopyError::Capacity { requested }
                | crate::IdentityCopyError::Allocation { requested } => {
                    TextReservationError::Allocation { requested }
                }
            }));
        }
    };
    let output_scalars = u64::try_from(normalized.len()).map_err(|_| TextV2Error::SizeOverflow)?;
    if output_scalars < text_type.min || output_scalars > text_type.max {
        return Ok(Outcome::Refused(Refusal::TextLengthOutOfDomain {
            target: *text_type,
        }));
    }
    let output_bytes = text_output_byte_census(&normalized, cursor)?;
    let token = match cursor.preflight(GrantRequest {
        event: cursor.pending().clone(),
        next_pending,
        work: 0,
        results: 0,
        projection: output_bytes,
        sizes: alloc::vec::Vec::new(),
    }) {
        PreflightOutcome::Ready(token) => token,
        PreflightOutcome::Stopped(stopped) => return Err(TextV2Error::Preflight(stopped)),
    };
    match cursor.commit(token) {
        AdmissionResult::Granted(_) => {}
        stopped => return Err(TextV2Error::Admission(stopped)),
    }
    let output_bytes = usize::try_from(output_bytes).map_err(|_| TextV2Error::SizeOverflow)?;
    before_retained_copy();
    let mut retained = String::new();
    retained.try_reserve_exact(output_bytes).map_err(|_| {
        TextV2Error::Storage(TextReservationError::Allocation {
            requested: output_bytes,
        })
    })?;
    let mut copied = 0_u64;
    for scalar in normalized {
        copied += 1;
        if copied % 256 == 0 && cursor.observe_cancellation().is_some() {
            return Err(TextV2Error::CancellationObserved);
        }
        let scalar = char::from_u32(scalar.scalar).ok_or(TextV2Error::EnvelopeExceeded)?;
        retained.push(scalar);
    }
    Ok(Outcome::Completed(Text {
        text_type: *text_type,
        payload,
        retained: Some(retained),
        scalar_count: output_scalars,
    }))
}

/// Count validated input scalars with cancellation polls at entry and after
/// each bounded batch. Polls are physical checks and do not debit W.
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-12")]
fn text_scalar_census(input: &str, cursor: &mut Cursor<'_>) -> Result<u64, TextV2Error> {
    text_scalar_census_with_poll(input, || cursor.observe_cancellation().is_some())
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-12")]
fn text_scalar_census_with_poll(
    input: &str,
    mut observe_cancellation: impl FnMut() -> bool,
) -> Result<u64, TextV2Error> {
    if observe_cancellation() {
        return Err(TextV2Error::CancellationObserved);
    }
    let mut count = 0_u64;
    let mut since_poll = 0_u16;
    for _scalar in input.chars() {
        count = count.checked_add(1).ok_or(TextV2Error::SizeOverflow)?;
        since_poll += 1;
        if since_poll == 256 {
            if observe_cancellation() {
                return Err(TextV2Error::CancellationObserved);
            }
            since_poll = 0;
        }
    }
    Ok(count)
}

/// Count normalized UTF-8 bytes with cancellation polls at entry and after
/// each bounded batch, before result projection is admitted.
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-12")]
fn text_output_byte_census(
    normalized: &[crate::native_text::NormalizedScalar],
    cursor: &mut Cursor<'_>,
) -> Result<u64, TextV2Error> {
    text_output_byte_census_with_poll(normalized, || cursor.observe_cancellation().is_some())
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-12")]
fn text_output_byte_census_with_poll(
    normalized: &[crate::native_text::NormalizedScalar],
    mut observe_cancellation: impl FnMut() -> bool,
) -> Result<u64, TextV2Error> {
    if observe_cancellation() {
        return Err(TextV2Error::CancellationObserved);
    }
    let mut bytes = 0_u64;
    let mut since_poll = 0_u16;
    for scalar in normalized {
        let scalar = char::from_u32(scalar.scalar).ok_or(TextV2Error::EnvelopeExceeded)?;
        bytes = bytes
            .checked_add(u64::try_from(scalar.len_utf8()).map_err(|_| TextV2Error::SizeOverflow)?)
            .ok_or(TextV2Error::SizeOverflow)?;
        since_poll += 1;
        if since_poll == 256 {
            if observe_cancellation() {
                return Err(TextV2Error::CancellationObserved);
            }
            since_poll = 0;
        }
    }
    Ok(bytes)
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-12")]
fn text_size_event(cursor: &Cursor<'_>) -> EventDescriptor {
    let pending = cursor.pending();
    EventDescriptor {
        kind: EventKind::ScalarSize,
        stream_ordinal: pending.stream_ordinal,
        phase_block: None,
        locus: pending.locus.clone(),
    }
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-12")]
fn text_result_event(cursor: &Cursor<'_>) -> EventDescriptor {
    let pending = cursor.pending();
    EventDescriptor {
        kind: EventKind::ResultRetention,
        stream_ordinal: pending.stream_ordinal,
        phase_block: None,
        locus: pending.locus.clone(),
    }
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-12")]
fn text_compute_envelope(length: u64) -> Result<u64, TextV2Error> {
    32_u64
        .checked_mul(length)
        .and_then(|value| value.checked_mul(length))
        .ok_or(TextV2Error::SizeOverflow)
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-12")]
fn text_capacity_bound(max_scalars: u64) -> Result<u64, TextV2Error> {
    if max_scalars == 0 {
        return Ok(0);
    }
    let max_scalars = usize::try_from(max_scalars).map_err(|_| TextV2Error::SizeOverflow)?;
    let final_workspace_capacity = max_scalars
        .checked_next_power_of_two()
        .ok_or(TextV2Error::SizeOverflow)?;
    let workspace_capacity_sum = final_workspace_capacity
        .checked_mul(2)
        .and_then(|capacity| capacity.checked_sub(1))
        .ok_or(TextV2Error::SizeOverflow)?;
    let workspace_bytes = workspace_capacity_sum
        .checked_mul(core::mem::size_of::<crate::native_text::NormalizedScalar>())
        .ok_or(TextV2Error::SizeOverflow)?;
    let output_bytes = max_scalars
        .checked_mul(4)
        .ok_or(TextV2Error::SizeOverflow)?;
    u64::try_from(
        workspace_bytes
            .checked_add(output_bytes)
            .ok_or(TextV2Error::SizeOverflow)?,
    )
    .map_err(|_| TextV2Error::SizeOverflow)
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-12")]
fn text_successor(
    cursor: &Cursor<'_>,
    kind: EventKind,
    phase_block: Option<u64>,
) -> Result<EventDescriptor, TextV2Error> {
    let pending = cursor.pending();
    let stream_ordinal = pending
        .stream_ordinal
        .checked_add(1)
        .ok_or(TextV2Error::SizeOverflow)?;
    Ok(EventDescriptor {
        kind,
        stream_ordinal,
        phase_block,
        locus: pending.locus.clone(),
    })
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-12")]
fn text_grant(
    cursor: &mut Cursor<'_>,
    kind: EventKind,
    phase_block: u64,
    next_kind: EventKind,
    next_block: Option<u64>,
) -> Result<(), TextV2Error> {
    let next_pending = text_successor(cursor, next_kind, next_block)?;
    text_grant_to(cursor, kind, phase_block, next_pending)
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-12")]
fn text_grant_to(
    cursor: &mut Cursor<'_>,
    kind: EventKind,
    phase_block: u64,
    next_pending: EventDescriptor,
) -> Result<(), TextV2Error> {
    let mut event = cursor.pending().clone();
    event.kind = kind;
    event.phase_block = Some(phase_block);
    let token = match cursor.preflight(GrantRequest {
        event,
        next_pending,
        work: 1,
        results: 0,
        projection: 0,
        sizes: alloc::vec::Vec::new(),
    }) {
        PreflightOutcome::Ready(token) => token,
        PreflightOutcome::Stopped(stopped) => return Err(TextV2Error::Preflight(stopped)),
    };
    match cursor.commit(token) {
        AdmissionResult::Granted(_) => Ok(()),
        stopped => Err(TextV2Error::Admission(stopped)),
    }
}

/// Construct a runtime Text literal using the original caller's mechanical
/// funding policy. This constructs a value without scalar evaluation charges.
///
/// # Errors
///
/// Returns the original policy error, native capacity failure or allocation
/// failure. Length-domain refusal remains an inner semantic [`Outcome`].
#[implements("FR-417-AC-5", "FR-417-AC-6", "FR-418-AC-13")]
pub fn text_from_str_with_funding<E>(
    text: &str,
    text_type: &TextType,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Outcome<Text>, crate::ValueFundingError<E>> {
    let mut funding = crate::value_funding::Funding::new(before);
    crate::scalar_funding::finish(construct_text_funded(text, text_type, &mut funding))
}

#[implements("FR-417-AC-5", "FR-417-AC-6", "FR-418-AC-13")]
fn construct_text_funded<E>(
    text: &str,
    text_type: &TextType,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<Text, crate::scalar_funding::Failure<E>> {
    funding.work(0)?;
    let payload = TextPayload {
        text: crate::identity_copy::copy_text_controlled(
            text,
            funding,
            crate::ValueRetention::Kept,
        )?,
        provenance: TextProvenance::Runtime,
    };
    let ([retained], scalar_count) = prepare_selected_funded(
        text_type.profile,
        [&payload],
        Some(text_type),
        funding,
    )?;
    funding.work(0)?;
    Ok(Text {
        text_type: *text_type,
        payload,
        retained,
        scalar_count,
    })
}

/// Admit an owned payload while reserving every normalization workspace and
/// output buffer before it grows. The payload and its provenance move into the
/// returned `Text`; scalar meter outcomes remain `Outcome` values, while caller
/// storage denial is returned separately.
#[implements("FR-417-AC-2", "FR-418-AC-11", "FR-418-AC-12")]

struct FundedTextReservation<'a, 'p, E> {
    funding: &'a mut crate::value_funding::Funding<'p, E>,
    failure: Option<crate::ValueFundingError<E>>,
}

impl<E> Reservation for FundedTextReservation<'_, '_, E> {
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    fn reserve(&mut self, bytes: usize) -> Result<(), ReservationDenied> {
        let result = (|| {
            core::alloc::Layout::array::<u8>(bytes)
                .map_err(|_| crate::IdentityCopyError::Capacity { requested: bytes })?;
            self.funding.block(bytes)
        })();
        match result {
            Ok(()) => Ok(()),
            Err(error) => {
                self.failure = Some(error);
                Err(ReservationDenied)
            }
        }
    }
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11", "FR-418-AC-13")]
    fn initialize_payload(
        &mut self,
        retention: crate::ValueRetention,
        initialized_bytes: usize,
    ) -> Result<(), ReservationDenied> {
        match self
            .funding
            .initialize_payload(retention, initialized_bytes)
        {
            Ok(()) => Ok(()),
            Err(error) => {
                self.failure = Some(error);
                Err(ReservationDenied)
            }
        }
    }
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    fn mechanical_work(&mut self, units: u64) -> Result<(), ReservationDenied> {
        match self.funding.work(units) {
            Ok(()) => Ok(()),
            Err(error) => {
                self.failure = Some(error);
                Err(ReservationDenied)
            }
        }
    }
}

impl<E> FundedTextReservation<'_, '_, E> {
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    fn finish<T>(
        &mut self,
        result: Result<T, TextReservationError>,
    ) -> Result<T, crate::ValueFundingError<E>> {
        match result {
            Ok(value) => Ok(value),
            Err(TextReservationError::Denied) => Err(self
                .failure
                .take()
                .expect("denied adapter retains the original caller stop")),
            Err(TextReservationError::Allocation { requested }) => {
                if core::alloc::Layout::array::<u8>(requested).is_err() {
                    Err(crate::IdentityCopyError::Capacity { requested })
                } else {
                    Err(crate::IdentityCopyError::Allocation { requested })
                }
            }
        }
    }
}

#[implements("FR-417-AC-1", "FR-418-AC-2", "FR-418-AC-11")]
fn copy_text_reserved(
    text: &str,
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<String, TextReservationError> {
    let mut copy = String::new();
    if !text.is_empty() {
        let _ = core::alloc::Layout::array::<u8>(text.len()).map_err(|_| {
            TextReservationError::Allocation {
                requested: text.len(),
            }
        })?;
        reservation.initialize_payload(crate::ValueRetention::Kept, text.len())?;
        reservation.reserve(text.len())?;
        copy.try_reserve_exact(text.len())
            .map_err(|_| TextReservationError::Allocation {
                requested: text.len(),
            })?;
        reservation.mechanical_work(length_amount(text.len()))?;
        copy.push_str(text);
    }
    Ok(copy)
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11", "FR-418-AC-13")]
fn push_text_with_growth(
    buffer: &mut String,
    scalar: char,
    reservation: &mut (impl Reservation + ?Sized),
    retention: crate::ValueRetention,
) -> Result<(), TextReservationError> {
    let additional = scalar.len_utf8();
    let required =
        buffer
            .len()
            .checked_add(additional)
            .ok_or(TextReservationError::Allocation {
                requested: usize::MAX,
            })?;
    let _ = core::alloc::Layout::array::<u8>(required).map_err(|_| {
        TextReservationError::Allocation {
            requested: required,
        }
    })?;
    reservation.initialize_payload(retention, additional)?;
    if required > buffer.capacity() {
        let desired = required;
        // A native reallocation can copy the existing initialized prefix once.
        reservation.mechanical_work(length_amount(buffer.len()))?;
        reservation.reserve(desired)?;
        buffer
            .try_reserve_exact(desired - buffer.len())
            .map_err(|_| TextReservationError::Allocation { requested: desired })?;
    }
    reservation.mechanical_work(length_amount(additional))?;
    buffer.push(scalar);
    Ok(())
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11", "FR-418-AC-12")]
fn prepare_selected_funded<const N: usize, E>(
    profile: TextProfile,
    payloads: [&TextPayload; N],
    bound: Option<&TextType>,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<([Option<String>; N], u64), crate::scalar_funding::Failure<E>> {
    funding.work(1)?;
    let inputs = payloads.map(TextPayload::as_str);
    let mut input_bytes = 0_u64;
    for input in inputs {
        funding.work(1)?;
        input_bytes = input_bytes
            .checked_add(length_amount(input.len()))
            .expect("one text operation has at most two native payloads");
    }
    if profile == TextProfile::BinaryUtf8 {
        check_length_funded(bound, &inputs, funding)?;
    }
    let mut scalar_count = 0_u64;
    for input in inputs {
        scalar_count = scalar_count
            .checked_add(length_amount(scalar_count_funded(input, funding)?))
            .expect("one text operation has at most two native payloads");
    }
    let mut sequences = payloads.map(|_| None);
    let Some(form) = profile.normalization() else {
        if profile == TextProfile::UnicodeScalars {
            check_length_funded(bound, &inputs, funding)?;
        }
        return Ok((sequences, scalar_count));
    };
    let mut emitted = 0_u64;
    for (input, prepared) in inputs.iter().zip(sequences.iter_mut()) {
        *prepared = Some(String::new());
        let sequence = prepared.as_mut().expect("normalization owns its output");
        let scalars =
            crate::native_text::normalize_funded(form, input, funding).map_err(|failure| {
                match failure {
                    crate::native_text::NormalizeFailure::Funding(error) => error,
                    crate::native_text::NormalizeFailure::Refusal(
                        crate::native_text::NormalizeRefusal::ExceedsCapacity,
                    ) => unreachable!("the funded normalization workspace grows dynamically"),
                    crate::native_text::NormalizeFailure::Refusal(
                        crate::native_text::NormalizeRefusal::InvalidUtf8,
                    ) => unreachable!("the funded normalization input is already valid UTF-8"),
                    crate::native_text::NormalizeFailure::Refusal(
                        crate::native_text::NormalizeRefusal::LengthAboveCapacity,
                    ) => unreachable!("the funded normalization input has no fixed capacity"),
                }
            })?;
        let mut scalars = scalars.into_iter();
        loop {
            funding.work(1)?;
            let Some(normalized) = scalars.next() else {
                break;
            };
            let scalar = char::from_u32(normalized.scalar)
                .expect("the Exact normalization tables contain only Unicode scalars");
            emitted = emitted.saturating_add(1);
            let mut adapter = FundedTextReservation {
                funding,
                failure: None,
            };
            let result = push_text_with_growth(
                sequence,
                scalar,
                &mut adapter,
                crate::ValueRetention::Kept,
            );
            adapter.finish(result)?;
        }
    }
    check_length_funded(
        bound,
        &sequences
            .each_ref()
            .map(|sequence| sequence.as_deref().expect("normalization owns its output")),
        funding,
    )?;
    Ok((sequences, emitted))
}

/// Refuse a retained sequence outside an admission's declared length bounds.
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
fn check_length_funded<E>(
    bound: Option<&TextType>,
    sequences: &[&str],
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<(), crate::scalar_funding::Failure<E>> {
    if let Some(text_type) = bound {
        for sequence in sequences {
            funding.work(1)?;
            if !text_type.admits_funded(sequence, funding)? {
                return Err(
                    Stop::Refused(Refusal::TextLengthOutOfDomain { target: *text_type }).into(),
                );
            }
        }
    }
    Ok(())
}

impl Clone for TextProvenance {
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    fn clone(&self) -> Self {
        crate::value_funding::permitting(|funding| self.copy_funded(funding))
    }
}
impl TextProvenance {
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    fn copy_funded<E>(
        &self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Self, crate::ValueFundingError<E>> {
        funding.work(1)?;
        Ok(match self {
            Self::Runtime => Self::Runtime,
            Self::SourceLiteral(spelling) => {
                let copied = crate::identity_copy::copy_text_controlled(
                    spelling,
                    funding,
                    crate::ValueRetention::Kept,
                )?;
                // The shared copy owner creates an exact-capacity standard
                // String. Its Box conversion moves that same byte allocation.
                Self::SourceLiteral(copied.into_boxed_str())
            }
        })
    }
}
impl Clone for TextPayload {
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    fn clone(&self) -> Self {
        crate::value_funding::permitting(|funding| self.copy_funded(funding))
    }
}
impl TextPayload {
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    fn copy_funded<E>(
        &self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Self, crate::ValueFundingError<E>> {
        let text = crate::identity_copy::copy_text_controlled(
            &self.text,
            funding,
            crate::ValueRetention::Kept,
        )?;
        let provenance = self.provenance.copy_funded(funding)?;
        Ok(Self { text, provenance })
    }
}
impl Clone for Text {
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    fn clone(&self) -> Self {
        crate::value_funding::permitting(|funding| self.copy_funded(funding))
    }
}
impl Text {
    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
    pub(crate) fn copy_funded<E>(
        &self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Self, crate::ValueFundingError<E>> {
        funding.work(1)?;
        let text_type = self.text_type;
        let payload = self.payload.copy_funded(funding)?;
        let retained = match &self.retained {
            Some(text) => Some(crate::identity_copy::copy_text_controlled(
                text,
                funding,
                crate::ValueRetention::Kept,
            )?),
            None => None,
        };
        Ok(Self {
            text_type,
            payload,
            retained,
            scalar_count: self.scalar_count,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounting::ScalarLimits;
    use ix_trace_rs::trace;

    fn v2_text_account(
        work_units: u64,
        result_units: u64,
        projection_bytes: u64,
        text_input_bytes: u64,
        text_scalars: u64,
        normalized_scalars: u64,
    ) -> crate::accounting_v2::SelectedAccount {
        crate::accounting_v2::SelectedAccount::new(
            ScalarLimits {
                integer_bits: u64::MAX,
                decimal_digits: u64::MAX,
                scale_expansion: u64::MAX,
                text_input_bytes,
                text_scalars,
                normalized_scalars,
                unit_edges: u64::MAX,
                value_occurrences: u64::MAX,
                work_units,
                result_units,
                projection_bytes,
            },
            EventDescriptor {
                kind: EventKind::ScalarSize,
                stream_ordinal: 0,
                phase_block: None,
                locus: crate::accounting_v2::EventLocus::RoutePosition {
                    route: 42,
                    ordinal: 0,
                },
            },
        )
        .expect("valid text size event")
    }

    fn v2_text_next(ordinal: u64) -> EventDescriptor {
        EventDescriptor {
            kind: EventKind::Span,
            stream_ordinal: ordinal,
            phase_block: None,
            locus: crate::accounting_v2::EventLocus::RoutePosition { route: 42, ordinal },
        }
    }

    #[trace("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-12")]
    #[test]
    fn text_v2_normalization_envelope_boundaries_round_to_fixed_blocks() {
        assert_eq!(text_compute_envelope(2).unwrap(), 128);
        assert_eq!(text_compute_envelope(2).unwrap().div_ceil(256), 1);
        assert_eq!(text_compute_envelope(3).unwrap(), 288);
        assert_eq!(text_compute_envelope(3).unwrap().div_ceil(256), 2);

        assert_eq!(text_capacity_bound(16).unwrap().div_ceil(512), 1);
        assert_eq!(text_capacity_bound(17).unwrap().div_ceil(512), 2);
    }

    #[trace("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-12")]
    #[test]
    fn text_v2_cancellation_is_polled_before_input_and_output_censuses() {
        let input = TextPayload::from_utf8(&alloc::vec![b'a'; 1024]).expect("valid UTF-8");
        let target = TextType::new(0, 1024, TextProfile::UnicodeScalars).unwrap();
        let cancel = crate::Cancel::new();
        cancel.cancel(crate::CancelCause::Requested);
        let mut account = v2_text_account(0, 1, 0, 1024, 1024, 1024).with_cancel(cancel);
        let mut cursor = account.cursor();

        assert!(matches!(
            admit_text_v2(input, &target, &mut cursor, v2_text_next(2)),
            Err(TextV2Error::Preflight(PreflightStop::Cancelled(_)))
        ));
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
        assert_eq!(cursor.pending().stream_ordinal, 0);
        assert!(matches!(
            text_output_byte_census(&[], &mut cursor),
            Err(TextV2Error::CancellationObserved)
        ));
    }

    #[trace("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-12")]
    #[test]
    fn text_v2_census_polls_at_bounded_midpoints() {
        let input = alloc::string::String::from("a".repeat(600));
        let polls = core::cell::Cell::new(0_u8);
        assert!(matches!(
            text_scalar_census_with_poll(&input, || {
                let count = polls.get() + 1;
                polls.set(count);
                count == 3
            }),
            Err(TextV2Error::CancellationObserved)
        ));
        assert_eq!(
            polls.get(),
            3,
            "poll at entry and after 256 and 512 scalars"
        );

        let form = TextProfile::Nfc
            .normalization()
            .expect("normalizing profile");
        let mut before = |_| Ok::<(), core::convert::Infallible>(());
        let normalized = crate::native_text::normalize_funded(
            form,
            &input,
            &mut crate::value_funding::Funding::new(&mut before),
        )
        .expect("ASCII normalization succeeds");
        let polls = core::cell::Cell::new(0_u8);
        assert!(matches!(
            text_output_byte_census_with_poll(&normalized, || {
                let count = polls.get() + 1;
                polls.set(count);
                count == 3
            }),
            Err(TextV2Error::CancellationObserved)
        ));
        assert_eq!(
            polls.get(),
            3,
            "poll at entry and after 256 and 512 scalars"
        );
    }

    #[trace("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-12")]
    #[test]
    fn text_v2_non_normalizing_byte_denial_precedes_scalar_census() {
        let target = TextType::new(0, 1024, TextProfile::UnicodeScalars).unwrap();
        let first = EventDescriptor {
            kind: EventKind::Span,
            stream_ordinal: 41,
            phase_block: None,
            locus: crate::accounting::v2::EventLocus::RoutePosition {
                route: 7,
                ordinal: 9,
            },
        };
        let mut account = crate::accounting_v2::SelectedAccount::new(
            ScalarLimits {
                integer_bits: u64::MAX,
                decimal_digits: u64::MAX,
                scale_expansion: u64::MAX,
                text_input_bytes: 1,
                text_scalars: u64::MAX,
                normalized_scalars: u64::MAX,
                unit_edges: u64::MAX,
                value_occurrences: u64::MAX,
                work_units: u64::MAX,
                result_units: u64::MAX,
                projection_bytes: u64::MAX,
            },
            first.clone(),
        )
        .expect("valid account");
        let mut cursor = account.cursor();
        let input = TextPayload::from_utf8(&alloc::vec![b'a'; 1024]).expect("valid UTF-8");

        let census_called = core::cell::Cell::new(false);
        assert!(matches!(
            admit_text_v2_with_census(
                input,
                &target,
                &mut cursor,
                v2_text_next(42),
                |input, cursor| {
                    census_called.set(true);
                    text_scalar_census(input, cursor)
                },
                || {},
            ),
            Err(TextV2Error::Preflight(PreflightStop::Denied(record)))
                if record.event.kind == EventKind::ScalarSize
                    && record.event.phase_block.is_none()
                    && record.event.stream_ordinal == first.stream_ordinal
                    && record.event.locus == first.locus
                    && record.denied.counter == crate::accounting::v2::Counter::Size(LimitKind::TextInputBytes)
        ));
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
        assert_eq!(cursor.pending(), &first);
        assert!(!census_called.get(), "the byte S gate precedes scalar census");
    }

    #[test]
    #[trace("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-12")]
    fn text_v2_normalization_admits_bulk_work_and_exact_projection() {
        let input = TextPayload::from_utf8("e\u{301}".as_bytes()).expect("valid UTF-8");
        let target = TextType::new(1, 1, TextProfile::Nfc).unwrap();
        let normalized_bound = 3 * crate::native_text::MAX_DECOMPOSITION_EXPANSION;
        let capacity_blocks = text_capacity_bound(normalized_bound).unwrap().div_ceil(512);
        let compute_slots = 32 * (3 + normalized_bound + 1).pow(2);
        let compute_blocks = compute_slots.div_ceil(256);
        let work = capacity_blocks + compute_blocks;
        let mut account = v2_text_account(work, 1, 2, 3, 2, normalized_bound);
        let mut cursor = account.cursor();
        let result = admit_text_v2(input, &target, &mut cursor, v2_text_next(2 + work + 1))
            .expect("admission succeeds");
        let result = result.completed().expect("text length is in bounds");
        assert_eq!(result.payload().as_str(), "e\u{301}");
        assert_eq!(result.retained(), "é");
        assert_eq!(result.retained_scalar_count(), 1);
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(work));
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(1));
        assert_eq!(
            cursor.snapshot().consumed(LimitKind::ProjectionBytes),
            Some(2)
        );
    }

    #[test]
    #[trace("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-12")]
    fn text_v2_one_byte_short_projection_denies_before_copy() {
        let input = TextPayload::from_utf8("e\u{301}".as_bytes()).expect("valid UTF-8");
        let target = TextType::new(1, 1, TextProfile::Nfc).unwrap();
        let normalized_bound = 3 * crate::native_text::MAX_DECOMPOSITION_EXPANSION;
        let capacity_blocks = text_capacity_bound(normalized_bound).unwrap().div_ceil(512);
        let compute_slots = 32 * (3 + normalized_bound + 1).pow(2);
        let work = capacity_blocks + compute_slots.div_ceil(256);
        let mut account = v2_text_account(work, 1, 1, 3, 2, normalized_bound);
        let mut cursor = account.cursor();
        let retained_copy_started = core::cell::Cell::new(false);
        assert!(matches!(
            admit_text_v2_with_census(
                input,
                &target,
                &mut cursor,
                v2_text_next(2 + work + 1),
                text_scalar_census,
                || retained_copy_started.set(true),
            ),
            Err(TextV2Error::Admission(AdmissionResult::Denied(record)))
                if record.denied.counter == crate::accounting::v2::Counter::Projection
        ));
        assert!(!retained_copy_started.get(), "projection denial precedes retained allocation");
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(work));
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(1));
        assert_eq!(
            cursor.snapshot().consumed(LimitKind::ProjectionBytes),
            Some(0)
        );
        assert_eq!(
            cursor.pending().kind,
            EventKind::ProjectionRetention,
            "the failed projection remains the next event"
        );
    }

    #[test]
    #[trace("FR-418-AC-2", "FR-418-AC-9")]
    fn text_v2_ordinary_unicode_admission_has_no_routine_work_or_projection() {
        let input = TextPayload::from_utf8(b"abc").expect("valid UTF-8");
        let target = TextType::new(3, 3, TextProfile::UnicodeScalars).unwrap();
        let mut account = v2_text_account(0, 1, 0, 3, 3, 3);
        let mut cursor = account.cursor();
        let result = admit_text_v2(input, &target, &mut cursor, v2_text_next(2))
            .expect("ordinary text admission");
        assert_eq!(result.completed().unwrap().retained(), "abc");
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(1));
        assert_eq!(
            cursor.snapshot().consumed(LimitKind::ProjectionBytes),
            Some(0)
        );
    }

    #[test]
    #[trace("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-12")]
    fn text_v2_handles_nfkd_expansion_and_malformed_input_leaves_cursor_empty() {
        let input = TextPayload::from_utf8("\u{fdfa}".as_bytes()).expect("valid scalar");
        let target = TextType::new(18, 18, TextProfile::Nfkd).unwrap();
        let input_bytes = input.as_str().len() as u64;
        let bound = input_bytes * crate::native_text::MAX_DECOMPOSITION_EXPANSION;
        let capacity_blocks = text_capacity_bound(bound).unwrap().div_ceil(512);
        let compute_slots = 32 * (input_bytes + bound + 1).pow(2);
        let compute_blocks = compute_slots.div_ceil(256);
        let work = capacity_blocks + compute_blocks;
        let mut account = v2_text_account(work, 1, 64, input_bytes, 1, bound);
        let mut cursor = account.cursor();
        let result = admit_text_v2(input, &target, &mut cursor, v2_text_next(2 + work + 1))
            .expect("NFKD expansion is admitted")
            .completed()
            .expect("expanded sequence is in range");
        let expected = "صلى الله عليه وسلم";
        assert_eq!(result.retained(), expected);
        assert_eq!(result.retained().chars().count(), 18);

        let mut account = v2_text_account(u64::MAX, 1, 0, u64::MAX, u64::MAX, u64::MAX);
        let cursor = account.cursor();
        let pending = cursor.pending().clone();
        assert!(matches!(
            TextPayload::from_utf8(&[0xf0, 0x28, 0x8c, 0x28]),
            Err(InvalidUtf8 { valid_up_to: 0 })
        ));
        assert_eq!(
            cursor.snapshot().consumed(LimitKind::TextInputBytes),
            Some(0)
        );
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
        assert_eq!(cursor.pending(), &pending);
    }

    #[test]
    #[trace("FR-418-AC-2", "FR-418-AC-9")]
    fn text_v2_size_preflight_denial_precedes_result_and_bulk_grants() {
        let input = TextPayload::from_utf8("e\u{301}".as_bytes()).expect("valid UTF-8");
        let target = TextType::new(1, 1, TextProfile::Nfc).unwrap();
        let mut account = v2_text_account(u64::MAX, 1, 2, 2, u64::MAX, u64::MAX);
        let mut cursor = account.cursor();
        assert!(matches!(
            admit_text_v2(input, &target, &mut cursor, v2_text_next(2)),
            Err(TextV2Error::Preflight(PreflightStop::Denied(record)))
                if record.denied.counter == crate::accounting::v2::Counter::Size(LimitKind::TextInputBytes)
        ));
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
        assert_eq!(cursor.pending().stream_ordinal, 0);
    }
}
