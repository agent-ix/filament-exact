// SPDX-License-Identifier: AGPL-3.0-or-later
//! Host admission of a native Text from raw parts. It decodes with `std` and
//! the owner admission, so it is not part of the proof path of FR-404.

use super::{NativeText, NativeTextRefusal, NATIVE_TEXT_CAPACITY};
use crate::bounds::{length_amount, Bounds, LimitKind};
use crate::outcome::Stop;
use crate::text::{TextNotAdmittedCause, TextProfile, TextType};

impl NativeText {
    /// Construct a fixed-capacity text through the same semantic admission as
    /// the general carrier, then copy its admitted bytes under the shared cancel.
    pub fn construct(
        text_type: TextType,
        payload: &[u8],
        retained: &[u8],
        bounds: &Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, Stop> {
        bounds.poll()?;
        bounds.check(LimitKind::TextInputBytes, length_amount(payload.len()))?;
        bounds.check(LimitKind::ValueOccurrences, 1)?;
        if payload.len() > NATIVE_TEXT_CAPACITY || retained.len() > NATIVE_TEXT_CAPACITY {
            return Err(Stop::Physical(crate::PhysicalStop::Capacity {
                requested: crate::Needed::Exact(length_amount(payload.len().max(retained.len()))),
            }));
        }
        let invalid = || {
            Stop::Semantic(crate::SemanticStop::NativeText(
                NativeTextRefusal::NotAdmitted(TextNotAdmittedCause::RetainedNotNormalForm),
            ))
        };
        let payload_text = core::str::from_utf8(payload).map_err(|_| invalid())?;
        let retained_text = core::str::from_utf8(retained).map_err(|_| invalid())?;
        for (index, _) in payload_text.chars().enumerate() {
            bounds.poll()?;
            bounds.check(LimitKind::TextScalars, length_amount(index + 1))?;
        }
        for (index, _) in retained_text.chars().enumerate() {
            bounds.poll()?;
            if text_type.profile().normalization().is_some() {
                bounds.check(LimitKind::NormalizedScalars, length_amount(index + 1))?;
            }
        }
        if text_type.profile().normalization().is_some() {
            let general =
                crate::text_from_str(payload_text, &text_type, bounds, storage).into_stop()?;
            if general.retained() != retained_text {
                return Err(invalid());
            }
        } else {
            for (left, right) in payload.iter().zip(retained) {
                bounds.poll()?;
                if left != right {
                    return Err(invalid());
                }
            }
            if payload.len() != retained.len() {
                return Err(invalid());
            }
        }
        let length = if text_type.profile() == TextProfile::BinaryUtf8 {
            retained.len()
        } else {
            retained_text.chars().count()
        };
        let length = length_amount(length);
        if length < text_type.min() || length > text_type.max() {
            return Err(Stop::Semantic(crate::SemanticStop::Refused(
                crate::Refusal::TextLengthOutOfDomain { target: text_type },
            )));
        }
        let mut result = NativeText {
            profile: text_type.profile(),
            payload: [0; NATIVE_TEXT_CAPACITY],
            payload_len: payload.len(),
            retained: [0; NATIVE_TEXT_CAPACITY],
            retained_len: retained.len(),
        };
        for (index, byte) in payload.iter().copied().enumerate() {
            bounds.poll()?;
            result.payload[index] = byte;
        }
        for (index, byte) in retained.iter().copied().enumerate() {
            bounds.poll()?;
            result.retained[index] = byte;
        }
        Ok(result)
    }
}
