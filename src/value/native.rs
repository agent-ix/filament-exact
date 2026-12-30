// SPDX-License-Identifier: AGPL-3.0-or-later
//! Native String, Bytes, UUID and POSIX-epoch nanosecond values.

use alloc::{string::String, vec::Vec};
use core::fmt::{self, Write};
use core::ops::Deref;
use ix_trace_rs::implements;

use crate::value_traversal::{Traversal, ValueRetention};
use crate::{Bounds, LimitKind, OperationError, Stop, StorageLease};

use super::{Component, ConstructionCause, ConstructionRefusal};

/// An immutable native Unicode string with its own retained allocation.
pub struct NativeString {
    text: String,
    _storage: Option<StorageLease>,
}

impl NativeString {
    /// Borrow the original UTF-8 spelling without normalization.
    pub fn as_str(&self) -> &str {
        &self.text
    }

    pub(super) fn capacity(&self) -> usize {
        self.text.capacity()
    }

    #[implements("FR-418-AC-23")]
    pub(super) fn admit(text: &str, bounds: &Bounds) -> Result<(), Stop> {
        bounds.check(LimitKind::TextInputBytes, crate::length_amount(text.len()))?;
        let mut scalars = 0;
        for (index, _) in text.chars().enumerate() {
            if index != 0 && index % 256 == 0 {
                bounds.poll()?;
            }
            scalars += 1;
            bounds.check(LimitKind::TextScalars, scalars)?;
        }
        bounds.check(LimitKind::ValueOccurrences, 1)
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-15", "FR-418-AC-23")]
    pub(super) fn copy_with_traversal<E>(
        text: &str,
        traversal: &mut Traversal<'_, E>,
    ) -> Result<Self, OperationError<E>> {
        let lease = if text.len() > 256 {
            traversal.reserve_owned(text.len(), 1)?
        } else {
            None
        };
        let text =
            crate::identity_copy::copy_text_controlled(text, traversal, ValueRetention::Kept)?;
        Ok(Self {
            text,
            _storage: lease,
        })
    }
}

impl Deref for NativeString {
    type Target = str;

    fn deref(&self) -> &str {
        self.as_str()
    }
}

impl AsRef<str> for NativeString {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Debug for NativeString {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.text, formatter)
    }
}

impl fmt::Display for NativeString {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.text, formatter)
    }
}

#[cfg(any(test, kani))]
impl From<String> for NativeString {
    fn from(text: String) -> Self {
        Self {
            text,
            _storage: None,
        }
    }
}

#[cfg(any(test, kani))]
impl From<&str> for NativeString {
    fn from(text: &str) -> Self {
        String::from(text).into()
    }
}

/// An immutable native byte sequence with its own retained allocation.
pub struct NativeBytes {
    bytes: Vec<u8>,
    _storage: Option<StorageLease>,
}

impl NativeBytes {
    /// Borrow the stored octets without UTF-8 decoding.
    pub fn as_slice(&self) -> &[u8] {
        &self.bytes
    }

    pub(super) fn capacity(&self) -> usize {
        self.bytes.capacity()
    }

    #[implements("FR-418-AC-23")]
    pub(super) fn admit(length: usize, bounds: &Bounds) -> Result<(), Stop> {
        bounds.check(LimitKind::TextInputBytes, crate::length_amount(length))?;
        bounds.check(LimitKind::ValueOccurrences, 1)
    }

    #[implements("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-15", "FR-418-AC-23")]
    pub(super) fn copy_with_traversal<E>(
        bytes: &[u8],
        traversal: &mut Traversal<'_, E>,
    ) -> Result<Self, OperationError<E>> {
        Self::copy_parts_with_traversal(&[bytes], bytes.len(), traversal)
    }

    pub(super) fn copy_parts_with_traversal<E>(
        parts: &[&[u8]],
        length: usize,
        traversal: &mut Traversal<'_, E>,
    ) -> Result<Self, OperationError<E>> {
        let lease = if length > 256 {
            traversal.reserve_owned(length, 1)?
        } else {
            None
        };
        let mut copied = traversal.vector(ValueRetention::Kept, length)?;
        for (index, chunk) in parts.iter().flat_map(|part| part.chunks(256)).enumerate() {
            traversal.checkpoint(index.saturating_mul(256))?;
            copied.extend_from_slice(chunk);
            #[cfg(test)]
            super::BYTES_COPY_CHUNKS.with(|count| count.set(count.get() + 1));
        }
        Ok(Self {
            bytes: copied,
            _storage: lease,
        })
    }
}

impl Deref for NativeBytes {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        self.as_slice()
    }
}

impl AsRef<[u8]> for NativeBytes {
    fn as_ref(&self) -> &[u8] {
        self.as_slice()
    }
}

impl fmt::Debug for NativeBytes {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.bytes, formatter)
    }
}

#[cfg(any(test, kani))]
impl From<Vec<u8>> for NativeBytes {
    fn from(bytes: Vec<u8>) -> Self {
        Self {
            bytes,
            _storage: None,
        }
    }
}

/// An opaque UUID represented by its 16 network-order octets.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Uuid([u8; 16]);

impl Uuid {
    #[cfg(kani)]
    pub(crate) fn from_proof_octets(octets: [u8; 16]) -> Self {
        Self(octets)
    }

    /// Admit only the lowercase ASCII `8-4-4-4-12` UUID spelling.
    pub fn from_canonical_text(text: &str) -> Result<Self, ConstructionRefusal> {
        let bytes = text.as_bytes();
        let invalid = || ConstructionRefusal {
            component: Component::Value,
            cause: ConstructionCause::UuidNoncanonical,
        };
        if bytes.len() != 36 || [8, 13, 18, 23].iter().any(|&index| bytes[index] != b'-') {
            return Err(invalid());
        }
        let mut octets = [0_u8; 16];
        let mut digits = bytes.iter().copied().filter(|byte| *byte != b'-');
        for octet in &mut octets {
            let high = hex_digit(digits.next().ok_or_else(invalid)?).ok_or_else(invalid)?;
            let low = hex_digit(digits.next().ok_or_else(invalid)?).ok_or_else(invalid)?;
            *octet = (high << 4) | low;
        }
        if digits.next().is_some() {
            return Err(invalid());
        }
        Ok(Self(octets))
    }

    /// The uninterpreted 16 network-order octets.
    pub fn octets(self) -> [u8; 16] {
        self.0
    }

    pub(crate) fn canonical_bytes(self) -> [u8; 36] {
        let mut bytes = [b'-'; 36];
        let mut position = 0;
        for octet in self.0 {
            if matches!(position, 8 | 13 | 18 | 23) {
                position += 1;
            }
            bytes[position] = hex_char(octet >> 4);
            bytes[position + 1] = hex_char(octet & 0x0f);
            position += 2;
        }
        bytes
    }
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

fn hex_char(digit: u8) -> u8 {
    match digit {
        0..=9 => b'0' + digit,
        10..=15 => b'a' + digit - 10,
        _ => unreachable!("a nibble is at most 15"),
    }
}

impl fmt::Display for Uuid {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.canonical_bytes() {
            formatter.write_char(char::from(byte))?;
        }
        Ok(())
    }
}

/// Signed nanoseconds since the POSIX epoch, with no leap-second coordinate.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Timestamp(i128);

impl Timestamp {
    /// Admit only canonical ASCII decimal text within the full signed `i128` range.
    pub(crate) fn from_canonical_text_fixture(text: &str) -> Result<Self, ConstructionRefusal> {
        let invalid = || ConstructionRefusal {
            component: Component::Value,
            cause: ConstructionCause::TimestampNoncanonical,
        };
        let bytes = text.as_bytes();
        let digits = if bytes.first() == Some(&b'-') {
            &bytes[1..]
        } else {
            bytes
        };
        if digits.is_empty()
            || !digits.iter().all(u8::is_ascii_digit)
            || (digits.len() > 1 && digits[0] == b'0')
            || (bytes.first() == Some(&b'-') && digits == b"0")
        {
            return Err(invalid());
        }
        text.parse::<i128>()
            .map(Self)
            .map_err(|_| ConstructionRefusal {
                component: Component::Value,
                cause: ConstructionCause::TimestampOutOfDomain,
            })
    }

    /// Admit a canonical timestamp with bounded lexical scanning.
    pub fn from_canonical_text(
        text: &str,
        bounds: &crate::Bounds,
    ) -> Result<Self, crate::Stop> {
        use crate::{LimitKind, SemanticStop, Stop};
        bounds.check(LimitKind::TextInputBytes, crate::length_amount(text.len()))?;
        let malformed = || {
            Stop::Semantic(SemanticStop::Construction(ConstructionRefusal {
                component: Component::Value,
                cause: ConstructionCause::TimestampNoncanonical,
            }))
        };
        let overflow = || {
            Stop::Semantic(SemanticStop::Construction(ConstructionRefusal {
                component: Component::Value,
                cause: ConstructionCause::TimestampOutOfDomain,
            }))
        };
        let bytes = text.as_bytes();
        let negative = bytes.first() == Some(&b'-');
        let digits = if negative { &bytes[1..] } else { bytes };
        if digits.is_empty()
            || (digits.len() > 1 && digits[0] == b'0')
            || (negative && digits == b"0")
        {
            return Err(malformed());
        }
        for (index, byte) in digits.iter().enumerate() {
            if index != 0 && index % 256 == 0 {
                bounds.poll()?;
            }
            if !byte.is_ascii_digit() {
                return Err(malformed());
            }
        }
        if digits.len() > 39 {
            return Err(overflow());
        }
        text.parse::<i128>().map(Self).map_err(|_| overflow())
    }

    /// Exact signed POSIX-epoch nanoseconds.
    pub fn nanoseconds(self) -> i128 {
        self.0
    }

    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn key_bytes<'a, E>(
        self,
        bytes: &'a mut [u8; 40],
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<&'a [u8], crate::OperationError<E>> {
        // Every i128 magnitude has at most 39 decimal digits, plus one sign.
        // The same fixed buffer handles MIN through unsigned_abs, without an
        // allocating formatter or an integer-image cache.
        let mut magnitude = self.0.unsigned_abs();
        let mut start = bytes.len();
        loop {
            traversal.poll()?;
            start -= 1;
            bytes[start] = b'0' + (magnitude % 10) as u8;
            magnitude /= 10;
            if magnitude == 0 {
                break;
            }
        }
        if self.0 < 0 {
            traversal.poll()?;
            start -= 1;
            bytes[start] = b'-';
        }
        Ok(&bytes[start..])
    }

    #[implements("FR-418-AC-1", "FR-418-AC-2")]
    pub(crate) fn compare_with_traversal<E>(
        self,
        other: Self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<core::cmp::Ordering, crate::OperationError<E>> {
        let (mut left, mut right) = ([0; 40], [0; 40]);
        let left = self.key_bytes(&mut left, traversal)?;
        let right = other.key_bytes(&mut right, traversal)?;
        traversal.bytes(left, right)
    }
}

impl fmt::Display for Timestamp {
    #[implements("FR-370-AC-7", "FR-418-AC-1")]
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut bytes = [0; 40];
        let bytes =
            crate::value_traversal::permitting(|traversal| self.key_bytes(&mut bytes, traversal));
        let text = core::str::from_utf8(bytes).map_err(|_| fmt::Error)?;
        let magnitude = text.strip_prefix('-').unwrap_or(text);
        formatter.pad_integral(self.0 >= 0, "", magnitude)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;
    use ix_trace_rs::trace;

    /// Native UUID octets retain all bits and reject every noncanonical spelling.
    #[trace("TC-918", "FR-370-AC-6", "FR-370-AC-8")]
    #[test]
    fn uuid_canonical_text_preserves_network_octets() {
        for (text, expected) in [
            ("00000000-0000-0000-0000-000000000000", [0; 16]),
            ("ffffffff-ffff-ffff-ffff-ffffffffffff", [0xff; 16]),
            (
                "00112233-4455-6677-8899-aabbccddeeff",
                [
                    0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc,
                    0xdd, 0xee, 0xff,
                ],
            ),
        ] {
            let value = Uuid::from_canonical_text(text).expect("canonical UUID");
            assert_eq!(value.octets(), expected);
            assert_eq!(value.to_string(), text);
        }
        for text in [
            "00112233-4455-6677-8899-AABBCCDDEEFF",
            "{00112233-4455-6677-8899-aabbccddeeff}",
            "urn:uuid:00112233-4455-6677-8899-aabbccddeeff",
            "001122334455-6677-8899-aabbccddeeff",
            "00112233_4455-6677-8899-aabbccddeeff",
            "00112233-4455-6677-8899-aabbccddeef",
            "00112233-4455-6677-8899-aabbccddeefg",
            " 00112233-4455-6677-8899-aabbccddeeff",
        ] {
            assert_eq!(
                Uuid::from_canonical_text(text),
                Err(ConstructionRefusal {
                    component: Component::Value,
                    cause: ConstructionCause::UuidNoncanonical,
                }),
                "{text}"
            );
        }
    }

    /// Canonical Timestamp syntax precedes signed-range checking.
    #[trace("TC-918", "FR-370-AC-7", "FR-370-AC-8")]
    #[test]
    fn timestamp_canonical_text_preserves_full_signed_nanoseconds() {
        for (text, expected) in [
            ("-170141183460469231731687303715884105728", i128::MIN),
            ("-1", -1),
            ("0", 0),
            ("1", 1),
            ("170141183460469231731687303715884105727", i128::MAX),
        ] {
            let value = Timestamp::from_canonical_text_fixture(text).expect("canonical timestamp");
            assert_eq!(value.nanoseconds(), expected);
            assert_eq!(value.to_string(), text);
        }
        for text in [
            "",
            "-",
            "-0",
            "+1",
            "01",
            "-01",
            "1.0",
            "1e0",
            "１",
            "1970-01-01T00:00:00Z",
            " 1",
            "1 ",
            "0170141183460469231731687303715884105728",
        ] {
            assert_eq!(
                Timestamp::from_canonical_text_fixture(text),
                Err(ConstructionRefusal {
                    component: Component::Value,
                    cause: ConstructionCause::TimestampNoncanonical,
                }),
                "{text}"
            );
        }
        for text in [
            "-170141183460469231731687303715884105729",
            "170141183460469231731687303715884105728",
        ] {
            assert_eq!(
                Timestamp::from_canonical_text_fixture(text),
                Err(ConstructionRefusal {
                    component: Component::Value,
                    cause: ConstructionCause::TimestampOutOfDomain,
                }),
                "{text}"
            );
        }
    }
}
