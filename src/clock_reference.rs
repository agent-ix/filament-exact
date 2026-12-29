// SPDX-License-Identifier: AGPL-3.0-or-later
//! Clock-place references: a `Reference<Clock>` value.
//!
//! A clock-place reference retains its universe and canonical `place/v2`
//! place id text. Its key identity is the text alone; the kernel never
//! resolves it. The constructor
//! checks the five model-free encoding rules of FR-415 Behavior 3 and nothing
//! else: the declared model owns every other rule of FSL FR-230 "Place
//! identity".

use alloc::string::String;
use core::cmp::Ordering;
use core::hash::{Hash, Hasher};
use ix_trace_rs::implements;

use crate::identity::UniverseId;
#[cfg(feature = "json-object")]
use crate::reservation::Reservation;
use crate::reservation::ReservationDenied;

/// The retained clock-place text allocation was refused or failed.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, thiserror::Error)]
pub enum ClockPlaceReferenceReserveError {
    /// The caller refused the exact retained String capacity.
    #[error("clock-place reference reservation denied")]
    Denied,
    /// The allocator refused the admitted String capacity.
    #[error("clock-place reference allocation of {requested} bytes failed")]
    Allocation {
        /// Requested String capacity.
        requested: usize,
    },
}

impl From<ReservationDenied> for ClockPlaceReferenceReserveError {
    fn from(_: ReservationDenied) -> Self {
        Self::Denied
    }
}

/// A clock-place constructor refused noncanonical text or storage.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum ClockPlaceReferenceError {
    /// The text fails the FR-415 canonical encoding rules.
    #[error(transparent)]
    Construction(#[from] crate::ConstructionRefusal),
    /// The retained text could not be allocated after canonical admission.
    #[error(transparent)]
    Reservation(#[from] ClockPlaceReferenceReserveError),
}

/// A clock-place reference: the outer universe and the canonical `place/v2`
/// place id text of the clock place it names.
///
/// Rust equality, hashing and ordering use the place-id text octets alone;
/// the universe remains available as payload. The order is the canonical key
/// order of FR-415 Behavior 6. The
/// language defines no ordering operator over place ids; the order serves
/// canonical collection order and state keys only.
#[derive(Debug)]
pub struct ClockPlaceReference {
    universe: UniverseId,
    text: String,
    _storage: Option<crate::StorageLease>,
}

impl ClockPlaceReference {
    /// Copy the admitted payload under the caller's live owner and cancellation.
    pub fn checked_copy(
        &self,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        crate::value_traversal::bounded(bounds, storage, |context| {
            crate::operation_result::split((|| {
                bounds.poll()?;
                bounds.check(
                    crate::LimitKind::TextInputBytes,
                    crate::length_amount(self.text().len()),
                )?;
                bounds.check(crate::LimitKind::ValueOccurrences, 1)?;
                Ok(self.copy_with_traversal(context)?)
            })())
        })
    }
}

impl ClockPlaceReference {
    #[implements("FR-418-AC-2", "FR-418-AC-10")]
    pub(crate) fn clone(&self) -> Self {
        crate::value_traversal::permitting(|traversal| self.copy_with_traversal(traversal))
    }
}

#[cfg(any(test, kani))]
impl Clone for ClockPlaceReference {
    fn clone(&self) -> Self {
        ClockPlaceReference::clone(self)
    }
}
impl ClockPlaceReference {
    #[implements("FR-418-AC-2", "FR-418-AC-10")]
    pub(crate) fn copy_with_traversal<E>(
        &self,
        traversal: &mut crate::value_traversal::Traversal<'_, E>,
    ) -> Result<Self, crate::OperationError<E>> {
        let universe = self.universe.copy_with_traversal(traversal)?;
        let lease = traversal.workspace(self.text.len(), 1)?;
        let text = crate::identity_copy::copy_text_controlled(
            &self.text,
            traversal,
            crate::ValueRetention::Kept,
        )?;
        Ok(Self {
            universe,
            text,
            _storage: lease,
        })
    }
}
impl PartialEq for ClockPlaceReference {
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text
    }
}

impl Eq for ClockPlaceReference {}

impl Hash for ClockPlaceReference {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.text.hash(state);
    }
}

impl PartialOrd for ClockPlaceReference {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for ClockPlaceReference {
    fn cmp(&self, other: &Self) -> Ordering {
        self.text.cmp(&other.text)
    }
}

impl ClockPlaceReference {
    /// The universe that owns the named clock place.
    pub fn universe(&self) -> &UniverseId {
        &self.universe
    }

    /// The place id text, byte for byte as supplied to `Self::new`.
    pub fn text(&self) -> &str {
        &self.text
    }

    #[implements("FR-379-AC-8")]
    pub(crate) fn retained_bytes(&self) -> usize {
        self.universe
            .retained_bytes()
            .saturating_add(self.text.capacity())
    }
}

#[cfg(feature = "json-object")]
impl ClockPlaceReference {
    /// Validate the canonical place text, observe cancellation during the
    /// scan and admit retained bytes before copying.
    pub fn new(
        universe: UniverseId,
        text: &str,
        bounds: &crate::Bounds,
        storage: &crate::StorageBudget,
    ) -> Result<Self, crate::Stop> {
        crate::value_traversal::bounded(bounds, storage, |context| {
            crate::operation_result::split((|| {
                bounds.poll()?;
                bounds.check(
                    crate::LimitKind::TextInputBytes,
                    crate::length_amount(text.len()),
                )?;
                bounds.check(crate::LimitKind::ValueOccurrences, 1)?;
                let valid = {
                    let scan = FundedScan {
                        traversal: core::cell::RefCell::new(&mut *context),
                        failure: core::cell::RefCell::new(None),
                    };
                    let valid = is_canonical_place_id_controlled(text, &scan);
                    if let Some(error) = scan.failure.into_inner() {
                        return Err(error.into());
                    }
                    valid
                };
                if !valid {
                    return Err(crate::Stop::Semantic(crate::SemanticStop::Construction(
                        noncanonical_place(),
                    ))
                    .into());
                }
                let lease = context.workspace(text.len(), 1)?;
                let text = crate::identity_copy::copy_text_controlled(
                    text,
                    context,
                    crate::ValueRetention::Kept,
                )?;
                Ok(Self {
                    universe,
                    text,
                    _storage: lease,
                })
            })())
        })
    }

    /// Build the reference `(universe, text)` after a borrowed canonical scan,
    /// reserving the exact retained String capacity before copying the text.
    ///
    /// # Errors
    ///
    /// `ConstructionRefusal { component: Component::Value, cause:
    /// ConstructionCause::PlaceIdNoncanonical }` for noncanonical text, or
    /// [`ClockPlaceReferenceReserveError`] if retained text storage is refused.
    #[implements("FR-415-AC-7", "FR-418-AC-2", "FR-418-AC-10")]
    #[cfg(test)]
    pub(crate) fn new_for_owner(
        universe: UniverseId,
        text: &str,
        reservation: &mut (impl Reservation + ?Sized),
    ) -> Result<Self, ClockPlaceReferenceError> {
        if !is_canonical_place_id(text) {
            return Err(noncanonical_place().into());
        }
        let mut control = ClockCopy(reservation);
        let text = crate::identity_copy::copy_text_controlled(
            text,
            &mut control,
            crate::ValueRetention::Kept,
        )
        .map_err(|error| match error {
            crate::IdentityCopyError::Cancelled(_) | crate::IdentityCopyError::Storage(_) => {
                unreachable!("the reserved reference copy has no bounded evaluation context")
            }
            crate::IdentityCopyError::Policy(_) => ClockPlaceReferenceReserveError::Denied,
            crate::IdentityCopyError::Allocation { requested }
            | crate::IdentityCopyError::Capacity { requested } => {
                ClockPlaceReferenceReserveError::Allocation { requested }
            }
        })?;
        Ok(Self {
            universe,
            text,
            _storage: None,
        })
    }
}

#[cfg(feature = "json-object")]
#[implements("FR-418-AC-2", "FR-418-AC-10")]
fn noncanonical_place() -> crate::ConstructionRefusal {
    crate::ConstructionRefusal {
        component: crate::Component::Value,
        cause: crate::ConstructionCause::PlaceIdNoncanonical,
    }
}

#[cfg(feature = "json-object")]
struct ClockCopy<'a, R: ?Sized>(&'a mut R);
#[cfg(feature = "json-object")]
impl<R: Reservation + ?Sized> crate::identity_copy::CopyControl<ReservationDenied>
    for ClockCopy<'_, R>
{
    #[implements("FR-418-AC-2", "FR-418-AC-10")]
    fn initialize_payload(
        &mut self,
        retention: crate::ValueRetention,
        bytes: usize,
    ) -> Result<(), crate::IdentityCopyError<ReservationDenied>> {
        self.0
            .initialize_payload(retention, bytes)
            .map_err(crate::IdentityCopyError::Policy)
    }
    #[implements("FR-418-AC-2", "FR-418-AC-10")]
    fn poll(&mut self) -> Result<(), crate::IdentityCopyError<ReservationDenied>> {
        Ok(())
    }
    #[implements("FR-418-AC-2", "FR-418-AC-10")]
    fn block(&mut self, bytes: usize) -> Result<(), crate::IdentityCopyError<ReservationDenied>> {
        self.0
            .reserve(bytes)
            .map_err(crate::IdentityCopyError::Policy)
    }
}

#[cfg(feature = "json-object")]
trait Scan {
    fn step(&self) -> bool;
}
#[cfg(feature = "json-object")]
struct PermittingScan;
#[cfg(feature = "json-object")]
impl Scan for PermittingScan {
    #[implements("FR-418-AC-2", "FR-418-AC-10")]
    fn step(&self) -> bool {
        true
    }
}

#[cfg(feature = "json-object")]
struct FundedScan<'a, 'p, E> {
    traversal: core::cell::RefCell<&'a mut crate::value_traversal::Traversal<'p, E>>,
    failure: core::cell::RefCell<Option<crate::OperationError<E>>>,
}
#[cfg(feature = "json-object")]
impl<E> Scan for FundedScan<'_, '_, E> {
    #[implements("FR-418-AC-2", "FR-418-AC-10")]
    fn step(&self) -> bool {
        if self.failure.borrow().is_some() {
            return false;
        }
        match self.traversal.borrow_mut().poll() {
            Ok(()) => true,
            Err(error) => {
                *self.failure.borrow_mut() = Some(error);
                false
            }
        }
    }
}

#[cfg(feature = "json-object")]
#[implements("FR-418-AC-2", "FR-418-AC-10")]
fn next_component<'a>(rest: &mut Option<&'a str>, scan: &dyn Scan) -> Option<&'a str> {
    let current = rest.take()?;
    for (position, byte) in current.bytes().enumerate() {
        if !scan.step() {
            return None;
        }
        if byte == b'/' {
            *rest = Some(&current[position + 1..]);
            return Some(&current[..position]);
        }
    }
    Some(current)
}

/// The five rules of FR-415 Behavior 3, in order.
#[cfg(feature = "json-object")]
#[implements("FR-415-AC-7", "FR-418-AC-2", "FR-418-AC-10")]
fn is_canonical_place_id(text: &str) -> bool {
    is_canonical_place_id_controlled(text, &PermittingScan)
}

#[cfg(feature = "json-object")]
#[implements("FR-418-AC-2", "FR-418-AC-10")]
fn is_canonical_place_id_controlled(text: &str, scan: &dyn Scan) -> bool {
    let prefix = b"place/v2/";
    for (position, expected) in prefix.iter().enumerate() {
        if !scan.step() || text.as_bytes().get(position) != Some(expected) {
            return false;
        }
    }
    let mut components = Some(&text[prefix.len()..]);
    let (Some(p), Some(k), Some(s), Some(t), Some(j)) = (
        next_component(&mut components, scan),
        next_component(&mut components, scan),
        next_component(&mut components, scan),
        next_component(&mut components, scan),
        next_component(&mut components, scan),
    ) else {
        return false;
    };
    if next_component(&mut components, scan).is_some() {
        return false;
    }
    let (Some(p), Some(k), Some(s), Some(mut t), Some(mut j)) = (
        HexJson::new(p, scan),
        HexJson::new(k, scan),
        HexJson::new(s, scan),
        HexJson::new(t, scan),
        HexJson::new(j, scan),
    ) else {
        return false;
    };
    let Some(mut slots) = SlotArray::new(&mut j) else {
        return false;
    };
    let t_nonempty = t
        .root_array(|position, entry| !entry.first_is_collection || slots.take(position))
        .is_some_and(|nonempty| nonempty && t.finish());
    root_array(p.hex, scan)
        && root_nonempty_string(k.hex, scan)
        && root_array(s.hex, scan)
        && t_nonempty
        && slots.finish()
}

#[cfg(feature = "json-object")]
#[derive(Clone, Copy, Eq, PartialEq)]
enum JsonKind {
    String,
    Array,
    Other,
}

#[cfg(feature = "json-object")]
#[derive(Clone, Copy)]
struct JsonSummary {
    kind: JsonKind,
    first_is_collection: bool,
    is_collection: bool,
}

#[cfg(feature = "json-object")]
#[derive(Clone, Copy)]
struct JsonStringRange {
    start: usize,
}

#[cfg(feature = "json-object")]
struct JsonStringInfo {
    range: JsonStringRange,
    nonempty: bool,
    matches_expected: bool,
    decimal: bool,
    is_collection: bool,
}

/// A zero-copy JSON reader over one lowercase-hex component.
#[cfg(feature = "json-object")]
struct HexJson<'a> {
    hex: &'a [u8],
    scan: &'a dyn Scan,
    position: usize,
}

#[cfg(feature = "json-object")]
impl<'a> HexJson<'a> {
    #[implements("FR-418-AC-2", "FR-418-AC-10")]
    fn new(component: &'a str, scan: &'a dyn Scan) -> Option<Self> {
        (!component.is_empty() && component.len().is_multiple_of(2)).then_some(Self {
            hex: component.as_bytes(),
            scan,
            position: 0,
        })
    }

    #[implements("FR-418-AC-2", "FR-418-AC-10")]
    fn byte_at(&self, position: usize) -> Option<u8> {
        if !self.scan.step() {
            return None;
        }
        let high = hex_value(*self.hex.get(position)?)?;
        if !self.scan.step() {
            return None;
        }
        let low = hex_value(*self.hex.get(position.checked_add(1)?)?)?;
        Some((high << 4) | low)
    }

    fn peek(&self) -> Option<u8> {
        self.byte_at(self.position)
    }

    fn take(&mut self) -> Option<u8> {
        let byte = self.peek()?;
        self.position += 2;
        Some(byte)
    }

    fn expect(&mut self, expected: u8) -> Option<()> {
        (self.take()? == expected).then_some(())
    }

    fn literal(&mut self, value: &[u8]) -> Option<()> {
        for byte in value {
            self.expect(*byte)?;
        }
        Some(())
    }

    fn finish(&self) -> bool {
        self.position == self.hex.len()
    }

    #[implements("FR-418-AC-2", "FR-418-AC-10")]
    fn root_array(&mut self, mut visit: impl FnMut(usize, JsonSummary) -> bool) -> Option<bool> {
        self.expect(b'[')?;
        if self.peek()? == b']' {
            self.take();
            return Some(false);
        }
        let mut index = 0_usize;
        loop {
            let value = self.value(0)?;
            if !visit(index, value) {
                return None;
            }
            index = index.checked_add(1)?;
            match self.take()? {
                b']' => return Some(true),
                b',' => {}
                _ => return None,
            }
        }
    }

    fn value(&mut self, depth: usize) -> Option<JsonSummary> {
        if depth > 128 {
            return None;
        }
        match self.peek()? {
            b'"' => {
                let value = self.string(None)?;
                Some(JsonSummary {
                    kind: JsonKind::String,
                    first_is_collection: false,
                    is_collection: value.is_collection,
                })
            }
            b'[' => {
                self.take();
                if self.peek()? == b']' {
                    self.take();
                    return Some(JsonSummary {
                        kind: JsonKind::Array,
                        first_is_collection: false,
                        is_collection: false,
                    });
                }
                let first = self.value(depth + 1)?;
                let first_is_collection = first.kind == JsonKind::String && first.is_collection;
                loop {
                    match self.take()? {
                        b']' => break,
                        b',' => {
                            self.value(depth + 1)?;
                        }
                        _ => return None,
                    }
                }
                Some(JsonSummary {
                    kind: JsonKind::Array,
                    first_is_collection,
                    is_collection: false,
                })
            }
            b'{' => {
                self.object(depth + 1)?;
                Some(JsonSummary {
                    kind: JsonKind::Other,
                    first_is_collection: false,
                    is_collection: false,
                })
            }
            b't' => {
                self.literal(b"true")?;
                Some(JsonSummary::other())
            }
            b'f' => {
                self.literal(b"false")?;
                Some(JsonSummary::other())
            }
            b'n' => {
                self.literal(b"null")?;
                Some(JsonSummary::other())
            }
            b'-' | b'0'..=b'9' => {
                self.number()?;
                Some(JsonSummary::other())
            }
            _ => None,
        }
    }

    fn object(&mut self, depth: usize) -> Option<()> {
        self.expect(b'{')?;
        if self.peek()? == b'}' {
            self.take();
            return Some(());
        }
        let mut previous: Option<JsonStringRange> = None;
        loop {
            let range = self.string(None)?.range;
            if previous.is_some_and(|old| {
                compare_json_strings(self.hex, old, range, self.scan)
                    != Some(core::cmp::Ordering::Less)
            }) {
                return None;
            }
            previous = Some(range);
            self.expect(b':')?;
            self.value(depth)?;
            match self.take()? {
                b'}' => return Some(()),
                b',' => {}
                _ => return None,
            }
        }
    }

    #[implements("FR-418-AC-2", "FR-418-AC-10")]
    fn number(&mut self) -> Option<()> {
        let mut bytes = [0_u8; 32];
        let mut length = 0;
        while let Some(byte @ (b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')) = self.peek() {
            if length == bytes.len() {
                return None;
            }
            bytes[length] = byte;
            length += 1;
            self.take();
        }
        if !self.scan.step() {
            return None;
        }
        let spelling = core::str::from_utf8(&bytes[..length]).ok()?;
        if !self.scan.step() {
            return None;
        }
        let value = spelling.parse::<f64>().ok()?;
        if !value.is_finite() {
            return None;
        }
        let mut buffer = ryu_js::Buffer::new();
        if !self.scan.step() {
            return None;
        }
        (buffer.format_finite(value) == spelling).then_some(())
    }

    fn string(&mut self, expected: Option<&[u8]>) -> Option<JsonStringInfo> {
        let range = JsonStringRange {
            start: self.position,
        };
        self.expect(b'"')?;
        let mut nonempty = false;
        let mut decimal = true;
        let mut first = None;
        let mut expected_matches = true;
        let mut index = 0_usize;
        let mut is_collection = true;
        while let Some(ch) = self.string_char()? {
            nonempty = true;
            first.get_or_insert(ch);
            if let Some(expected) = expected {
                expected_matches &= expected.get(index).copied() == u8::try_from(ch as u32).ok();
            }
            index = index.saturating_add(1);
            is_collection &= b"collection".get(index - 1).copied() == u8::try_from(ch as u32).ok();
            decimal &= ch.is_ascii_digit();
        }
        let expected_matches =
            expected.is_none_or(|expected| expected_matches && expected.len() == index);
        let decimal = decimal
            && first.is_some_and(|ch| ch.is_ascii_digit())
            && (index == 1 || first != Some('0'));
        Some(JsonStringInfo {
            range,
            nonempty,
            matches_expected: expected_matches,
            decimal,
            is_collection: is_collection && index == 10,
        })
    }

    #[implements("FR-418-AC-2", "FR-418-AC-10")]
    fn string_char(&mut self) -> Option<Option<char>> {
        match self.take()? {
            b'"' => Some(None),
            b'\\' => {
                let escaped = match self.take()? {
                    b'"' => '"',
                    b'\\' => '\\',
                    b'b' => '\u{08}',
                    b't' => '\u{09}',
                    b'n' => '\u{0a}',
                    b'f' => '\u{0c}',
                    b'r' => '\u{0d}',
                    b'u' => {
                        let mut code = 0_u16;
                        for _ in 0..4 {
                            code = (code << 4) | u16::from(hex_value(self.take()?)?);
                        }
                        if code > 0x1f || matches!(code, 8 | 9 | 10 | 12 | 13) {
                            return None;
                        }
                        char::from_u32(u32::from(code))?
                    }
                    _ => return None,
                };
                Some(Some(escaped))
            }
            0x00..=0x1f => None,
            byte @ 0x20..=0x7f => Some(Some(char::from(byte))),
            first => Some(Some(self.read_utf8(first)?)),
        }
    }

    fn read_utf8(&mut self, first: u8) -> Option<char> {
        let (mut code, remaining, minimum) = match first {
            0xc2..=0xdf => (u32::from(first & 0x1f), 1, 0x80),
            0xe0..=0xef => (u32::from(first & 0x0f), 2, 0x800),
            0xf0..=0xf4 => (u32::from(first & 0x07), 3, 0x1_0000),
            _ => return None,
        };
        for _ in 0..remaining {
            let byte = self.take()?;
            if byte & 0xc0 != 0x80 {
                return None;
            }
            code = (code << 6) | u32::from(byte & 0x3f);
        }
        if code < minimum || (0xd800..=0xdfff).contains(&code) {
            return None;
        }
        char::from_u32(code)
    }
}

#[cfg(feature = "json-object")]
impl JsonSummary {
    fn other() -> Self {
        Self {
            kind: JsonKind::Other,
            first_is_collection: false,
            is_collection: false,
        }
    }
}

#[cfg(feature = "json-object")]
struct SlotArray<'a, 'b> {
    cursor: &'a mut HexJson<'b>,
    first: bool,
}

#[cfg(feature = "json-object")]
impl<'a, 'b> SlotArray<'a, 'b> {
    #[implements("FR-418-AC-2", "FR-418-AC-10")]
    fn new(cursor: &'a mut HexJson<'b>) -> Option<Self> {
        cursor.expect(b'[')?;
        Some(Self {
            cursor,
            first: true,
        })
    }

    fn take(&mut self, position: usize) -> bool {
        if self.first {
            if self.cursor.peek() == Some(b']') {
                return false;
            }
        } else if self.cursor.take() != Some(b',') {
            return false;
        }
        self.first = false;
        if self.cursor.expect(b'[').is_none() {
            return false;
        }
        if self
            .cursor
            .string(Some(b"slot"))
            .is_none_or(|value| !value.matches_expected)
            || self.cursor.expect(b',').is_none()
        {
            return false;
        }
        let Some((digits, start, length)) = decimal_digits(position) else {
            return false;
        };
        !(self
            .cursor
            .string(Some(&digits[start..start + length]))
            .is_none_or(|value| !value.matches_expected || !value.decimal)
            || self.cursor.expect(b',').is_none()
            || self.cursor.string(None).is_none_or(|value| !value.decimal)
            || self.cursor.expect(b']').is_none())
    }

    fn finish(self) -> bool {
        self.cursor.expect(b']').is_some() && self.cursor.finish()
    }
}

#[cfg(feature = "json-object")]
#[implements("FR-418-AC-2", "FR-418-AC-10")]
fn root_array(component: &[u8], scan: &dyn Scan) -> bool {
    let mut cursor = HexJson {
        hex: component,
        scan,
        position: 0,
    };
    cursor.root_array(|_, _| true).is_some() && cursor.finish()
}

#[cfg(feature = "json-object")]
#[implements("FR-418-AC-2", "FR-418-AC-10")]
fn root_nonempty_string(component: &[u8], scan: &dyn Scan) -> bool {
    let mut cursor = HexJson {
        hex: component,
        scan,
        position: 0,
    };
    cursor
        .string(None)
        .is_some_and(|value| value.nonempty && cursor.finish())
}

#[cfg(feature = "json-object")]
fn decimal_digits(
    mut value: usize,
) -> Option<([u8; core::mem::size_of::<usize>() * 3], usize, usize)> {
    let mut bytes = [0; core::mem::size_of::<usize>() * 3];
    let mut start = bytes.len();
    loop {
        start = start.checked_sub(1)?;
        bytes[start] = b'0' + u8::try_from(value % 10).ok()?;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    Some((bytes, start, bytes.len() - start))
}

#[cfg(feature = "json-object")]
#[implements("FR-418-AC-2", "FR-418-AC-10")]
fn compare_json_strings(
    hex: &[u8],
    left: JsonStringRange,
    right: JsonStringRange,
    scan: &dyn Scan,
) -> Option<core::cmp::Ordering> {
    let mut left_cursor = HexJson {
        hex,
        scan,
        position: left.start,
    };
    let mut right_cursor = HexJson {
        hex,
        scan,
        position: right.start,
    };
    left_cursor.expect(b'"')?;
    right_cursor.expect(b'"')?;
    loop {
        match (left_cursor.string_char()?, right_cursor.string_char()?) {
            (None, None) => return Some(core::cmp::Ordering::Equal),
            (None, Some(_)) => return Some(core::cmp::Ordering::Less),
            (Some(_), None) => return Some(core::cmp::Ordering::Greater),
            (Some(left), Some(right)) => {
                let mut left_units = [0_u16; 2];
                let mut right_units = [0_u16; 2];
                if !scan.step() {
                    return None;
                }
                match left
                    .encode_utf16(&mut left_units)
                    .iter()
                    .cmp(right.encode_utf16(&mut right_units).iter())
                {
                    core::cmp::Ordering::Equal => {}
                    order => return Some(order),
                }
            }
        }
    }
}

/// A lowercase hexadecimal digit's value.
#[cfg(feature = "json-object")]
fn hex_value(digit: u8) -> Option<u8> {
    match digit {
        b'0'..=b'9' => Some(digit - b'0'),
        b'a'..=b'f' => Some(digit - b'a' + 10),
        _ => None,
    }
}

#[cfg(all(test, feature = "json-object"))]
mod tests {
    use alloc::format;
    use alloc::string::String;
    use alloc::vec;
    use alloc::vec::Vec;
    use core::cmp::Ordering;

    use ix_trace_rs::trace;

    use super::{ClockPlaceReference, ClockPlaceReferenceError, ClockPlaceReferenceReserveError};
    use crate::reservation::{Reservation, ReservationDenied, Unlimited};
    use crate::{
        compare_keys_fixture, form, from_admitted, from_admitted_map, plan_equality,
        planned_equality, Bounds, CardinalityBound, CheckedInvariantCause, CollectionKind,
        CollectionType, Component, ConstructionCause, ConstructionRefusal, EffectiveId, Integer,
        JsonObject, MapType, ObjectId, ObjectReference, Outcome, Refusal, UniverseId, Value,
        ValueLimits, ValueType,
    };

    const P: &str = r#"["source","a","i","ix://i/calls"]"#;
    const S: &str = r#"["source","a","i","ix://i/C"]"#;
    const T: &str = r#"[["field",["source","a","i","ix://i/C"],"ix://i/C/x",["clock"]]]"#;
    const TQ: &str = r#"[["field",["source","a","i","ix://i/C"],"ix://i/C/q",["collection","sequence","0",null,["clock"]]],["collection","sequence","0",null,["clock"]]]"#;
    /// The complete literal of FSL FR-230-AC-43.
    const A: &str = "place/v2/5b22736f75726365222c2261222c2269222c2269783a2f2f692f63616c6c73225d/22632f6422/5b22736f75726365222c2261222c2269222c2269783a2f2f692f43225d/5b5b226669656c64222c5b22736f75726365222c2261222c2269222c2269783a2f2f692f43225d2c2269783a2f2f692f432f78222c5b22636c6f636b225d5d5d/5b5d";

    fn hex(json: &str) -> String {
        json.bytes().map(|byte| format!("{byte:02x}")).collect()
    }

    /// `A` with the given JSON texts for its five components.
    fn place(p: &str, k: &str, s: &str, t: &str, j: &str) -> String {
        format!(
            "place/v2/{}/{}/{}/{}/{}",
            hex(p),
            hex(k),
            hex(s),
            hex(t),
            hex(j)
        )
    }

    fn a_with(k: &str) -> String {
        place(P, k, S, T, "[]")
    }

    fn u1() -> UniverseId {
        UniverseId::fixture(1)
    }

    fn u2() -> UniverseId {
        UniverseId::fixture(2)
    }

    fn make(universe: UniverseId, text: &str) -> ClockPlaceReference {
        ClockPlaceReference::new_for_owner(universe, text, &mut Unlimited)
            .expect("a canonical place id")
    }

    fn val(universe: UniverseId, text: &str) -> Value {
        Value::ClockReference(make(universe, text))
    }

    fn refusal(text: &str) -> Result<ClockPlaceReference, ConstructionRefusal> {
        let mut reservation = Recorder::new(false);
        match ClockPlaceReference::new_for_owner(u1(), text, &mut reservation) {
            Ok(value) => {
                assert_eq!(reservation.requests, [text.len()]);
                Ok(value)
            }
            Err(ClockPlaceReferenceError::Construction(error)) => {
                assert!(reservation.requests.is_empty());
                Err(error)
            }
            Err(ClockPlaceReferenceError::Reservation(ClockPlaceReferenceReserveError::Denied)) => {
                unreachable!("unlimited reservation denied")
            }
            Err(ClockPlaceReferenceError::Reservation(
                ClockPlaceReferenceReserveError::Allocation { .. },
            )) => unreachable!("test allocator failure"),
        }
    }

    struct Recorder {
        requests: Vec<usize>,
        deny: bool,
    }

    impl Recorder {
        fn new(deny: bool) -> Self {
            Self {
                requests: Vec::with_capacity(2),
                deny,
            }
        }
    }

    impl Reservation for Recorder {
        fn reserve(&mut self, bytes: usize) -> Result<(), ReservationDenied> {
            self.requests.push(bytes);
            if self.deny {
                Err(ReservationDenied)
            } else {
                Ok(())
            }
        }
    }

    #[test]
    #[trace("FR-415-AC-7")]
    fn reserved_constructor_charges_only_retained_text() {
        let universe = u1();
        let mut reservation = Recorder::new(false);
        let value = ClockPlaceReference::new_for_owner(universe, A, &mut reservation)
            .expect("canonical text admitted");
        assert_eq!(value.text(), A);
        assert_eq!(value.universe(), &u1());
        assert_eq!(reservation.requests, [A.len()]);

        let slot = place(P, r#""c/d""#, S, TQ, r#"[["slot","1","7"]]"#);
        let mut slot_reservation = Recorder::new(false);
        let slot_result = ClockPlaceReference::new_for_owner(u1(), &slot, &mut slot_reservation)
            .expect("canonical slot text admitted");
        assert_eq!(slot_reservation.requests, [slot.len()]);
        assert_eq!(slot_result.text(), slot);

        let mut denied = Recorder::new(true);
        assert!(matches!(
            ClockPlaceReference::new_for_owner(u1(), A, &mut denied),
            Err(ClockPlaceReferenceError::Reservation(
                ClockPlaceReferenceReserveError::Denied
            ))
        ));
        assert_eq!(denied.requests, [A.len()]);

        let mut malformed = Recorder::new(false);
        assert!(matches!(
            ClockPlaceReference::new_for_owner(u1(), "place/v2/", &mut malformed),
            Err(ClockPlaceReferenceError::Construction(
                ConstructionRefusal {
                    cause: ConstructionCause::PlaceIdNoncanonical,
                    ..
                }
            ))
        ));
        assert!(malformed.requests.is_empty());
    }

    #[test]
    #[trace("FR-418-AC-10", "FR-418-AC-13", "FR-415-AC-7")]
    fn bounded_clock_place_scan_preserves_causes_and_storage() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc, OnceLock,
        };
        let owner = crate::StorageBudget::new(crate::StorageClass::Workspace, A.len() as u64);
        let bounds = Bounds::new(limits(), crate::Cancel::new());
        let result = ClockPlaceReference::new(u1(), A, &bounds, &owner).unwrap();
        assert_eq!(result.text(), A);
        assert_eq!(owner.live(), A.len() as u64);
        drop(result);
        assert_eq!(owner.live(), 0);

        let tight = crate::StorageBudget::new(crate::StorageClass::Workspace, A.len() as u64 - 1);
        assert!(matches!(
            ClockPlaceReference::new(u1(), A, &bounds, &tight),
            Err(crate::Stop::Physical(
                crate::PhysicalStop::WorkspaceLimit { .. }
            ))
        ));
        assert_eq!(tight.live(), 0);
        assert_eq!(
            ClockPlaceReference::new(u1(), "place/v2/", &bounds, &tight).unwrap_err(),
            crate::Stop::Semantic(crate::SemanticStop::Construction(
                super::noncanonical_place()
            ))
        );

        let slot = Arc::new(OnceLock::<crate::Cancel>::new());
        let handle = slot.clone();
        let count = AtomicUsize::new(0);
        let cancel = crate::Cancel::observing(move || {
            if count.fetch_add(1, Ordering::Relaxed) == 20 {
                handle.get().unwrap().cancel(crate::CancelCause::Requested);
            }
        });
        slot.set(cancel.clone()).unwrap();
        assert_eq!(
            ClockPlaceReference::new(u1(), A, &Bounds::new(limits(), cancel), &owner).unwrap_err(),
            crate::Stop::Cancelled {
                cause: crate::CancelCause::Requested
            }
        );
        assert_eq!(owner.live(), 0);
    }

    fn limits() -> ValueLimits {
        ValueLimits {
            integer_bits: u64::MAX,
            decimal_digits: u64::MAX,
            scale_expansion: u64::MAX,
            text_input_bytes: u64::MAX,
            text_scalars: u64::MAX,
            normalized_scalars: u64::MAX,
            unit_edges: u64::MAX,
            value_occurrences: u64::MAX,
        }
    }

    fn text_type() -> crate::TextType {
        crate::TextType::new(0, 400, crate::TextProfile::UnicodeScalars).expect("bounds")
    }

    /// A Text value holding `A`.
    fn text_value() -> Value {
        let payload = crate::TextPayload::from_utf8_unbounded(A.as_bytes()).expect("UTF-8");
        Value::Text(
            crate::admit_text(
                &payload,
                &text_type(),
                &mut Bounds::new(limits(), crate::Cancel::new()),
                &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
            )
            .completed()
            .expect("admitted text"),
        )
    }

    fn noncanonical() -> ConstructionRefusal {
        ConstructionRefusal {
            component: Component::Value,
            cause: ConstructionCause::PlaceIdNoncanonical,
        }
    }

    fn equal(left: &Value, right: &Value) -> Outcome<bool> {
        planned_equality(
            left,
            right,
            &mut Bounds::new(limits(), crate::Cancel::new()),
            &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
        )
    }

    /// The fixture text is the FSL FR-230-AC-43 literal.
    #[test]
    fn the_fixture_builder_reproduces_the_fsl_literal() {
        assert_eq!(a_with(r#""c/d""#), A);
        assert_eq!(A.len(), 279);
    }

    /// Trace: FR-415-AC-1, TC-963
    #[test]
    fn only_the_clock_reference_type_admits_a_clock_reference() {
        let clock = val(u1(), A);
        let object_type = EffectiveId::fixture(6);
        assert!(ValueType::ClockReference.admits_fixture(&clock));
        for other in [
            ValueType::Reference(object_type.clone()),
            ValueType::String,
            ValueType::Bytes,
            ValueType::JsonObject,
            ValueType::Text(text_type()),
        ] {
            assert!(!other.admits_fixture(&clock));
        }
        let object = Value::Reference(ObjectReference::new(
            u1(),
            object_type,
            ObjectId::new(A).unwrap(),
        ));
        let json = JsonObject::from_json_text(
            &format!("{:?}", A),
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
        .unwrap();
        for other in [
            object,
            text_value(),
            Value::String(String::from(A).into()),
            Value::Bytes(A.as_bytes().to_vec().into()),
            Value::JsonObject(json),
        ] {
            assert!(!ValueType::ClockReference.admits_fixture(&other));
        }
        assert_eq!(ValueType::ClockReference, ValueType::ClockReference);
        assert_ne!(ValueType::ClockReference, ValueType::JsonObject);
    }

    /// Trace: FR-415-AC-1, TC-963
    #[test]
    fn wrapper_types_and_a_clock_keyed_map_admit_clock_references() {
        let clock = val(u1(), A);
        let option =
            crate::OptionValue::from_admitted(ValueType::ClockReference, Some(clock.clone()));
        assert!(ValueType::option_fixture(ValueType::ClockReference).admits_fixture(&option));

        let sequence_type = CollectionType::new(
            CollectionKind::Sequence,
            ValueType::ClockReference,
            Some(CardinalityBound::new(0, 3).unwrap()),
        );
        let sequence = from_admitted(sequence_type.clone(), vec![clock.clone()]);
        assert!(ValueType::collection_fixture(sequence_type).admits_fixture(&sequence));

        let values_type = MapType::new(ValueType::String, ValueType::ClockReference, None).unwrap();
        let by_string = from_admitted_map(
            values_type.clone(),
            vec![(Value::String("k".into()), clock)],
            &crate::Bounds::new(
                crate::ValueLimits {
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
            ),
            &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
        )
        .unwrap();
        assert!(ValueType::map_fixture(values_type).admits_fixture(&by_string));

        let map_type = MapType::new(ValueType::ClockReference, ValueType::Integer, None)
            .expect("a clock reference is a leaf key type");
        let entry = |k: &str, n: i64| (val(u1(), &a_with(k)), Value::Integer(Integer::from(n)));
        let map = from_admitted_map(
            map_type.clone(),
            vec![entry(r#""c/e""#, 1), entry(r#""c/d""#, 2)],
            &crate::Bounds::new(
                crate::ValueLimits {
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
            ),
            &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
        )
        .unwrap();
        assert!(ValueType::map_fixture(map_type).admits_fixture(&map));
        let Value::Map(map) = map else {
            panic!("a map value");
        };
        let keys: alloc::vec::Vec<&str> = map
            .entries()
            .iter()
            .map(|(key, _)| match key {
                Value::ClockReference(key) => key.text(),
                _ => panic!("a clock-reference key"),
            })
            .collect();
        assert_eq!(keys, [a_with(r#""c/e""#), a_with(r#""c/d""#)]);
        assert_eq!(
            compare_keys_fixture(&map.entries()[1].0, &map.entries()[0].0),
            Some(Ordering::Less)
        );
    }

    /// Trace: FR-415-AC-2, TC-963
    #[test]
    fn the_canonical_texts_construct() {
        assert!(refusal(A).is_ok());
        let slot = place(P, r#""c/d""#, S, TQ, r#"[["slot","1","7"]]"#);
        assert!(refusal(&slot).is_ok());
        assert!(refusal(&a_with(r#""\u0000""#)).is_ok());
    }

    /// Trace: FR-415-AC-2, TC-963
    #[test]
    fn rule_1_refuses_a_text_that_is_not_place_v2_and_five_nonempty_components() {
        let v1 = A.replacen("place/v2/", "place/v1/", 1);
        let components: alloc::vec::Vec<&str> = A.split('/').collect();
        let four = components[..components.len() - 1].join("/");
        let trailing = format!("{A}/");
        let empty_third = components
            .iter()
            .enumerate()
            .map(|(i, c)| if i == 4 { "" } else { c })
            .collect::<alloc::vec::Vec<_>>()
            .join("/");
        for text in [v1, four, trailing, empty_third, String::new()] {
            assert_eq!(refusal(&text), Err(noncanonical()), "{text}");
        }
    }

    /// Trace: FR-415-AC-2, TC-963
    #[test]
    fn rule_2_refuses_odd_length_and_non_lowercase_hex_components() {
        let components: alloc::vec::Vec<&str> = A.split('/').collect();
        let with_third = |third: String| {
            let mut parts: alloc::vec::Vec<String> =
                components.iter().map(|c| String::from(*c)).collect();
            parts[4] = third;
            parts.join("/")
        };
        let shortened = with_third(components[4][..components[4].len() - 1].into());
        let non_hex = with_third(components[4].replacen('5', "g", 1));
        for text in [shortened, non_hex] {
            assert_eq!(refusal(&text), Err(noncanonical()), "{text}");
        }
        let uppercase = A.replacen('b', "B", 1);
        assert_eq!(refusal(&uppercase), Err(noncanonical()));
    }

    /// Trace: FR-415-AC-2, TC-963
    #[test]
    fn rule_3_refuses_non_utf8_and_non_jcs_json_components() {
        let components: alloc::vec::Vec<&str> = A.split('/').collect();
        let mut non_utf8 = components.clone();
        non_utf8[3] = "ff";
        let mut spaced = components.clone();
        let spaced_j = hex("[ ]");
        spaced[6] = &spaced_j;
        let unsorted = place(P, r#""c/d""#, S, r#"[{"b":1,"a":1}]"#, "[]");
        let noncanonical_short_control = a_with(r#""\u0008""#);
        for text in [
            non_utf8.join("/"),
            spaced.join("/"),
            unsorted,
            noncanonical_short_control,
        ] {
            assert_eq!(refusal(&text), Err(noncanonical()), "{text}");
        }
    }

    /// Trace: FR-415-AC-2, TC-963
    #[test]
    fn rule_4_refuses_a_wrong_json_kind_per_component() {
        for text in [
            a_with(r#""""#),
            a_with("1"),
            place(P, r#""c/d""#, S, "[]", "[]"),
            place(r#""x""#, r#""c/d""#, S, T, "[]"),
            place(P, r#""c/d""#, r#"{}"#, T, "[]"),
            place(P, r#""c/d""#, S, T, "{}"),
        ] {
            assert_eq!(refusal(&text), Err(noncanonical()), "{text}");
        }
    }

    /// Trace: FR-415-AC-2, TC-963
    #[test]
    fn rule_5_refuses_a_slot_list_that_does_not_match_the_collection_entries() {
        let key = r#""c/d""#;
        for (t, j) in [
            (T, r#"[["slot","0","0"]]"#),
            (T, r#"[["slot","01","0"]]"#),
            (TQ, "[]"),
            (TQ, r#"[["slot","0","7"]]"#),
            (TQ, r#"[["slot","1"]]"#),
            (TQ, r#"[["slots","1","7"]]"#),
            (TQ, r#"[["slot","1","07"]]"#),
            (TQ, r#"[["slot","1","7"],["slot","1","7"]]"#),
            (TQ, r#"[["slot","1",7]]"#),
        ] {
            assert_eq!(
                refusal(&place(P, key, S, t, j)),
                Err(noncanonical()),
                "{t} {j}"
            );
        }
    }

    /// Trace: FR-415-AC-3, TC-963
    #[test]
    fn a_value_round_trips_through_its_outputs() {
        let slot = place(P, r#""c/d""#, S, TQ, r#"[["slot","1","7"]]"#);
        for text in [A, slot.as_str()] {
            let original = make(u1(), text);
            assert_eq!(original.text(), text);
            assert_eq!(original.universe(), &u1());
            let again = make(original.universe().clone(), original.text());
            assert_eq!(again, original);
            let (left, right) = (
                Value::ClockReference(original),
                Value::ClockReference(again),
            );
            assert_eq!(equal(&left, &right), Outcome::Completed(true));
            assert_eq!(compare_keys_fixture(&left, &right), Some(Ordering::Equal));
        }
    }

    #[trace("FR-415-AC-4")]
    #[test]
    fn equality_is_by_place_text_including_across_universes() {
        let boolean_plan = plan_equality(
            &Value::Boolean(true),
            &Value::Boolean(true),
            &crate::Bounds::new(
                crate::ValueLimits {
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
            ),
            &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
        );
        let base = val(u1(), A);
        let other_member = A.replacen(&hex(r#"ix://i/C/x"#), &hex(r#"ix://i/C/y"#), 1);
        assert_ne!(other_member, A);
        let other_population = place(
            r#"["source","a","i","ix://i/other"]"#,
            r#""c/d""#,
            S,
            T,
            "[]",
        );
        assert_eq!(equal(&base, &val(u1(), A)), Outcome::Completed(true));
        for text in [a_with(r#""c/e""#), other_member, other_population] {
            let other = val(u1(), &text);
            assert_eq!(equal(&base, &other), Outcome::Completed(false));
            assert_eq!(
                plan_equality(
                    &base,
                    &other,
                    &crate::Bounds::new(
                        crate::ValueLimits {
                            integer_bits: u64::MAX,
                            decimal_digits: u64::MAX,
                            scale_expansion: u64::MAX,
                            text_input_bytes: u64::MAX,
                            text_scalars: u64::MAX,
                            normalized_scalars: u64::MAX,
                            unit_edges: u64::MAX,
                            value_occurrences: u64::MAX
                        },
                        crate::Cancel::new()
                    ),
                    &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30)
                ),
                boolean_plan
            );
        }
        assert_eq!(
            plan_equality(
                &base,
                &base,
                &crate::Bounds::new(
                    crate::ValueLimits {
                        integer_bits: u64::MAX,
                        decimal_digits: u64::MAX,
                        scale_expansion: u64::MAX,
                        text_input_bytes: u64::MAX,
                        text_scalars: u64::MAX,
                        normalized_scalars: u64::MAX,
                        unit_edges: u64::MAX,
                        value_occurrences: u64::MAX
                    },
                    crate::Cancel::new()
                ),
                &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30)
            ),
            boolean_plan
        );
        let elsewhere = val(u2(), &a_with(r#""c/e""#));
        assert_eq!(equal(&base, &elsewhere), Outcome::Completed(false));
        assert_eq!(
            plan_equality(
                &base,
                &elsewhere,
                &crate::Bounds::new(
                    crate::ValueLimits {
                        integer_bits: u64::MAX,
                        decimal_digits: u64::MAX,
                        scale_expansion: u64::MAX,
                        text_input_bytes: u64::MAX,
                        text_scalars: u64::MAX,
                        normalized_scalars: u64::MAX,
                        unit_edges: u64::MAX,
                        value_occurrences: u64::MAX
                    },
                    crate::Cancel::new()
                ),
                &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30)
            ),
            boolean_plan
        );

        let same_text_elsewhere = val(u2(), A);
        assert_eq!(
            plan_equality(
                &base,
                &same_text_elsewhere,
                &crate::Bounds::new(
                    crate::ValueLimits {
                        integer_bits: u64::MAX,
                        decimal_digits: u64::MAX,
                        scale_expansion: u64::MAX,
                        text_input_bytes: u64::MAX,
                        text_scalars: u64::MAX,
                        normalized_scalars: u64::MAX,
                        unit_edges: u64::MAX,
                        value_occurrences: u64::MAX
                    },
                    crate::Cancel::new()
                ),
                &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30)
            ),
            boolean_plan
        );
        assert_eq!(equal(&base, &same_text_elsewhere), Outcome::Completed(true));
    }

    #[trace("FR-415-AC-4", "FR-415-AC-5")]
    #[test]
    fn cross_universe_clock_identity_is_preserved_when_nested_and_in_sets() {
        let left = val(u1(), A);
        let right = val(u2(), A);
        let different = val(u2(), &a_with(r#""c/e""#));

        let left_option =
            crate::OptionValue::from_admitted(ValueType::ClockReference, Some(left.clone()));
        let right_option =
            crate::OptionValue::from_admitted(ValueType::ClockReference, Some(right.clone()));
        let different_option =
            crate::OptionValue::from_admitted(ValueType::ClockReference, Some(different.clone()));
        assert_eq!(equal(&left_option, &right_option), Outcome::Completed(true));
        assert_eq!(
            equal(&left_option, &different_option),
            Outcome::Completed(false)
        );

        let sequence_type =
            CollectionType::new(CollectionKind::Sequence, ValueType::ClockReference, None);
        let nested_left = from_admitted(sequence_type.clone(), vec![left.clone()]);
        let nested_right = from_admitted(sequence_type, vec![right.clone()]);
        let nested_different = from_admitted(
            CollectionType::new(CollectionKind::Sequence, ValueType::ClockReference, None),
            vec![different.clone()],
        );
        assert_eq!(equal(&nested_left, &nested_right), Outcome::Completed(true));
        assert_eq!(
            equal(&nested_left, &nested_different),
            Outcome::Completed(false)
        );

        let map_value_type = MapType::new(ValueType::String, ValueType::ClockReference, None)
            .expect("clock references are map values");
        let map_with_value = |value| {
            from_admitted_map(
                map_value_type.clone(),
                vec![(Value::String(String::from("ref").into()), value)],
                &crate::Bounds::new(
                    crate::ValueLimits {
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
                ),
                &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
            )
            .unwrap()
        };
        assert_eq!(
            equal(
                &map_with_value(left.clone()),
                &map_with_value(right.clone())
            ),
            Outcome::Completed(true)
        );
        assert_eq!(
            equal(&map_with_value(left.clone()), &map_with_value(different)),
            Outcome::Completed(false)
        );

        let set_type = CollectionType::new(CollectionKind::Set, ValueType::ClockReference, None);
        let set = form(
            &set_type,
            vec![left, right],
            &mut Bounds::new(limits(), crate::Cancel::new()),
            &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
        )
        .completed()
        .expect("cross-universe equal references coalesce in a set");
        let Value::Collection(set) = set else {
            panic!("a set value");
        };
        assert_eq!(set.elements().len(), 1);

        let keyed_map_type = MapType::new(ValueType::ClockReference, ValueType::Integer, None)
            .expect("clock references are map keys");
        let map_for = |key| {
            from_admitted_map(
                keyed_map_type.clone(),
                vec![(key, Value::Integer(Integer::one()))],
                &crate::Bounds::new(
                    crate::ValueLimits {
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
                ),
                &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
            )
            .unwrap()
        };
        let left_map = map_for(val(u1(), A));
        let right_map = map_for(val(u2(), A));
        assert_eq!(equal(&left_map, &right_map), Outcome::Completed(true));

        let duplicate_identity = from_admitted_map(
            keyed_map_type,
            vec![
                (val(u1(), A), Value::Integer(Integer::one())),
                (val(u2(), A), Value::Integer(Integer::one())),
            ],
            &crate::Bounds::new(
                crate::ValueLimits {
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
            ),
            &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
        );
        assert!(duplicate_identity.is_err());
    }

    #[trace("FR-415-AC-4")]
    #[test]
    fn a_clock_reference_paired_with_another_kind_is_a_kind_mismatch() {
        let base = val(u1(), A);
        let mismatch = Refusal::CheckedInvariant {
            cause: CheckedInvariantCause::ValueKindMismatch,
        };
        let object = Value::Reference(ObjectReference::new(
            u1(),
            EffectiveId::fixture(6),
            ObjectId::new(A).unwrap(),
        ));
        for other in [object, text_value(), Value::String(String::from(A).into())] {
            assert_eq!(
                plan_equality(
                    &base,
                    &other,
                    &crate::Bounds::new(
                        crate::ValueLimits {
                            integer_bits: u64::MAX,
                            decimal_digits: u64::MAX,
                            scale_expansion: u64::MAX,
                            text_input_bytes: u64::MAX,
                            text_scalars: u64::MAX,
                            normalized_scalars: u64::MAX,
                            unit_edges: u64::MAX,
                            value_occurrences: u64::MAX
                        },
                        crate::Cancel::new()
                    ),
                    &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30)
                ),
                Err(crate::Stop::Semantic(crate::SemanticStop::Refused(
                    mismatch.clone()
                )))
            );
            assert_eq!(
                plan_equality(
                    &other,
                    &base,
                    &crate::Bounds::new(
                        crate::ValueLimits {
                            integer_bits: u64::MAX,
                            decimal_digits: u64::MAX,
                            scale_expansion: u64::MAX,
                            text_input_bytes: u64::MAX,
                            text_scalars: u64::MAX,
                            normalized_scalars: u64::MAX,
                            unit_edges: u64::MAX,
                            value_occurrences: u64::MAX
                        },
                        crate::Cancel::new()
                    ),
                    &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30)
                ),
                Err(crate::Stop::Semantic(crate::SemanticStop::Refused(
                    mismatch.clone()
                )))
            );
        }
    }

    #[trace("FR-415-AC-5")]
    #[test]
    fn keys_order_by_place_text_only() {
        let key = |k: &str| val(u1(), &a_with(&format!("{k:?}")));
        assert_eq!(
            compare_keys_fixture(&key("c"), &key("c/d")),
            Some(Ordering::Less)
        );
        assert_eq!(
            compare_keys_fixture(&key("c/d"), &key("c/e")),
            Some(Ordering::Less)
        );
        let earlier_population = val(
            u1(),
            &place(r#"["source","a","i","ix://i/b"]"#, r#""c/e""#, S, T, "[]"),
        );
        assert_eq!(
            compare_keys_fixture(&earlier_population, &key("c/d")),
            Some(Ordering::Less)
        );
        assert_eq!(
            compare_keys_fixture(&val(u1(), A), &val(u2(), A)),
            Some(Ordering::Equal)
        );
        assert_eq!(
            compare_keys_fixture(&val(u1(), A), &val(u1(), A)),
            Some(Ordering::Equal)
        );
        let object = Value::Reference(ObjectReference::new(
            u1(),
            EffectiveId::fixture(6),
            ObjectId::new(A).unwrap(),
        ));
        assert_eq!(compare_keys_fixture(&val(u1(), A), &object), None);
        assert_eq!(compare_keys_fixture(&object, &val(u1(), A)), None);
    }

    #[trace("FR-415-AC-5")]
    #[test]
    fn a_set_holds_clock_references_in_key_order_and_coalesces_cross_universe_identity() {
        let set_type = CollectionType::new(CollectionKind::Set, ValueType::ClockReference, None);
        let ordered = [
            val(
                u1(),
                &place(r#"["source","a","i","ix://i/b"]"#, r#""c/e""#, S, T, "[]"),
            ),
            val(u1(), &a_with(r#""c/d""#)),
            val(u1(), &a_with(r#""c/e""#)),
        ];
        for order in [[0, 1, 2], [2, 0, 1], [1, 2, 0]] {
            let members = order.iter().map(|&i| ordered[i].clone()).collect();
            let set = form(
                &set_type,
                members,
                &mut Bounds::new(limits(), crate::Cancel::new()),
                &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
            )
            .completed()
            .expect("a set forms");
            let Value::Collection(set) = set else {
                panic!("a collection");
            };
            let held: alloc::vec::Vec<&ClockPlaceReference> = set
                .elements()
                .iter()
                .map(|member| match member {
                    Value::ClockReference(member) => member,
                    _ => panic!("a clock reference"),
                })
                .collect();
            let expected: alloc::vec::Vec<&ClockPlaceReference> = ordered
                .iter()
                .map(|member| match member {
                    Value::ClockReference(member) => member,
                    _ => unreachable!(),
                })
                .collect();
            assert_eq!(held, expected);
        }

        let cross_universe = form(
            &set_type,
            vec![val(u1(), A), val(u2(), A)],
            &mut Bounds::new(limits(), crate::Cancel::new()),
            &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
        )
        .completed()
        .expect("equal text across universes coalesces");
        let Value::Collection(cross_universe) = cross_universe else {
            panic!("a set value");
        };
        assert_eq!(cross_universe.elements().len(), 1);
        assert_eq!(
            compare_keys_fixture(&val(u1(), A), &val(u2(), A)),
            Some(Ordering::Equal)
        );
    }

    #[trace("FR-415-AC-5")]
    #[test]
    fn rust_hash_identity_uses_place_text_only() {
        use core::hash::{Hash, Hasher};
        use std::collections::hash_map::DefaultHasher;

        let left = make(u1(), A);
        let right = make(u2(), A);
        assert_eq!(left, right);
        assert_eq!(left.cmp(&right), Ordering::Equal);

        let mut left_hasher = DefaultHasher::new();
        let mut right_hasher = DefaultHasher::new();
        left.hash(&mut left_hasher);
        right.hash(&mut right_hasher);
        assert_eq!(left_hasher.finish(), right_hasher.finish());
    }
}
