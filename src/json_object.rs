// SPDX-License-Identifier: AGPL-3.0-or-later
//! A JSON value retained as canonical RFC 8785 text.

use alloc::string::String;
use core::fmt;
use ix_trace_rs::implements;

/// Why JSON text could not become an admitted canonical JSON value.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum JsonObjectError {
    /// The input is not a valid JSON value.
    #[error("invalid JSON text")]
    InvalidJson,
    /// Storage for canonical JSON text could not be reserved.
    #[error("storage for canonical JSON text could not be reserved")]
    Allocation,
}

/// A JSON value held in its canonical RFC 8785 spelling.
///
/// The payload is private: with the `json-object` feature, values can enter
/// through `from_json_text`, which parses and canonicalizes their text. Equal
/// JSON values therefore have equal retained bytes regardless of
/// object-member insertion order.
#[derive(Eq, PartialEq)]
pub struct JsonObject(String);

impl fmt::Debug for JsonObject {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl Clone for JsonObject {
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    fn clone(&self) -> Self {
        crate::value_funding::permitting(|funding| self.copy_funded(funding))
    }
}
impl JsonObject {
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub(crate) fn copy_funded<E>(
        &self,
        funding: &mut crate::value_funding::Funding<'_, E>,
    ) -> Result<Self, crate::ValueFundingError<E>> {
        crate::identity_copy::copy_text_controlled(&self.0, funding, crate::ValueRetention::Kept)
            .map(Self)
    }

    /// Parse and canonicalize one JSON value.
    ///
    /// # Errors
    ///
    /// [`JsonObjectError::InvalidJson`] for malformed JSON, or
    /// [`JsonObjectError::Allocation`] if output storage cannot be reserved.
    #[cfg(feature = "json-object")]
    #[implements("FR-385-AC-8", "FR-385-AC-10")]
    pub fn from_json_text(text: &str) -> Result<Self, JsonObjectError> {
        let mut policy = |_| Ok::<(), core::convert::Infallible>(());
        match Self::from_json_text_with_funding(text, &mut policy) {
            Err(crate::IdentityCopyError::Cancelled(_))
            | Err(crate::IdentityCopyError::Storage(_)) => {
                unreachable!("unbounded JSON construction has no evaluation context")
            }
            Ok(result) => result,
            Err(crate::ValueFundingError::Policy(never)) => match never {},
            Err(
                crate::ValueFundingError::Capacity { .. }
                | crate::ValueFundingError::Allocation { .. },
            ) => Err(JsonObjectError::Allocation),
        }
    }

    /// Parse and canonicalize JSON using the original caller's mechanical policy.
    /// Semantic invalid JSON is the inner refusal; no partial value is published.
    ///
    /// # Errors
    /// The outer error retains the original policy refusal, impossible capacity,
    /// or admitted native allocation failure. The inner error is invalid JSON.
    #[cfg(feature = "json-object")]
    #[implements("FR-385-AC-8", "FR-385-AC-9", "FR-385-AC-10", "FR-418-AC-13")]
    pub fn from_json_text_with_funding<E>(
        text: &str,
        before: &mut impl FnMut(crate::ValueFundingRequest) -> Result<(), E>,
    ) -> Result<Result<Self, JsonObjectError>, crate::ValueFundingError<E>> {
        funded::construct(text, &mut crate::value_funding::Funding::new(before))
            .map(|result| result.map(Self))
    }

    /// The canonical RFC 8785 spelling.
    pub fn canonical_text(&self) -> &str {
        &self.0
    }

    /// Heap bytes retained by the canonical spelling, including spare
    /// `String` capacity.
    #[implements("FR-379-AC-8")]
    pub(crate) fn retained_bytes(&self) -> usize {
        self.0.capacity()
    }
}

#[cfg(feature = "json-object")]
mod funded;
#[cfg(all(test, feature = "json-object"))]
mod funding_tests;
#[cfg(all(test, feature = "json-object"))]
mod legacy_oracle;

#[cfg(all(test, feature = "json-object"))]
mod tests {
    use super::{JsonObject, JsonObjectError};
    use ix_trace_rs::trace;

    /// FR-149-AC-23/24: canonical JSON ignores member insertion order and
    /// uses RFC 8785 string, key and number forms.
    #[test]
    #[trace("FR-385-AC-8")]
    fn canonical_text_orders_keys_and_normalizes_json_spelling() {
        let object = JsonObject::from_json_text(r#"{"":1,"𐀀":-0.0,"escaped":"/\n"}"#)
            .expect("valid JSON value");
        assert_eq!(object.canonical_text(), r#"{"escaped":"/\n","𐀀":0,"":1}"#);
        assert_eq!(
            JsonObject::from_json_text("{").unwrap_err(),
            JsonObjectError::InvalidJson
        );
        assert_eq!(
            JsonObject::from_json_text(r#"{"a":1,"a":2}"#).unwrap_err(),
            JsonObjectError::InvalidJson
        );
    }
}
