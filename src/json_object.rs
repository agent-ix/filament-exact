// SPDX-License-Identifier: AGPL-3.0-or-later
//! A JSON value retained as canonical RFC 8785 text.

use alloc::string::String;
use core::fmt;
use ix_trace_rs::implements;

const UNLEASED_JSON_COPY_BYTES: usize = 8;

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
pub struct JsonObject(String, Option<crate::StorageLease>);

/// One ordered occurrence within an admitted canonical JSON value.
#[cfg(feature = "json-object")]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JsonEvent<'a> {
    /// A null value.
    Null,
    /// A Boolean value.
    Boolean(bool),
    /// A number in its borrowed canonical RFC 8785 spelling.
    Number(&'a str),
    /// Start a string value.
    StringStart,
    /// Start a property name.
    KeyStart,
    /// One decoded Unicode scalar within the current string or property.
    Scalar(char),
    /// Close the current string or property, reporting its scalar count.
    StringEnd(usize),
    /// Start an array.
    ArrayStart,
    /// Close an array, reporting its element count.
    ArrayEnd(usize),
    /// Start an object.
    ObjectStart,
    /// Close an object, reporting its property count.
    ObjectEnd(usize),
}

impl PartialEq for JsonObject {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}
impl Eq for JsonObject {}

impl fmt::Debug for JsonObject {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl JsonObject {
    /// Retain text written by the internal canonical JSON encoder.
    #[cfg(feature = "json-object")]
    pub(crate) fn from_canonical_output(output: builder::LeasedString) -> Self {
        Self(output.text, output.lease)
    }

    /// Copy the admitted payload under the caller's value limits and cancellation.
    /// Copies over eight bytes retain a lease from the supplied owner.
    #[implements("FR-385-AC-11", "FR-418-AC-15", "FR-418-AC-23")]
    pub fn checked_copy(
        &self,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        bounds.check(
            crate::LimitKind::TextInputBytes,
            crate::length_amount(self.0.len()),
        )?;
        bounds.check(crate::LimitKind::ValueOccurrences, 1)?;
        let mut traversal = if self.0.len() <= UNLEASED_JSON_COPY_BYTES {
            crate::value_traversal::scalar_traversal(bounds)
        } else {
            crate::value_traversal::owned_traversal(bounds, storage)
        };
        crate::operation_result::finish_bounded_result(
            self.copy_with_traversal(&mut traversal).map(Ok),
        )
    }
}

impl JsonObject {
    #[implements("FR-418-AC-2", "FR-418-AC-9")]
    pub(crate) fn clone(&self) -> Self {
        crate::value_traversal::permitting(|traversal| self.copy_with_traversal(traversal))
    }
}

#[cfg(any(test, kani))]
impl Clone for JsonObject {
    fn clone(&self) -> Self {
        JsonObject::clone(self)
    }
}
impl JsonObject {
    #[implements("FR-385-AC-11", "FR-418-AC-4", "FR-418-AC-9", "FR-418-AC-15")]
    pub(crate) fn copy_with_traversal<E>(
        &self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Self, crate::OperationError<E>> {
        let bytes = self.0.len();
        let mut lease = if bytes > UNLEASED_JSON_COPY_BYTES {
            traversal.reserve_owned(bytes, 1)?
        } else {
            None
        };
        let text = crate::identity_copy::copy_text_controlled(
            &self.0,
            traversal,
            crate::ValueRetention::Kept,
        )?;
        if lease.is_some() && text.capacity() > bytes {
            traversal.grow_owned(&mut lease, text.capacity() - bytes)?;
        }
        Ok(Self(text, lease))
    }

    /// Parse and canonicalize one JSON value.
    ///
    /// # Errors
    ///
    /// [`JsonObjectError::InvalidJson`] for malformed JSON, or
    /// [`JsonObjectError::Allocation`] if output storage cannot be reserved.
    #[cfg(feature = "json-object")]
    #[implements("FR-385-AC-8", "FR-385-AC-10")]
    pub fn from_json_text(
        text: &str,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        crate::value_traversal::bounded(bounds, storage, |traversal| {
            crate::operation_result::split((|| {
                bounds.poll()?;
                bounds.check(
                    crate::LimitKind::TextInputBytes,
                    crate::length_amount(text.len()),
                )?;
                bounds.check(crate::LimitKind::ValueOccurrences, 1)?;
                let result = builder::construct(text, traversal)?;
                result
                    .map(|output| Self(output.text, output.lease))
                    .map_err(|error| {
                        crate::Stop::Semantic(crate::SemanticStop::JsonObject(error)).into()
                    })
            })())
        })
    }

    /// The canonical RFC 8785 spelling.
    pub fn canonical_text(&self) -> &str {
        &self.0
    }

    /// Walk the admitted canonical spelling in source-independent order.
    ///
    /// The walk borrows canonical number tokens and emits decoded string
    /// scalars without materializing new strings. It polls cancellation on
    /// entry, checks the retained spelling's `text_input_bytes`, then checks
    /// `value_occurrences` for each value node and property name. A container's
    /// frame is allocated fallibly before its opening event. Counts arrive at
    /// closing events. The first recipient or execution stop ends the walk.
    #[cfg(feature = "json-object")]
    #[implements("FR-385-AC-11")]
    pub fn walk_canonical<'a>(
        &'a self,
        bounds: &crate::Bounds,
        _storage: &crate::StorageBudget,
        mut receive: impl FnMut(JsonEvent<'a>) -> Result<(), crate::Stop>,
    ) -> Result<(), crate::Stop> {
        crate::value_traversal::scalar(bounds, |traversal| {
            crate::operation_result::split(builder::walk(
                self.canonical_text(),
                bounds,
                traversal,
                &mut receive,
            ))
        })
    }

    /// Heap bytes retained by the canonical spelling, including spare
    /// `String` capacity.
    #[implements("FR-379-AC-8")]
    pub(crate) fn retained_bytes(&self) -> usize {
        self.0.capacity()
    }
}

#[cfg(feature = "json-object")]
pub(crate) mod builder;
#[cfg(all(test, feature = "json-object"))]
mod cursor_tests;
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
        let object = JsonObject::from_json_text(
            r#"{"":1,"𐀀":-0.0,"escaped":"/\n"}"#,
            &crate::Bounds::new(
                crate::ValueLimits {
                    integer_bits: 8192,
                    decimal_digits: 4096,
                    scale_expansion: 4096,
                    text_input_bytes: 16384,
                    text_scalars: 8192,
                    normalized_scalars: 8192,
                    unit_edges: 1024,
                    value_occurrences: 8192,
                },
                crate::Cancel::new(),
            ),
            &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 24),
        )
        .expect("valid JSON value");
        assert_eq!(object.canonical_text(), r#"{"escaped":"/\n","𐀀":0,"":1}"#);
        assert_eq!(
            JsonObject::from_json_text(
                "{",
                &crate::Bounds::new(
                    crate::ValueLimits {
                        integer_bits: 8192,
                        decimal_digits: 4096,
                        scale_expansion: 4096,
                        text_input_bytes: 16384,
                        text_scalars: 8192,
                        normalized_scalars: 8192,
                        unit_edges: 1024,
                        value_occurrences: 8192
                    },
                    crate::Cancel::new()
                ),
                &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 24)
            )
            .unwrap_err(),
            crate::Stop::Semantic(crate::SemanticStop::JsonObject(
                JsonObjectError::InvalidJson
            ))
        );
        assert_eq!(
            JsonObject::from_json_text(
                r#"{"a":1,"a":2}"#,
                &crate::Bounds::new(
                    crate::ValueLimits {
                        integer_bits: 8192,
                        decimal_digits: 4096,
                        scale_expansion: 4096,
                        text_input_bytes: 16384,
                        text_scalars: 8192,
                        normalized_scalars: 8192,
                        unit_edges: 1024,
                        value_occurrences: 8192
                    },
                    crate::Cancel::new()
                ),
                &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 24)
            )
            .unwrap_err(),
            crate::Stop::Semantic(crate::SemanticStop::JsonObject(
                JsonObjectError::InvalidJson
            ))
        );
    }
    #[test]
    #[trace("FR-385-AC-9", "FR-418-AC-15", "FR-418-AC-16")]
    fn json_parser_workspace_releases_on_denial_and_owns_retained_text() {
        let bounds = crate::Bounds::new(
            crate::ValueLimits {
                integer_bits: 8192,
                decimal_digits: 4096,
                scale_expansion: 4096,
                text_input_bytes: 16384,
                text_scalars: 8192,
                normalized_scalars: 8192,
                unit_edges: 1024,
                value_occurrences: 8192,
            },
            crate::Cancel::new(),
        );
        let zero = crate::StorageBudget::new(crate::StorageClass::Workspace, 0);
        assert!(matches!(
            JsonObject::from_json_text("[1]", &bounds, &zero),
            Err(crate::Stop::Physical(
                crate::PhysicalStop::WorkspaceLimit { .. }
            ))
        ));
        assert_eq!(zero.live(), 0);
        let owner = crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 20);
        let object = JsonObject::from_json_text(r#"{"b":1,"a":[2,3]}"#, &bounds, &owner).unwrap();
        assert_eq!(object.canonical_text(), r#"{"a":[2,3],"b":1}"#);
        assert!(owner.live() >= object.canonical_text().len() as u64);
        drop(object);
        assert_eq!(owner.live(), 0);
    }
}
