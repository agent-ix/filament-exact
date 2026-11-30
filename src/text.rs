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

use alloc::{borrow::ToOwned, boxed::Box, string::String};
use core::cmp::Ordering;
use core::str::Chars;
use ix_trace_rs::implements;

use unicode_normalization::{Decompositions, Recompositions, UnicodeNormalization};

use crate::accounting::{length_amount, Charge, ChargePoint, LimitKind, Meter};
use crate::comparison::{ComparisonOperator, IllTyped, IllTypedCause};
use crate::outcome::{Outcome, Refusal, Stop};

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
fn scalar_count(text: &str) -> usize {
    text.as_bytes()
        .iter()
        .filter(|byte| **byte & 0xc0 != 0x80)
        .count()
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
    pub fn length(self, retained: &str) -> u64 {
        let count = match self {
            Self::BinaryUtf8 => retained.len(),
            Self::UnicodeScalars | Self::Nfc | Self::Nfd | Self::Nfkc | Self::Nfkd => {
                scalar_count(retained)
            }
        };
        length_amount(count)
    }

    /// `pub`, not `fn`-private: a caller's own text comparison calls it
    /// directly, the same reasoning as
    /// [`Self::length`] above.
    pub fn order(self, left: &str, right: &str) -> Ordering {
        match self {
            Self::BinaryUtf8 => left.as_bytes().cmp(right.as_bytes()),
            Self::UnicodeScalars | Self::Nfc | Self::Nfd | Self::Nfkc | Self::Nfkd => {
                left.chars().cmp(right.chars())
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
    pub fn admits(&self, retained: &str) -> bool {
        (self.min..=self.max).contains(&self.profile.length(retained))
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
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum TextProvenance {
    /// A source literal with its exact quoted spelling.
    SourceLiteral(Box<str>),
    /// Validated runtime payload bytes.
    Runtime,
}

/// A validated text payload: the canonical UTF-8 encoding of a Unicode scalar
/// sequence plus its provenance.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct TextPayload {
    text: Box<str>,
    provenance: TextProvenance,
}

impl TextPayload {
    /// Read runtime payload bytes; invalid UTF-8 refuses before any profile.
    pub fn from_utf8(bytes: &[u8]) -> Result<Self, InvalidUtf8> {
        let text = core::str::from_utf8(bytes).map_err(|error| InvalidUtf8 {
            valid_up_to: error.valid_up_to(),
        })?;
        Ok(Self {
            text: text.into(),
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
        Self {
            text: text.into(),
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
        self.text.len().saturating_add(match &self.provenance {
            TextProvenance::SourceLiteral(spelling) => spelling.len(),
            TextProvenance::Runtime => 0,
        })
    }
}

/// A completed text value of one [`TextType`].
#[derive(Clone, Debug)]
pub struct Text {
    text_type: TextType,
    payload: TextPayload,
    retained: Box<str>,
}

impl Text {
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
        &self.retained
    }

    /// Profile length of the retained sequence.
    pub fn length(&self) -> u64 {
        self.text_type.profile.length(&self.retained)
    }

    #[implements("FR-379-AC-8")]
    pub(crate) fn retained_bytes(&self) -> usize {
        self.payload
            .retained_bytes()
            .saturating_add(self.retained.len())
    }
}

/// Admit `payload` into `text_type` under `filament.value.accounting/v1`.
pub fn admit_text(payload: &TextPayload, text_type: &TextType, meter: &mut Meter) -> Outcome<Text> {
    Outcome::from_stop(admit(payload, text_type, meter))
}

/// Compare two text values. Operands of different profiles are ill-typed and
/// consume nothing.
pub fn compare_text(
    operator: ComparisonOperator,
    left: &Text,
    right: &Text,
    meter: &mut Meter,
) -> Result<Outcome<bool>, IllTyped> {
    let profile = left.text_type.profile;
    if profile != right.text_type.profile {
        return Err(IllTyped {
            cause: IllTypedCause::DistinctTextProfiles,
        });
    }
    Ok(Outcome::from_stop(compare(
        operator,
        profile,
        [&left.payload, &right.payload],
        meter,
    )))
}

fn admit(payload: &TextPayload, text_type: &TextType, meter: &mut Meter) -> Result<Text, Stop> {
    let [retained] = prepare(text_type.profile, [payload], Some(text_type), meter)?;
    meter.charge(Charge::new(ChargePoint::TextResultRetain).results(1))?;
    Ok(Text {
        text_type: *text_type,
        payload: payload.clone(),
        retained: retained.into(),
    })
}

fn compare(
    operator: ComparisonOperator,
    profile: TextProfile,
    payloads: [&TextPayload; 2],
    meter: &mut Meter,
) -> Result<bool, Stop> {
    let [left, right] = prepare(profile, payloads, None, meter)?;
    let ordering = profile.order(&left, &right);
    meter.charge(Charge::new(ChargePoint::TextResultRetain).results(1))?;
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
    let sum = |measure: fn(&str) -> usize| {
        payloads.iter().fold(0_u64, |total, payload| {
            // Each length is at most `isize::MAX`, so the few payloads of one
            // operation sum far below `u64::MAX`.
            total
                .checked_add(length_amount(measure(payload.as_str())))
                .expect("the payload lengths of one text operation sum within u64")
        })
    };
    let inputs = payloads.map(TextPayload::as_str);
    meter.charge(
        Charge::new(ChargePoint::TextInputBytes)
            .size(LimitKind::TextInputBytes, sum(str::len))
            .size(LimitKind::ValueOccurrences, length_amount(N)),
    )?;
    if profile == TextProfile::BinaryUtf8 {
        check_length(bound, &inputs)?;
    }
    meter.charge(
        Charge::new(ChargePoint::TextDecodeScalars).size(LimitKind::TextScalars, sum(scalar_count)),
    )?;
    // Non-normalizing profiles charge no `text.normalize-*` point.
    let Some(form) = profile.normalization() else {
        if profile == TextProfile::UnicodeScalars {
            check_length(bound, &inputs)?;
        }
        return Ok(inputs.map(str::to_owned));
    };
    meter.charge(Charge::new(ChargePoint::TextNormalizeInput))?;
    let mut emitted = 0_u64;
    let mut sequences = payloads.map(|_| String::new());
    for (input, sequence) in inputs.iter().zip(sequences.iter_mut()) {
        for scalar in form.apply(input) {
            emitted = emitted.saturating_add(1);
            meter.charge(
                Charge::new(ChargePoint::TextNormalizeOutput)
                    .size(LimitKind::NormalizedScalars, emitted),
            )?;
            sequence.push(scalar);
        }
    }
    check_length(bound, &sequences.each_ref().map(String::as_str))?;
    Ok(sequences)
}

/// Refuse a retained sequence outside an admission's declared length bounds.
fn check_length(bound: Option<&TextType>, sequences: &[&str]) -> Result<(), Stop> {
    match bound {
        Some(text_type) if !sequences.iter().all(|sequence| text_type.admits(sequence)) => {
            Err(Stop::Refused(Refusal::TextLengthOutOfDomain {
                target: *text_type,
            }))
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::accounting::ScalarLimits;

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
        })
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
}
