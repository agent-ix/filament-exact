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

use alloc::{alloc::Layout, boxed::Box, string::String};
use core::cmp::Ordering;
use core::str::Chars;
use ix_trace_rs::implements;

use unicode_normalization::{Decompositions, Recompositions, UnicodeNormalization};

use crate::accounting::v2::{
    AdmissionResult, BulkPhase, Cursor, EventDescriptor, EventKind, GrantRequest, PreflightOutcome,
    PreflightStop, SizeIncrement,
};
use crate::accounting::{length_amount, Charge, ChargePoint, LimitKind, Meter};
use crate::comparison::{ComparisonOperator, IllTyped, IllTypedCause};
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

/// A valid UTF-8 scalar has exactly one byte that is not a continuation byte.
/// Callers pass `&str`, so every byte sequence counted here is validated UTF-8.
#[cfg(test)]
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
fn scalar_count(text: &str) -> usize {
    crate::value_funding::permitting(|funding| scalar_count_funded(text, funding))
}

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

/// Admit `payload` into `text_type` under `filament.value.accounting/v1`.
pub fn admit_text(payload: &TextPayload, text_type: &TextType, meter: &mut Meter) -> Outcome<Text> {
    Outcome::from_stop(admit(payload, text_type, meter))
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
    admit_text_v2_with_census(payload, text_type, cursor, next_pending, text_scalar_census)
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-12")]
fn admit_text_v2_with_census(
    payload: TextPayload,
    text_type: &TextType,
    cursor: &mut Cursor<'_>,
    next_pending: EventDescriptor,
    mut scalar_census: impl FnMut(&str, &mut Cursor<'_>) -> Result<u64, TextV2Error>,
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
    let result_next = if first_block.is_some() {
        text_successor(cursor, first_after_result, first_block)?
    } else if normalization.is_some() {
        text_successor(cursor, EventKind::ProjectionRetention, None)?
    } else {
        next_pending.clone()
    };
    let token = match cursor.preflight(GrantRequest {
        event: text_size_event(cursor),
        next_pending: result_next,
        work: 0,
        results: 1,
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
    match cursor.commit(token) {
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
/// funding policy. This constructs a value without scalar evaluation charges;
/// Meter-taking admission and comparison retain their original accounting.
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
        None,
        funding,
        TextPreparation::BorrowNonnormal,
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
pub fn admit_text_reserved(
    payload: TextPayload,
    text_type: &TextType,
    meter: &mut Meter,
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<Outcome<Text>, TextReservationError> {
    let (retained, scalar_count) = match prepare_admission_reserved(
        text_type.profile,
        &payload,
        Some(text_type),
        meter,
        reservation,
    ) {
        Ok(retained) => retained,
        Err(ReservedTextFailure::Meter(stop)) => {
            return Ok(Outcome::from_stop(Err(stop)));
        }
        Err(ReservedTextFailure::Storage(error)) => return Err(error),
    };
    match with_text_reservation(reservation, |funding| {
        meter.charge_funded(
            Charge::new(ChargePoint::TextResultRetain).results(1),
            funding,
        )
    }) {
        Ok(()) => {}
        Err(ReservedTextFailure::Meter(stop)) => return Ok(Outcome::from_stop(Err(stop))),
        Err(ReservedTextFailure::Storage(error)) => return Err(error),
    }
    Ok(Outcome::Completed(Text {
        text_type: *text_type,
        payload,
        retained,
        scalar_count,
    }))
}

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

enum ReservedTextFailure {
    Meter(Stop),
    Storage(TextReservationError),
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

#[cfg(test)]
#[implements("FR-417-AC-4", "FR-418-AC-2", "FR-418-AC-11")]
fn push_text_reserved(
    buffer: &mut String,
    scalar: char,
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<(), TextReservationError> {
    push_text_with_growth(
        buffer,
        scalar,
        reservation,
        TextGrowth::Exact,
        crate::ValueRetention::Kept,
    )
}

enum TextGrowth {
    Exact,
    Geometric,
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11", "FR-418-AC-13")]
fn push_text_with_growth(
    buffer: &mut String,
    scalar: char,
    reservation: &mut (impl Reservation + ?Sized),
    growth: TextGrowth,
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
        let desired = match growth {
            TextGrowth::Exact => required,
            TextGrowth::Geometric => buffer
                .capacity()
                .checked_mul(2)
                .unwrap_or(required)
                .max(8)
                .max(required),
        };
        let desired = if core::alloc::Layout::array::<u8>(desired).is_ok() {
            desired
        } else {
            required
        };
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

#[implements("FR-417-AC-2", "FR-417-AC-3", "FR-418-AC-11", "FR-418-AC-13")]
fn with_text_reservation<T>(
    reservation: &mut (impl Reservation + ?Sized),
    operation: impl FnOnce(
        &mut crate::value_funding::Funding<'_, ReservationDenied>,
    ) -> Result<T, crate::scalar_funding::Failure<ReservationDenied>>,
) -> Result<T, ReservedTextFailure> {
    let mut before = |request| match request {
        crate::ValueFundingRequest::Work { units } => reservation.mechanical_work(units),
        crate::ValueFundingRequest::Reserve { bytes } => reservation.reserve(bytes),
        crate::ValueFundingRequest::InitializePayload {
            retention,
            initialized_bytes,
        } => reservation.initialize_payload(retention, initialized_bytes),
        crate::ValueFundingRequest::InitializeInteger {
            previous_limbs32,
            initialized_limbs32,
        } => reservation.initialize_integer(previous_limbs32, initialized_limbs32),
    };
    operation(&mut crate::value_funding::Funding::new(&mut before)).map_err(|error| match error {
        crate::scalar_funding::Failure::Semantic(stop) => ReservedTextFailure::Meter(stop),
        crate::scalar_funding::Failure::Funding(crate::IdentityCopyError::Policy(_)) => {
            ReservedTextFailure::Storage(TextReservationError::Denied)
        }
        crate::scalar_funding::Failure::Funding(
            crate::IdentityCopyError::Capacity { requested }
            | crate::IdentityCopyError::Allocation { requested },
        ) => ReservedTextFailure::Storage(TextReservationError::Allocation { requested }),
    })
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11", "FR-418-AC-12")]
fn prepare_admission_reserved(
    profile: TextProfile,
    payload: &TextPayload,
    bound: Option<&TextType>,
    meter: &mut Meter,
    reservation: &mut (impl Reservation + ?Sized),
) -> Result<(Option<String>, u64), ReservedTextFailure> {
    with_text_reservation(reservation, |funding| {
        let ([retained], scalar_count) = prepare_selected_funded(
            profile,
            [payload],
            bound,
            Some(meter),
            funding,
            TextPreparation::BorrowNonnormal,
        )?;
        Ok((retained, scalar_count))
    })
}

/// Compare two text values. Operands of different profiles are ill-typed and
/// consume nothing.
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11", "FR-418-AC-12")]
pub fn compare_text(
    operator: ComparisonOperator,
    left: &Text,
    right: &Text,
    meter: &mut Meter,
) -> Result<Outcome<bool>, IllTyped> {
    crate::value_funding::permitting(|funding| {
        compare_text_funded(operator, left, right, meter, funding)
    })
}

/// Compare through Exact-owned work/storage boundaries and the original Meter.
/// Normalizing profiles admit their decomposition workspace, canonical
/// reordering, composition work, and output storage through the same callback.
#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11", "FR-418-AC-12")]
pub fn compare_text_with_funding<E>(
    operator: ComparisonOperator,
    left: &Text,
    right: &Text,
    meter: &mut Meter,
    before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
) -> Result<Result<Outcome<bool>, IllTyped>, crate::ValueFundingError<E>> {
    compare_text_funded(
        operator,
        left,
        right,
        meter,
        &mut crate::value_funding::Funding::new(before),
    )
}

#[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11", "FR-418-AC-12")]
fn compare_text_funded<E>(
    operator: ComparisonOperator,
    left: &Text,
    right: &Text,
    meter: &mut Meter,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<Result<Outcome<bool>, IllTyped>, crate::ValueFundingError<E>> {
    funding.work(1)?;
    let profile = left.text_type.profile;
    if profile != right.text_type.profile {
        return Ok(Err(IllTyped {
            cause: IllTypedCause::DistinctTextProfiles,
        }));
    }
    crate::scalar_funding::finish(compare(
        operator,
        profile,
        [&left.payload, &right.payload],
        meter,
        funding,
    ))
    .map(Ok)
}

fn admit(payload: &TextPayload, text_type: &TextType, meter: &mut Meter) -> Result<Text, Stop> {
    let [retained] = prepare(text_type.profile, [payload], Some(text_type), meter)?;
    meter.charge(Charge::new(ChargePoint::TextResultRetain).results(1))?;
    let scalar_count = length_amount(retained.chars().count());
    Ok(Text {
        text_type: *text_type,
        payload: payload.clone(),
        retained: Some(retained),
        scalar_count,
    })
}

fn compare<E>(
    operator: ComparisonOperator,
    profile: TextProfile,
    payloads: [&TextPayload; 2],
    meter: &mut Meter,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<bool, crate::scalar_funding::Failure<E>> {
    let [left, right] = prepare_funded(profile, payloads, None, meter, funding)?;
    let ordering = profile.order_funded(&left, &right, funding)?;
    Meter::charge_funded(
        meter,
        Charge::new(ChargePoint::TextResultRetain).results(1),
        funding,
    )?;
    Ok(operator.holds(ordering))
}

/// Charge `text.input-bytes` and `text.decode-scalars`, then (for a normalizing
/// profile) `text.normalize-input` and one `text.normalize-output` before each
/// emitted scalar across all operands.
///
/// An admission's length bound refuses as soon as its profile length is
/// known: after `text.input-bytes` for `binary-utf8`, after
/// `text.decode-scalars` for `unicode-scalars`, and after every
/// `text.normalize-output` for a normalizing profile; always before
/// `text.result-retain`.
fn prepare<const N: usize>(
    profile: TextProfile,
    payloads: [&TextPayload; N],
    bound: Option<&TextType>,
    meter: &mut Meter,
) -> Result<[String; N], Stop> {
    crate::value_funding::permitting(|funding| {
        crate::scalar_funding::split(prepare_funded(profile, payloads, bound, meter, funding))
    })
}

#[implements("FR-418-AC-9")]
fn prepare_funded<const N: usize, E>(
    profile: TextProfile,
    payloads: [&TextPayload; N],
    bound: Option<&TextType>,
    meter: &mut Meter,
    funding: &mut crate::value_funding::Funding<'_, E>,
) -> Result<[String; N], crate::scalar_funding::Failure<E>> {
    let (sequences, _) = prepare_selected_funded(
        profile,
        payloads,
        bound,
        Some(meter),
        funding,
        TextPreparation::Copy,
    )?;
    Ok(sequences.map(|sequence| sequence.expect("copying preparation owns each sequence")))
}

#[derive(Clone, Copy)]
enum TextPreparation {
    Copy,
    BorrowNonnormal,
}

#[implements(
    "FR-418-AC-2",
    "FR-418-AC-9",
    "FR-418-AC-11",
    "FR-418-AC-12",
    "FR-417-AC-5",
    "FR-417-AC-6",
    "FR-418-AC-13"
)]
fn prepare_selected_funded<const N: usize, E>(
    profile: TextProfile,
    payloads: [&TextPayload; N],
    bound: Option<&TextType>,
    mut meter: Option<&mut Meter>,
    funding: &mut crate::value_funding::Funding<'_, E>,
    preparation: TextPreparation,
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
    if let Some(meter) = meter.as_deref_mut() {
        Meter::charge_funded(
            meter,
            Charge::new(ChargePoint::TextInputBytes)
                .push_units_funded(LimitKind::TextInputBytes, input_bytes, funding)?
                .push_units_funded(LimitKind::ValueOccurrences, length_amount(N), funding)?,
            funding,
        )?;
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
    if let Some(meter) = meter.as_deref_mut() {
        Meter::charge_funded(
            meter,
            Charge::new(ChargePoint::TextDecodeScalars).push_units_funded(
                LimitKind::TextScalars,
                scalar_count,
                funding,
            )?,
            funding,
        )?;
    }
    let mut sequences = payloads.map(|_| None);
    let Some(form) = profile.normalization() else {
        if profile == TextProfile::UnicodeScalars {
            check_length_funded(bound, &inputs, funding)?;
        }
        if let TextPreparation::Copy = preparation {
            for (input, sequence) in inputs.iter().zip(sequences.iter_mut()) {
                *sequence = Some(crate::identity_copy::copy_text_controlled(
                    input,
                    funding,
                    crate::ValueRetention::Temporary,
                )?);
            }
        }
        return Ok((sequences, scalar_count));
    };
    if let Some(meter) = meter.as_deref_mut() {
        Meter::charge_funded(meter, Charge::new(ChargePoint::TextNormalizeInput), funding)?;
    }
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
            if let Some(meter) = meter.as_deref_mut() {
                Meter::charge_funded(
                    meter,
                    Charge::new(ChargePoint::TextNormalizeOutput).push_units_funded(
                        LimitKind::NormalizedScalars,
                        emitted,
                        funding,
                    )?,
                    funding,
                )?;
            }
            let retention = match preparation {
                TextPreparation::Copy => crate::ValueRetention::Temporary,
                TextPreparation::BorrowNonnormal => crate::ValueRetention::Kept,
            };
            let mut adapter = FundedTextReservation {
                funding,
                failure: None,
            };
            let growth = match preparation {
                TextPreparation::Copy => TextGrowth::Geometric,
                TextPreparation::BorrowNonnormal => TextGrowth::Exact,
            };
            let result = push_text_with_growth(sequence, scalar, &mut adapter, growth, retention);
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
    use alloc::borrow::ToOwned;

    use super::*;
    use crate::accounting::ScalarLimits;
    use crate::reservation::ReservationDenied;
    use alloc::vec::Vec;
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
            admit_text_v2(input, &target, &mut cursor, v2_text_next(1)),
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

    #[derive(Default)]
    struct Recorder {
        requests: Vec<usize>,
        deny_at: Option<usize>,
        remaining: Option<usize>,
    }

    impl Recorder {
        fn new() -> Self {
            Self {
                requests: Vec::with_capacity(16),
                deny_at: None,
                remaining: None,
            }
        }

        fn limited(bytes: usize) -> Self {
            Self {
                requests: Vec::with_capacity(16),
                deny_at: None,
                remaining: Some(bytes),
            }
        }
    }

    impl Reservation for Recorder {
        fn reserve(&mut self, bytes: usize) -> Result<(), ReservationDenied> {
            if self.deny_at == Some(self.requests.len())
                || self.remaining.is_some_and(|remaining| bytes > remaining)
            {
                return Err(ReservationDenied);
            }
            if let Some(remaining) = &mut self.remaining {
                *remaining -= bytes;
            }
            self.requests.push(bytes);
            Ok(())
        }
    }

    fn generous_meter() -> Meter {
        Meter::new(ScalarLimits {
            integer_bits: u64::MAX,
            decimal_digits: u64::MAX,
            scale_expansion: u64::MAX,
            text_input_bytes: u64::MAX,
            text_scalars: u64::MAX,
            normalized_scalars: u64::MAX,
            unit_edges: u64::MAX,
            value_occurrences: u64::MAX,
            work_units: u64::MAX,
            result_units: u64::MAX,
            projection_bytes: u64::MAX,
        })
    }

    #[test]
    #[trace(
        "FR-417-AC-1",
        "FR-417-AC-2",
        "FR-417-AC-3",
        "FR-417-AC-4",
        "FR-418-AC-12"
    )]
    fn reserved_payload_and_admission_preserve_text_and_normalization_storage() {
        let mut reservation = Recorder::new();
        assert!(matches!(
            TextPayload::from_utf8_reserved(&[0x80], &mut reservation),
            Err(TextPayloadError::InvalidUtf8(_))
        ));
        assert!(reservation.requests.is_empty());
        let empty = TextPayload::from_utf8_reserved(b"", &mut reservation).expect("empty UTF-8");
        assert!(reservation.requests.is_empty());
        drop(empty);

        let _ = allocation_counter::measure(|| {
            let _ = String::from("warm");
        });
        let mut payload_result = None;
        let input_info = allocation_counter::measure(|| {
            payload_result = Some(
                TextPayload::from_utf8_reserved("é".as_bytes(), &mut reservation)
                    .expect("valid UTF-8"),
            );
        });
        let payload = payload_result.expect("payload result");
        assert_eq!(payload.as_str(), "é");
        assert_eq!(reservation.requests, [2]);
        assert_eq!(
            input_info.bytes_total,
            reservation.requests.iter().sum::<usize>() as u64
        );
        let original = TextPayload::from_source_literal("é", "\"é\"");
        let text_type = TextType::new(2, 2, TextProfile::Nfd).expect("valid bounds");
        let mut meter = generous_meter();
        let mut admission = Recorder::new();
        let mut admitted_result = None;
        let output_info = allocation_counter::measure(|| {
            admitted_result = Some(
                admit_text_reserved(original, &text_type, &mut meter, &mut admission)
                    .expect("storage admitted")
                    .completed()
                    .expect("scalar meter admitted"),
            );
        });
        let admitted = admitted_result.expect("admission result");
        assert_eq!(admitted.retained(), "e\u{301}");
        assert_eq!(admitted.payload().as_str(), "é");
        assert_eq!(
            admitted.payload().provenance(),
            &TextProvenance::SourceLiteral(Box::from("\"é\""))
        );
        #[cfg(not(feature = "test-support"))]
        assert_eq!(admission.requests.last(), Some(&3));
        #[cfg(feature = "test-support")]
        assert_eq!(admission.requests.last(), Some(&3));
        assert_eq!(
            output_info.bytes_total,
            admission.requests.iter().sum::<usize>() as u64,
            "{output_info:?}"
        );
        assert_eq!(meter.consumed(LimitKind::TextScalars), 1);

        let total: usize = admission.requests.iter().sum();
        let payload = TextPayload::from_source_literal("é", "\"é\"");
        let mut exact_meter = generous_meter();
        let mut exact = Recorder::limited(total);
        assert!(
            admit_text_reserved(payload, &text_type, &mut exact_meter, &mut exact)
                .expect("exact storage admitted")
                .completed()
                .is_some()
        );
        assert_eq!(exact.requests, admission.requests);
        assert_eq!(exact.remaining, Some(0));

        let payload = TextPayload::from_source_literal("é", "\"é\"");
        let mut short_meter = generous_meter();
        let mut one_byte_short = Recorder::limited(total - 1);
        let mut short_result = None;
        let short_info = allocation_counter::measure(|| {
            short_result = Some(admit_text_reserved(
                payload,
                &text_type,
                &mut short_meter,
                &mut one_byte_short,
            ));
        });
        assert!(matches!(
            short_result,
            Some(Err(TextReservationError::Denied))
        ));
        assert_eq!(
            one_byte_short.requests,
            admission.requests[..admission.requests.len() - 1]
        );
        assert_eq!(
            one_byte_short.remaining,
            Some(
                total
                    - 1
                    - admission.requests[..admission.requests.len() - 1]
                        .iter()
                        .sum::<usize>()
            )
        );
        assert_eq!(short_info.count_total, admission.requests.len() as u64 - 1);
        assert_eq!(
            short_info.bytes_total,
            admission.requests[..admission.requests.len() - 1]
                .iter()
                .sum::<usize>() as u64
        );

        for denied_request in 0..admission.requests.len() {
            let mut denied = Recorder {
                requests: Vec::with_capacity(16),
                deny_at: Some(denied_request),
                remaining: None,
            };
            let payload = TextPayload::from_source_literal("é", "\"é\"");
            let mut meter = generous_meter();
            assert!(matches!(
                admit_text_reserved(payload, &text_type, &mut meter, &mut denied),
                Err(TextReservationError::Denied)
            ));
            assert_eq!(denied.requests, admission.requests[..denied_request]);
            let expected_scalars = if cfg!(feature = "test-support") && denied_request == 0 {
                0
            } else {
                1
            };
            assert_eq!(meter.consumed(LimitKind::TextScalars), expected_scalars);
        }

        let payload = TextPayload::from_source_literal("é", "\"é\"");
        let mut limits = *generous_meter().limits();
        limits.text_scalars = 0;
        let mut meter = Meter::new(limits);
        let mut no_storage = Recorder::new();
        assert!(matches!(
            admit_text_reserved(payload, &text_type, &mut meter, &mut no_storage),
            Ok(Outcome::Incomplete(_))
        ));
        #[cfg(not(feature = "test-support"))]
        assert!(no_storage.requests.is_empty());
        #[cfg(feature = "test-support")]
        assert_eq!(
            no_storage.requests,
            [4 * core::mem::size_of::<crate::AdmittedCharge>()],
            "only the earlier admitted input charge creates a diagnostic log block"
        );
    }

    #[test]
    #[trace("FR-417-AC-2", "FR-417-AC-3", "FR-417-AC-4", "FR-418-AC-12")]
    fn reserved_admission_normalization_matches_existing_profiles_for_both_provenances() {
        for profile in TextProfile::ALL {
            let text_type = TextType::new(0, u64::MAX, profile).expect("valid bounds");
            for source_literal in [false, true] {
                let payload = if source_literal {
                    TextPayload::from_source_literal("e\u{301}", "\"e\\u0301\"")
                } else {
                    TextPayload::from_utf8("e\u{301}".as_bytes()).expect("valid UTF-8")
                };
                let baseline_payload = payload.clone();
                let mut baseline_meter = generous_meter();
                let baseline = admit_text(&baseline_payload, &text_type, &mut baseline_meter);
                let mut meter = generous_meter();
                let mut reservation = Recorder::new();
                let outcome =
                    admit_text_reserved(payload, &text_type, &mut meter, &mut reservation)
                        .expect("all storage admitted");
                let baseline = baseline.completed().expect("within maximum");
                let outcome = outcome.completed().expect("within maximum");
                assert_eq!(outcome.retained(), baseline.retained(), "{profile:?}");
                assert_eq!(outcome.payload().as_str(), baseline.payload().as_str());
                assert_eq!(
                    outcome.payload().provenance(),
                    baseline.payload().provenance()
                );
                assert_eq!(outcome.length(), baseline.length(), "{profile:?}");
                assert_eq!(
                    meter.consumed(LimitKind::TextScalars),
                    baseline_meter.consumed(LimitKind::TextScalars)
                );
                if profile.normalization().is_none() {
                    #[cfg(not(feature = "test-support"))]
                    assert!(reservation.requests.is_empty(), "{profile:?}");
                    #[cfg(feature = "test-support")]
                    assert!(
                        reservation.requests.iter().all(
                            |bytes| *bytes == 4 * core::mem::size_of::<crate::AdmittedCharge>()
                        ),
                        "only the actual diagnostic log block, {profile:?}"
                    );
                } else {
                    assert!(!reservation.requests.is_empty(), "{profile:?}");
                }
            }
        }
    }

    /// a runtime UTF-8 payload within its declared length bounds is
    /// admitted unchanged.
    #[test]
    fn utf8_payload_within_bound_is_admitted() {
        let payload = TextPayload::from_utf8("café".as_bytes()).unwrap();
        assert_eq!(payload.as_str(), "café");
        let text_type = TextType::new(0, 10, TextProfile::UnicodeScalars).unwrap();
        let mut meter = generous_meter();
        let outcome = admit_text(&payload, &text_type, &mut meter);
        let text = outcome.completed().expect("within the declared bound");
        assert_eq!(text.retained(), "café");
    }

    /// a payload longer than the declared maximum is refused with
    /// `TextLengthOutOfDomain`, never silently truncated.
    #[test]
    fn admit_refuses_past_the_declared_maximum() {
        let payload = TextPayload::from_utf8("hello".as_bytes()).unwrap();
        let text_type = TextType::new(0, 3, TextProfile::UnicodeScalars).unwrap();
        let mut meter = generous_meter();
        let outcome = admit_text(&payload, &text_type, &mut meter);
        assert!(matches!(
            outcome,
            Outcome::Refused(Refusal::TextLengthOutOfDomain { target }) if target == text_type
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
    #[trace("FR-418-AC-12")]
    fn funded_normalization_matches_unicode_17_and_stops_at_first_denial() {
        use crate::native_text::normalize_funded;
        use crate::native_text::NormalizeFailure;
        use crate::value_funding::Funding;

        let inputs = ["a\u{0315}\u{0300}", "\u{1F82}", "\u{FB03}", "\u{AC01}"];
        for input in inputs {
            for form in [
                NormalizationForm::Nfc,
                NormalizationForm::Nfd,
                NormalizationForm::Nfkc,
                NormalizationForm::Nfkd,
            ] {
                let expected: Vec<u32> = form.apply(input).map(u32::from).collect();
                let mut events = Vec::new();
                let normalized = {
                    let mut callback = |event| {
                        events.push(event);
                        Ok::<(), usize>(())
                    };
                    let mut funding = Funding::new(&mut callback);
                    normalize_funded(form, input, &mut funding).expect("funding admitted")
                };
                assert_eq!(
                    normalized
                        .iter()
                        .map(|value| value.scalar)
                        .collect::<Vec<_>>(),
                    expected,
                    "{form:?} of {input:?}"
                );
                assert!(events
                    .iter()
                    .any(|event| matches!(event, crate::ValueFundingRequest::Work { .. })));
                assert!(events
                    .iter()
                    .any(|event| matches!(event, crate::ValueFundingRequest::Reserve { .. })));
                assert!(events.iter().any(|event| matches!(
                    event,
                    crate::ValueFundingRequest::InitializePayload { .. }
                )));
            }
        }

        let input = "a\u{0315}\u{0300}";
        let form = NormalizationForm::Nfc;
        let mut admitted = Vec::new();
        {
            let mut callback = |event| {
                admitted.push(event);
                Ok::<(), usize>(())
            };
            let mut funding = Funding::new(&mut callback);
            normalize_funded(form, input, &mut funding).expect("funding admitted");
        }
        for denied_at in 0..admitted.len() {
            let mut attempted = Vec::new();
            let result = {
                let mut callback = |event| {
                    let index = attempted.len();
                    attempted.push(event);
                    if index == denied_at {
                        Err(index)
                    } else {
                        Ok(())
                    }
                };
                let mut funding = Funding::new(&mut callback);
                normalize_funded(form, input, &mut funding)
            };
            assert!(matches!(
                result,
                Err(NormalizeFailure::Funding(crate::IdentityCopyError::Policy(index)))
                    if index == denied_at
            ));
            assert_eq!(attempted, admitted[..=denied_at]);
        }

        let mut callback = |_| Ok::<(), ()>(());
        let mut funding = Funding::new(&mut callback);
        funding.native = |_| false;
        assert!(matches!(
            normalize_funded(NormalizationForm::Nfd, "é", &mut funding),
            Err(NormalizeFailure::Funding(
                crate::IdentityCopyError::Allocation { requested }
            )) if requested > 0
        ));
    }

    #[test]
    fn admitted_lengths_and_decode_charges_match_scalar_counts() {
        let input = "🦀e\u{301}€";
        let payload = TextPayload::from_utf8(input.as_bytes()).unwrap();
        let decoded = length_amount(input.chars().count());

        for profile in TextProfile::ALL {
            let mut meter = generous_meter();
            let expected: String = match profile.normalization() {
                Some(form) => form.apply(input).collect(),
                None => input.to_owned(),
            };
            let length = if profile == TextProfile::BinaryUtf8 {
                length_amount(expected.len())
            } else {
                length_amount(expected.chars().count())
            };
            let text_type = TextType::new(length, length, profile).unwrap();
            let admitted = admit_text(&payload, &text_type, &mut meter)
                .completed()
                .expect("exact profile length is admitted");
            assert_eq!(admitted.retained(), expected, "{profile:?}");
            assert_eq!(admitted.length(), length, "{profile:?}");
            assert_eq!(
                meter.consumed(LimitKind::TextScalars),
                decoded,
                "{profile:?}"
            );
            #[cfg(feature = "test-support")]
            {
                let charges = meter.admitted_charges();
                assert_eq!(charges[0].point, ChargePoint::TextInputBytes);
                assert_eq!(charges[1].point, ChargePoint::TextDecodeScalars);
                assert_eq!(charges[1].text_scalars, Some(decoded));
                assert_eq!(charges.last().unwrap().point, ChargePoint::TextResultRetain);
                if profile.normalization().is_some() {
                    assert_eq!(charges[2].point, ChargePoint::TextNormalizeInput);
                    assert!(charges[3..charges.len() - 1]
                        .iter()
                        .all(|charge| charge.point == ChargePoint::TextNormalizeOutput));
                }
            }

            let too_short = TextType::new(0, length - 1, profile).unwrap();
            let mut meter = generous_meter();
            assert!(matches!(
                admit_text(&payload, &too_short, &mut meter),
                Outcome::Refused(Refusal::TextLengthOutOfDomain { target }) if target == too_short
            ));
        }

        let mut limits = *generous_meter().limits();
        limits.text_scalars = decoded - 1;
        let mut meter = Meter::new(limits);
        let text_type = TextType::new(0, decoded, TextProfile::UnicodeScalars).unwrap();
        let Outcome::Incomplete(incomplete) = admit_text(&payload, &text_type, &mut meter) else {
            panic!("decode charge must refuse above its scalar limit");
        };
        assert_eq!(incomplete.charge_point, ChargePoint::TextDecodeScalars);
        assert_eq!(incomplete.limit_kind, LimitKind::TextScalars);
        assert_eq!(incomplete.next_charge, decoded.into());
        assert_eq!(meter.consumed(LimitKind::TextScalars), 0);

        assert_eq!(
            TextPayload::from_utf8(&[0x80]),
            Err(InvalidUtf8 { valid_up_to: 0 })
        );
    }
    #[trace("FR-418-AC-2", "FR-418-AC-11")]
    #[test]
    fn initialized_text_lengths_include_spare_capacity_and_deny_before_append() {
        struct Logical {
            lengths: Vec<usize>,
            reserves: usize,
            deny: bool,
        }
        impl Reservation for Logical {
            fn reserve(&mut self, _: usize) -> Result<(), ReservationDenied> {
                self.reserves += 1;
                Ok(())
            }
            fn initialize_payload(
                &mut self,
                _retention: crate::ValueRetention,
                bytes: usize,
            ) -> Result<(), ReservationDenied> {
                self.lengths.push(bytes);
                if self.deny {
                    Err(ReservationDenied)
                } else {
                    Ok(())
                }
            }
        }
        let mut owner = Logical {
            lengths: Vec::new(),
            reserves: 0,
            deny: false,
        };
        let mut text = String::with_capacity(32);
        text.push_str("prefix");
        push_text_reserved(&mut text, 'é', &mut owner).unwrap();
        assert_eq!(owner.lengths, [2]);
        assert_eq!(owner.reserves, 0);
        owner.deny = true;
        assert_eq!(
            push_text_reserved(&mut text, 'x', &mut owner),
            Err(TextReservationError::Denied)
        );
        assert_eq!(text, "prefixé");
        assert_eq!(owner.lengths, [2, 1]);
        assert_eq!(owner.reserves, 0);
    }

    #[trace(
        "FR-418-AC-11",
        "FR-418-AC-12",
        "FR-418-AC-13",
        "FR-417-AC-1",
        "FR-417-AC-2"
    )]
    #[test]
    fn reserved_text_initializes_input_once_and_only_distinct_normalized_output() {
        struct Logical(Vec<(crate::ValueRetention, usize)>);
        impl Reservation for Logical {
            fn reserve(&mut self, _: usize) -> Result<(), ReservationDenied> {
                Ok(())
            }
            fn initialize_payload(
                &mut self,
                retention: crate::ValueRetention,
                bytes: usize,
            ) -> Result<(), ReservationDenied> {
                self.0.push((retention, bytes));
                Ok(())
            }
        }
        for profile in [
            TextProfile::BinaryUtf8,
            TextProfile::UnicodeScalars,
            TextProfile::Nfd,
        ] {
            let mut owner = Logical(Vec::new());
            let mut borrowed = &mut owner;
            let payload = TextPayload::from_utf8_reserved("é".as_bytes(), &mut borrowed).unwrap();
            let target = TextType::new(0, 4, profile).unwrap();
            let mut meter = generous_meter();
            let result = admit_text_reserved(payload, &target, &mut meter, &mut borrowed)
                .unwrap()
                .completed()
                .unwrap();
            #[cfg(feature = "test-support")]
            {
                let record_bytes = core::mem::size_of::<crate::AdmittedCharge>();
                assert_eq!(
                    owner
                        .0
                        .iter()
                        .filter(|(_, bytes)| *bytes == record_bytes)
                        .count() as u64,
                    meter.admission_count()
                );
                owner.0.retain(|(_, bytes)| *bytes != record_bytes);
            }
            if profile == TextProfile::Nfd {
                assert_eq!(owner.0.first(), Some(&(crate::ValueRetention::Kept, 2)));
                assert_eq!(owner.0.len(), 5);
                assert!(owner.0[1..3].iter().all(|(retention, bytes)| {
                    *retention == crate::ValueRetention::Temporary && *bytes > 0
                }));
                assert_eq!(
                    &owner.0[3..],
                    &[
                        (crate::ValueRetention::Kept, 1),
                        (crate::ValueRetention::Kept, 2)
                    ]
                );
                assert_eq!(result.retained(), "e\u{301}");
            } else {
                assert_eq!(
                    owner.0,
                    [(crate::ValueRetention::Kept, 2)],
                    "moving an aliasing payload does not initialize a second buffer"
                );
                assert_eq!(result.retained(), "é");
            }
        }
    }
    #[trace("FR-418-AC-11")]
    #[test]
    fn borrowed_text_storage_view_distinguishes_equal_legacy_and_reserved_buffers() {
        for profile in [TextProfile::BinaryUtf8, TextProfile::UnicodeScalars] {
            let target = TextType::new(0, 4, profile).unwrap();
            let payload = TextPayload::from_utf8(b"same").unwrap();
            let legacy = admit_text(&payload, &target, &mut generous_meter())
                .completed()
                .unwrap();
            let reserved = admit_text_reserved(
                payload,
                &target,
                &mut generous_meter(),
                &mut crate::reservation::Unlimited,
            )
            .unwrap()
            .completed()
            .unwrap();
            assert_eq!(legacy.retained(), reserved.retained());
            assert_eq!(legacy.text_type(), reserved.text_type());
            assert_eq!(legacy.retained_storage(), Some("same"));
            assert_eq!(reserved.retained_storage(), None);
            assert_eq!(legacy.clone().retained_storage(), Some("same"));
            assert_eq!(reserved.clone().retained_storage(), None);
        }
    }

    #[test]
    #[trace("FR-417-AC-6", "FR-418-AC-13")]
    fn native_literal_text_preserves_admitted_allocator_failure() {
        let declared = TextType::new(0, 8, TextProfile::Nfc).unwrap();
        let mut events = Vec::new();
        let mut policy = |event| {
            events.push(event);
            Ok::<_, &'static str>(())
        };
        let mut funding = crate::value_funding::Funding::new(&mut policy);
        funding.native = |_| false;
        let result = construct_text_funded("é", &declared, &mut funding);
        assert!(matches!(
            result,
            Err(crate::scalar_funding::Failure::Funding(
                crate::ValueFundingError::Allocation { requested: 2 }
            ))
        ));
        assert_eq!(
            events.last(),
            Some(&crate::ValueFundingRequest::Reserve { bytes: 2 })
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, crate::ValueFundingRequest::Reserve { .. }))
                .count(),
            1
        );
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
        let result = admit_text_v2(input, &target, &mut cursor, v2_text_next(1 + work + 1))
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
        assert!(matches!(
            admit_text_v2(input, &target, &mut cursor, v2_text_next(1 + work + 1)),
            Err(TextV2Error::Admission(AdmissionResult::Denied(record)))
                if record.denied.counter == crate::accounting::v2::Counter::Projection
        ));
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
        let result = admit_text_v2(input, &target, &mut cursor, v2_text_next(1))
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
    #[trace("FR-418-AC-2", "FR-418-AC-9")]
    fn text_v2_size_preflight_denial_precedes_result_and_bulk_grants() {
        let input = TextPayload::from_utf8("e\u{301}".as_bytes()).expect("valid UTF-8");
        let target = TextType::new(1, 1, TextProfile::Nfc).unwrap();
        let mut account = v2_text_account(u64::MAX, 1, 2, 2, u64::MAX, u64::MAX);
        let mut cursor = account.cursor();
        assert!(matches!(
            admit_text_v2(input, &target, &mut cursor, v2_text_next(1)),
            Err(TextV2Error::Preflight(PreflightStop::Denied(record)))
                if record.denied.counter == crate::accounting::v2::Counter::Size(LimitKind::TextInputBytes)
        ));
        assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));
        assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
        assert_eq!(cursor.pending().stream_ordinal, 0);
    }
}
