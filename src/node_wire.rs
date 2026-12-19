// SPDX-License-Identifier: AGPL-3.0-or-later
//! The JSON shape of a structural node identity: `{"package": string,
//! "path": [string | node-identity object, ...], "ordinal": u64}`.
//!
//! [`node_key_to_json`] and [`node_key_from_json`] are the one shared codec.
//! Both walk nested path segments with an explicit stack, never the call
//! stack, so nesting depth is bounded only by memory, and they reserve their
//! own storage fallibly. Neither names a digest or a hex spelling.
//!
//! A [`Value`] this module builds can be as deep as the identity, and
//! `serde_json` drops a `Value` recursively: release one with
//! [`discard_node_json`] rather than by `drop` when its depth is untrusted.

use crate::{
    IntegerDecimalBudget, InvalidNodeKey, NodeKey, NodeKeyConstructionError, NodeKeyView,
    NodePathIter, PathSegment, PathSegmentView, Reservation, ReservationDenied,
};
use alloc::string::String;
use alloc::vec::Vec;
use serde_json::{Map, Number, Value};

/// Why a node identity did not convert to or from its JSON shape.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum NodeWireError {
    /// The value is not an object with exactly `package`, `path` and `ordinal`.
    #[error("a node identity is an object with exactly `package`, `path` and `ordinal`")]
    Shape,
    /// `package` is not a string.
    #[error("a node identity's `package` is a string")]
    Package,
    /// `path` is not an array of strings and node identity objects.
    #[error("a node identity's `path` is an array of strings and node identities")]
    Path,
    /// `ordinal` is not an unsigned 64-bit integer.
    #[error("a node identity's `ordinal` is an unsigned integer")]
    Ordinal,
    /// Storage for the conversion could not be reserved.
    #[error("storage for a node identity conversion could not be reserved")]
    Allocation,
    /// Caller work, storage or cancellation admission stopped the conversion.
    #[error("node identity conversion admission denied")]
    Denied,
    /// The members are well shaped but name no admissible identity.
    #[error(transparent)]
    Key(#[from] InvalidNodeKey),
}

fn push<T>(vec: &mut Vec<T>, item: T) -> Result<(), NodeWireError> {
    vec.try_reserve(1).map_err(|_| NodeWireError::Allocation)?;
    vec.push(item);
    Ok(())
}

fn owned(text: &str) -> Result<String, NodeWireError> {
    let mut copy = String::new();
    copy.try_reserve_exact(text.len())
        .map_err(|_| NodeWireError::Allocation)?;
    copy.push_str(text);
    Ok(copy)
}

/// Release `value` without recursing, however deeply it nests.
pub(crate) fn discard_node_json(value: Value) {
    let mut pending = alloc::vec![value];
    while let Some(next) = pending.pop() {
        match next {
            Value::Array(items) => pending.extend(items),
            Value::Object(members) => pending.extend(members.into_iter().map(|(_, member)| member)),
            _ => {}
        }
    }
}

struct Encode<'a> {
    package: &'a str,
    ordinal: u64,
    rest: NodePathIter<'a>,
    path: Vec<Value>,
}

fn open(view: NodeKeyView<'_>) -> Encode<'_> {
    Encode {
        package: view.package(),
        ordinal: view.ordinal(),
        rest: view.path(),
        path: Vec::new(),
    }
}

fn close(frame: Encode<'_>) -> Result<Value, NodeWireError> {
    let mut object = Map::new();
    object.insert(owned("package")?, Value::String(owned(frame.package)?));
    object.insert(owned("path")?, Value::Array(frame.path));
    object.insert(
        owned("ordinal")?,
        Value::Number(Number::from(frame.ordinal)),
    );
    Ok(Value::Object(object))
}

/// `key` as its JSON object.
///
/// # Errors
///
/// [`NodeWireError::Allocation`] when storage cannot be reserved.
pub(crate) fn node_key_to_json(key: &NodeKey) -> Result<Value, NodeWireError> {
    let mut stack = Vec::new();
    push(&mut stack, open(key.view()))?;
    loop {
        let Some(top) = stack.last_mut() else {
            return Err(NodeWireError::Shape);
        };
        match top.rest.next() {
            Some(PathSegmentView::Text(text)) => push(&mut top.path, Value::String(owned(text)?))?,
            Some(PathSegmentView::Node(view)) => push(&mut stack, open(view))?,
            None => {
                let Some(done) = stack.pop() else {
                    return Err(NodeWireError::Shape);
                };
                let value = close(done)?;
                match stack.last_mut() {
                    Some(parent) => push(&mut parent.path, value)?,
                    None => return Ok(value),
                }
            }
        }
    }
}

struct Decode<'a> {
    package: WireString,
    ordinal: u64,
    rest: core::slice::Iter<'a, Value>,
    segments: WireVec<PathSegment>,
    text_storage: Option<crate::StorageLease>,
}

fn copy_dom_string(text: &str, control: &mut WireControl<'_>) -> Result<WireString, NodeWireError> {
    control
        .bounds
        .check(
            crate::LimitKind::TextInputBytes,
            crate::length_amount(text.len()),
        )
        .map_err(|stop| {
            control.failure = Some(stop);
            NodeWireError::Denied
        })?;
    let lease = control.reserve(text.len())?;
    let mut copied = String::new();
    copied
        .try_reserve_exact(text.len())
        .map_err(|_| control.allocation(text.len()))?;
    for (index, ch) in text.chars().enumerate() {
        control.poll()?;
        control
            .bounds
            .check(
                crate::LimitKind::TextScalars,
                crate::length_amount(index + 1),
            )
            .map_err(|stop| {
                control.failure = Some(stop);
                NodeWireError::Denied
            })?;
        copied.push(ch);
    }
    Ok(WireString {
        text: copied,
        lease,
    })
}

fn header<'a>(
    value: &'a Value,
    control: &mut WireControl<'_>,
) -> Result<Decode<'a>, NodeWireError> {
    control.poll()?;
    let object = value.as_object().ok_or(NodeWireError::Shape)?;
    if object.len() != 3 {
        return Err(NodeWireError::Shape);
    }
    let package = object.get("package").ok_or(NodeWireError::Shape)?;
    let path = object.get("path").ok_or(NodeWireError::Shape)?;
    let ordinal = object.get("ordinal").ok_or(NodeWireError::Shape)?;
    Ok(Decode {
        package: copy_dom_string(package.as_str().ok_or(NodeWireError::Package)?, control)?,
        ordinal: ordinal.as_u64().ok_or(NodeWireError::Ordinal)?,
        rest: path.as_array().ok_or(NodeWireError::Path)?.iter(),
        segments: WireVec::new(),
        text_storage: None,
    })
}

/// Decode an existing JSON object using a bounded borrowed traversal and live node storage.
pub fn node_key_from_json(
    value: &Value,
    bounds: &crate::Bounds,
    storage: &crate::StorageBudget,
) -> Result<NodeKey, crate::Stop> {
    bounds.poll()?;
    let mut control = WireControl {
        bounds,
        storage,
        failure: None,
    };
    decode_json(value, &mut control).map_err(|error| {
        control
            .failure
            .unwrap_or(crate::Stop::Semantic(crate::SemanticStop::NodeWire(error)))
    })
}
fn decode_json(value: &Value, control: &mut WireControl<'_>) -> Result<NodeKey, NodeWireError> {
    let mut stack = WireVec::new();
    let root = header(value, control)?;
    stack.push(root, control)?;
    loop {
        control.poll()?;
        let top = stack.entries.last_mut().ok_or(NodeWireError::Shape)?;
        match top.rest.next() {
            Some(Value::String(text)) => {
                let text = copy_dom_string(text, control)?;
                if let Some(previous) = &mut top.text_storage {
                    previous.merge(text.lease).expect("same wire owner");
                } else {
                    top.text_storage = Some(text.lease);
                }
                top.segments.push(PathSegment::Text(text.text), control)?;
            }
            Some(nested @ Value::Object(_)) => {
                let child = header(nested, control)?;
                stack.push(child, control)?;
            }
            Some(_) => return Err(NodeWireError::Path),
            None => {
                let done = stack.entries.pop().ok_or(NodeWireError::Shape)?;
                let mut text_storage = done.package.lease;
                if let Some(lease) = done.text_storage {
                    text_storage.merge(lease).expect("same wire owner");
                }
                let key = NodeKey::construct_admitted_storage(
                    done.package.text,
                    done.segments.entries,
                    done.ordinal,
                    control.bounds,
                    control.storage,
                    done.segments.lease,
                    Some(text_storage),
                )
                .map_err(|stop| control.node_error(stop))?;
                match stack.entries.last_mut() {
                    Some(parent) => parent.segments.push(PathSegment::Node(key), control)?,
                    None => return Ok(key),
                }
            }
        }
    }
}

/// `key` as its compact JSON text, members in the order `serde_json` writes a
/// [`Value`] object (`ordinal`, `package`, `path`). Written with an explicit
/// stack, so depth is bounded only by memory.
///
/// # Errors
///
/// [`NodeWireError::Allocation`] when storage cannot be reserved, or
/// [`NodeWireError::Shape`] when a string cannot be written.
/// An owned canonical node wire spelling whose live reservation follows it.
pub struct NodeWireText {
    text: String,
    lease: Option<crate::StorageLease>,
}
impl NodeWireText {
    /// The canonical JSON spelling of the node.
    pub fn as_str(&self) -> &str {
        &self.text
    }
    fn reserve(
        &mut self,
        extra: usize,
        control: &mut WireControl<'_>,
    ) -> Result<(), NodeWireError> {
        control.poll()?;
        let required = self
            .text
            .len()
            .checked_add(extra)
            .ok_or_else(|| control.capacity())?;
        control
            .bounds
            .check(
                crate::LimitKind::TextInputBytes,
                crate::length_amount(required),
            )
            .map_err(|stop| {
                control.failure = Some(stop);
                NodeWireError::Denied
            })?;
        if required <= self.text.capacity() {
            return Ok(());
        }
        let limit = usize::try_from(control.bounds.limits().text_input_bytes).unwrap_or(usize::MAX);
        let next = self
            .text
            .capacity()
            .max(4)
            .saturating_mul(2)
            .min(limit)
            .max(required);
        let lease = control.reserve(next)?;
        let mut replacement = String::new();
        replacement
            .try_reserve_exact(next)
            .map_err(|_| control.allocation(next))?;
        for ch in self.text.chars() {
            control.poll()?;
            replacement.push(ch);
        }
        self.text = replacement;
        self.lease = Some(lease);
        Ok(())
    }
}
impl core::ops::Deref for NodeWireText {
    type Target = str;
    fn deref(&self) -> &str {
        self.as_str()
    }
}
impl core::fmt::Debug for NodeWireText {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        self.text.fmt(f)
    }
}

/// Encode canonical JSON text without exposing an unbounded DOM allocator.
pub fn node_key_to_text(
    key: &NodeKey,
    bounds: &crate::Bounds,
    storage: &crate::StorageBudget,
) -> Result<NodeWireText, crate::Stop> {
    bounds.poll()?;
    let mut control = WireControl {
        bounds,
        storage,
        failure: None,
    };
    write_wire_text(key, &mut control).map_err(|error| {
        control
            .failure
            .unwrap_or(crate::Stop::Semantic(crate::SemanticStop::NodeWire(error)))
    })
}

fn write_wire_text(
    key: &NodeKey,
    control: &mut WireControl<'_>,
) -> Result<NodeWireText, NodeWireError> {
    fn string(
        out: &mut NodeWireText,
        text: &str,
        control: &mut WireControl<'_>,
    ) -> Result<(), NodeWireError> {
        fn append(
            out: &mut NodeWireText,
            text: &str,
            control: &mut WireControl<'_>,
        ) -> Result<(), NodeWireError> {
            out.reserve(text.len(), control)?;
            out.text.push_str(text);
            Ok(())
        }
        const HEX: &[u8; 16] = b"0123456789abcdef";
        append(out, "\"", control)?;
        for character in text.chars() {
            control.poll()?;
            match character {
                '"' => append(out, "\\\"", control)?,
                '\\' => append(out, "\\\\", control)?,
                '\u{8}' => append(out, "\\b", control)?,
                '\u{c}' => append(out, "\\f", control)?,
                '\n' => append(out, "\\n", control)?,
                '\r' => append(out, "\\r", control)?,
                '\t' => append(out, "\\t", control)?,
                ch if ch <= '\u{1f}' => {
                    let value = ch as u8;
                    let escape = [
                        b'\\',
                        b'u',
                        b'0',
                        b'0',
                        HEX[(value >> 4) as usize],
                        HEX[(value & 0x0f) as usize],
                    ];
                    let escaped =
                        core::str::from_utf8(&escape).map_err(|_| NodeWireError::Shape)?;
                    append(out, escaped, control)?;
                }
                other => {
                    out.reserve(other.len_utf8(), control)?;
                    out.text.push(other);
                }
            }
        }
        append(out, "\"", control)?;
        Ok(())
    }
    fn ordinal(
        out: &mut NodeWireText,
        mut value: u64,
        control: &mut WireControl<'_>,
    ) -> Result<(), NodeWireError> {
        let mut digits = [0_u8; 20];
        let mut start = digits.len();
        loop {
            start -= 1;
            digits[start] = b'0' + (value % 10) as u8;
            value /= 10;
            if value == 0 {
                break;
            }
        }
        let text = core::str::from_utf8(&digits[start..]).map_err(|_| NodeWireError::Shape)?;
        out.reserve(text.len(), control)?;
        out.text.push_str(text);
        Ok(())
    }
    fn head(
        out: &mut NodeWireText,
        view: &NodeKeyView<'_>,
        control: &mut WireControl<'_>,
    ) -> Result<(), NodeWireError> {
        out.reserve("{\"ordinal\":".len(), control)?;
        out.text.push_str("{\"ordinal\":");
        ordinal(out, view.ordinal(), control)?;
        out.reserve(",\"package\":".len(), control)?;
        out.text.push_str(",\"package\":");
        string(out, view.package(), control)?;
        out.reserve(",\"path\":[".len(), control)?;
        out.text.push_str(",\"path\":[");
        Ok(())
    }
    let mut out = NodeWireText {
        text: String::new(),
        lease: None,
    };
    let root = key.view();
    head(&mut out, &root, control)?;
    // Each frame: the remaining path and whether a segment was written yet.
    let mut stack = WireVec::new();
    stack.push((root.path(), false), control)?;
    while let Some(top) = stack.entries.last_mut() {
        control.poll()?;
        match top.0.next() {
            Some(segment) => {
                if top.1 {
                    out.reserve(1, control)?;
                    out.text.push(',');
                }
                top.1 = true;
                match segment {
                    PathSegmentView::Text(text) => string(&mut out, text, control)?,
                    PathSegmentView::Node(view) => {
                        head(&mut out, &view, control)?;
                        stack.push((view.path(), false), control)?;
                    }
                }
            }
            None => {
                out.reserve(2, control)?;
                out.text.push_str("]}");
                stack.entries.pop();
            }
        }
    }
    Ok(out)
}
/// The node identity `text` spells, read in one pass with an explicit stack
/// and a hand-written tokenizer for the fixed shape, so depth is bounded only
/// by memory and cost is linear in the text.
///
/// # Errors
///
/// A [`NodeWireError`] for malformed text, a failed storage reservation, or the
/// identity's own refusal ([`InvalidNodeKey`]).
/// Parse the canonical node wire shape with checked raw text and live parser storage.
pub fn node_key_from_text(
    text: &str,
    bounds: &crate::Bounds,
    storage: &crate::StorageBudget,
) -> Result<NodeKey, crate::Stop> {
    bounds.poll()?;
    bounds.check(
        crate::LimitKind::TextInputBytes,
        crate::length_amount(text.len()),
    )?;
    for (index, _) in text.chars().enumerate() {
        bounds.poll()?;
        bounds.check(
            crate::LimitKind::TextScalars,
            crate::length_amount(index + 1),
        )?;
    }
    let mut control = WireControl {
        bounds,
        storage,
        failure: None,
    };
    parse_wire_text(text, &mut control).map_err(|error| {
        control
            .failure
            .unwrap_or(crate::Stop::Semantic(crate::SemanticStop::NodeWire(error)))
    })
}

struct WireControl<'a> {
    bounds: &'a crate::Bounds,
    storage: &'a crate::StorageBudget,
    failure: Option<crate::Stop>,
}
impl WireControl<'_> {
    fn poll(&mut self) -> Result<(), NodeWireError> {
        self.bounds.poll().map_err(|stop| {
            self.failure = Some(stop);
            NodeWireError::Denied
        })
    }
    fn reserve(&mut self, bytes: usize) -> Result<crate::StorageLease, NodeWireError> {
        self.poll()?;
        self.storage
            .reserve(crate::length_amount(bytes))
            .map_err(|stop| {
                self.failure = Some(stop);
                NodeWireError::Denied
            })
    }
    fn allocation(&mut self, requested: usize) -> NodeWireError {
        self.failure = Some(crate::Stop::Physical(crate::PhysicalStop::Allocation {
            requested_bytes: requested,
        }));
        NodeWireError::Allocation
    }
    fn capacity(&mut self) -> NodeWireError {
        self.failure = Some(crate::Stop::Physical(crate::PhysicalStop::Capacity {
            requested: crate::Needed::Unrepresentable,
        }));
        NodeWireError::Allocation
    }
    fn node_error(&mut self, stop: crate::Stop) -> NodeWireError {
        if let crate::Stop::Semantic(crate::SemanticStop::NodeKey(invalid)) = stop {
            return NodeWireError::Key(invalid);
        }
        self.failure = Some(stop);
        NodeWireError::Denied
    }
}

struct WireString {
    text: String,
    lease: crate::StorageLease,
}
struct WireVec<T> {
    entries: Vec<T>,
    lease: Option<crate::StorageLease>,
}
impl<T> WireVec<T> {
    fn new() -> Self {
        Self {
            entries: Vec::new(),
            lease: None,
        }
    }
    fn push(&mut self, value: T, control: &mut WireControl<'_>) -> Result<(), NodeWireError> {
        control.poll()?;
        if self.entries.len() == self.entries.capacity() {
            let capacity = self
                .entries
                .capacity()
                .max(2)
                .checked_mul(2)
                .ok_or_else(|| control.capacity())?;
            let bytes = core::alloc::Layout::array::<T>(capacity)
                .map_err(|_| control.capacity())?
                .size();
            let lease = control.reserve(bytes)?;
            let mut replacement = Vec::new();
            replacement
                .try_reserve_exact(capacity)
                .map_err(|_| control.allocation(bytes))?;
            for item in core::mem::take(&mut self.entries) {
                control.poll()?;
                replacement.push(item);
            }
            self.entries = replacement;
            self.lease = Some(lease);
        }
        self.entries.push(value);
        Ok(())
    }
}

fn parse_wire_text(text: &str, control: &mut WireControl<'_>) -> Result<NodeKey, NodeWireError> {
    #[derive(Clone, Copy)]
    enum State {
        ObjStart,
        ObjNext,
        ObjAfter,
        PathStart,
        PathNext,
        PathAfter,
    }
    struct Frame {
        state: State,
        package: Option<WireString>,
        ordinal: Option<u64>,
        path_seen: bool,
        segments: WireVec<PathSegment>,
        text_storage: Option<crate::StorageLease>,
    }
    fn frame() -> Frame {
        Frame {
            state: State::ObjStart,
            package: None,
            ordinal: None,
            path_seen: false,
            segments: WireVec::new(),
            text_storage: None,
        }
    }
    fn skip(
        bytes: &[u8],
        at: &mut usize,
        control: &mut WireControl<'_>,
    ) -> Result<(), NodeWireError> {
        while matches!(bytes.get(*at), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            control.poll()?;
            *at += 1;
        }
        Ok(())
    }
    fn expect(
        bytes: &[u8],
        at: &mut usize,
        want: u8,
        control: &mut WireControl<'_>,
    ) -> Result<(), NodeWireError> {
        skip(bytes, at, control)?;
        if bytes.get(*at) == Some(&want) {
            *at += 1;
            Ok(())
        } else {
            Err(NodeWireError::Shape)
        }
    }
    // A JSON string starting at `at`; the cursor moves past it.
    fn string(
        text: &str,
        at: &mut usize,
        control: &mut WireControl<'_>,
    ) -> Result<WireString, NodeWireError> {
        let bytes = text.as_bytes();
        let start = *at;
        if bytes.get(start) != Some(&b'"') {
            return Err(NodeWireError::Shape);
        }
        let mut end = start + 1;
        loop {
            control.poll()?;
            match bytes.get(end) {
                Some(b'\\') => end += 2,
                Some(b'"') => break,
                Some(_) => end += 1,
                None => return Err(NodeWireError::Shape),
            }
        }
        *at = end + 1;
        let raw = text.get(start + 1..end).ok_or(NodeWireError::Shape)?;
        control.poll()?;
        let lease = control.reserve(raw.len())?;
        let mut decoded = String::new();
        decoded
            .try_reserve_exact(raw.len())
            .map_err(|_| control.allocation(raw.len()))?;
        let mut chars = raw.chars();
        fn hex(chars: &mut core::str::Chars<'_>) -> Result<u32, NodeWireError> {
            let mut value = 0;
            for _ in 0..4 {
                value = value * 16
                    + chars
                        .next()
                        .and_then(|c| c.to_digit(16))
                        .ok_or(NodeWireError::Shape)?;
            }
            Ok(value)
        }
        while let Some(next) = chars.next() {
            control.poll()?;
            let next = if next == '\\' {
                match chars.next().ok_or(NodeWireError::Shape)? {
                    '"' => '"',
                    '\\' => '\\',
                    '/' => '/',
                    'b' => '\u{8}',
                    'f' => '\u{c}',
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    'u' => {
                        let high = hex(&mut chars)?;
                        let scalar = if (0xd800..=0xdbff).contains(&high) {
                            if chars.next() != Some('\\') || chars.next() != Some('u') {
                                return Err(NodeWireError::Shape);
                            }
                            let low = hex(&mut chars)?;
                            if !(0xdc00..=0xdfff).contains(&low) {
                                return Err(NodeWireError::Shape);
                            }
                            0x10000 + ((high - 0xd800) << 10) + low - 0xdc00
                        } else {
                            high
                        };
                        char::from_u32(scalar).ok_or(NodeWireError::Shape)?
                    }
                    _ => return Err(NodeWireError::Shape),
                }
            } else {
                if next <= '\u{1f}' || next == '"' {
                    return Err(NodeWireError::Shape);
                }
                next
            };
            decoded.push(next);
        }
        Ok(WireString {
            text: decoded,
            lease,
        })
    }
    let bytes = text.as_bytes();
    control.poll()?;
    let mut at = 0;
    expect(bytes, &mut at, b'{', control)?;
    let mut stack = WireVec::new();
    stack.push(frame(), control)?;
    loop {
        control.poll()?;
        skip(bytes, &mut at, control)?;
        let Some(top) = stack.entries.last_mut() else {
            return Err(NodeWireError::Shape);
        };
        let next = bytes.get(at).copied();
        match top.state {
            State::ObjAfter if next == Some(b',') => {
                at += 1;
                top.state = State::ObjNext;
            }
            State::ObjAfter | State::ObjStart if next == Some(b'}') => {
                at += 1;
                let Some(done) = stack.entries.pop() else {
                    return Err(NodeWireError::Shape);
                };
                if !done.path_seen {
                    return Err(NodeWireError::Shape);
                }
                let package = done.package.ok_or(NodeWireError::Shape)?;
                let ordinal = done.ordinal.ok_or(NodeWireError::Shape)?;
                control.poll()?;
                let mut text_storage = package.lease;
                if let Some(lease) = done.text_storage {
                    text_storage.merge(lease).expect("same wire storage owner");
                }
                let key = NodeKey::construct_admitted_storage(
                    package.text,
                    done.segments.entries,
                    ordinal,
                    control.bounds,
                    control.storage,
                    done.segments.lease,
                    Some(text_storage),
                )
                .map_err(|stop| control.node_error(stop))?;
                match stack.entries.last_mut() {
                    Some(parent) => parent.segments.push(PathSegment::Node(key), control)?,
                    None => {
                        skip(bytes, &mut at, control)?;
                        return if at == bytes.len() {
                            Ok(key)
                        } else {
                            Err(NodeWireError::Shape)
                        };
                    }
                }
            }
            State::ObjStart | State::ObjNext => {
                let name = string(text, &mut at, control)?;
                expect(bytes, &mut at, b':', control)?;
                skip(bytes, &mut at, control)?;
                match name.text.as_str() {
                    "package" if top.package.is_none() => {
                        top.package = Some(string(text, &mut at, control).map_err(|error| {
                            if matches!(error, NodeWireError::Denied | NodeWireError::Allocation) {
                                error
                            } else {
                                NodeWireError::Package
                            }
                        })?);
                    }
                    "ordinal" if top.ordinal.is_none() => {
                        let start = at;
                        while matches!(bytes.get(at), Some(b'0'..=b'9')) {
                            control.poll()?;
                            at += 1;
                        }
                        let digits = text.get(start..at).ok_or(NodeWireError::Ordinal)?;
                        if digits.len() > 20 || digits.len() > 1 && digits.starts_with('0') {
                            return Err(NodeWireError::Ordinal);
                        }
                        top.ordinal = Some(digits.parse().map_err(|_| NodeWireError::Ordinal)?);
                    }
                    "path" if !top.path_seen => {
                        expect(bytes, &mut at, b'[', control)?;
                        top.path_seen = true;
                        top.state = State::PathStart;
                        continue;
                    }
                    _ => return Err(NodeWireError::Shape),
                }
                top.state = State::ObjAfter;
            }
            State::ObjAfter => return Err(NodeWireError::Shape),
            State::PathAfter if next == Some(b',') => {
                at += 1;
                top.state = State::PathNext;
            }
            State::PathAfter | State::PathStart if next == Some(b']') => {
                at += 1;
                top.state = State::ObjAfter;
            }
            State::PathStart | State::PathNext => match next {
                Some(b'"') => {
                    let name = string(text, &mut at, control).map_err(|error| {
                        if matches!(error, NodeWireError::Denied | NodeWireError::Allocation) {
                            error
                        } else {
                            NodeWireError::Path
                        }
                    })?;
                    if let Some(previous) = &mut top.text_storage {
                        previous.merge(name.lease).expect("same wire owner");
                    } else {
                        top.text_storage = Some(name.lease);
                    }
                    top.segments.push(PathSegment::Text(name.text), control)?;
                    top.state = State::PathAfter;
                }
                Some(b'{') => {
                    at += 1;
                    top.state = State::PathAfter;
                    stack.push(frame(), control)?;
                }
                _ => return Err(NodeWireError::Path),
            },
            State::PathAfter => return Err(NodeWireError::Path),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use ix_trace_rs::trace;
    use serde_json::json;

    fn fixture_bounds(cancel: crate::Cancel) -> crate::Bounds {
        crate::Bounds::new(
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
            cancel,
        )
    }
    fn decode_json_fixture(value: &Value) -> Result<NodeKey, NodeWireError> {
        node_key_from_json(
            value,
            &fixture_bounds(crate::Cancel::new()),
            &fixture_owner(),
        )
        .map_err(|stop| match stop {
            crate::Stop::Semantic(crate::SemanticStop::NodeWire(error)) => error,
            _ => NodeWireError::Allocation,
        })
    }
    fn fixture_owner() -> crate::StorageBudget {
        crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30)
    }
    fn encode_fixture(key: &NodeKey) -> Result<String, NodeWireError> {
        node_key_to_text(key, &fixture_bounds(crate::Cancel::new()), &fixture_owner())
            .map(|text| text.text)
            .map_err(|stop| match stop {
                crate::Stop::Semantic(crate::SemanticStop::NodeWire(error)) => error,
                _ => NodeWireError::Allocation,
            })
    }
    fn decode_fixture(text: &str) -> Result<NodeKey, NodeWireError> {
        node_key_from_text(
            text,
            &fixture_bounds(crate::Cancel::new()),
            &fixture_owner(),
        )
        .map_err(|stop| match stop {
            crate::Stop::Semantic(crate::SemanticStop::NodeWire(error)) => error,
            _ => NodeWireError::Allocation,
        })
    }

    #[trace(
        "TC-1406",
        "FR-201-AC-50",
        "TC-961",
        "FR-413-AC-8",
        "FR-413-AC-9",
        "FR-413-AC-10",
        "FR-413-AC-11",
        "FR-413-AC-12"
    )]
    #[test]
    fn bounded_wire_roundtrip_owns_the_returned_storage_and_observes_cancel() {
        use std::sync::{
            atomic::{AtomicU64, AtomicUsize, Ordering},
            Arc, OnceLock,
        };
        let key = NodeKey::new("owner", vec![PathSegment::Text("node".into())], 7).unwrap();
        let owner = fixture_owner();
        let text = node_key_to_text(&key, &fixture_bounds(crate::Cancel::new()), &owner).unwrap();
        assert!(owner.live() >= text.len() as u64);
        let raw = String::from(text.as_str());
        drop(text);
        assert_eq!(owner.live(), 0);
        let peak = Arc::new(AtomicU64::new(0));
        let observed = peak.clone();
        let measured_owner = owner.clone();
        let cancel = crate::Cancel::observing(move || {
            observed.fetch_max(measured_owner.live(), Ordering::Relaxed);
        });
        let decoded = node_key_from_text(&raw, &fixture_bounds(cancel), &owner).unwrap();
        assert_eq!(decoded, key);
        let maximum = peak.load(Ordering::Relaxed);
        assert!(maximum > 0);
        assert!(owner.live() > 0);
        drop(decoded);
        assert_eq!(owner.live(), 0);
        let exact = crate::StorageBudget::new(crate::StorageClass::Workspace, maximum);
        assert_eq!(
            node_key_from_text(&raw, &fixture_bounds(crate::Cancel::new()), &exact).unwrap(),
            key
        );
        let short = crate::StorageBudget::new(crate::StorageClass::Workspace, maximum - 1);
        assert!(matches!(
            node_key_from_text(&raw, &fixture_bounds(crate::Cancel::new()), &short),
            Err(crate::Stop::Physical(
                crate::PhysicalStop::WorkspaceLimit { .. }
            ))
        ));
        assert_eq!(short.live(), 0);
        let slot = Arc::new(OnceLock::<crate::Cancel>::new());
        let observed = slot.clone();
        let polls = AtomicUsize::new(0);
        let cancel = crate::Cancel::observing(move || {
            if polls.fetch_add(1, Ordering::Relaxed) == 10 {
                observed
                    .get()
                    .unwrap()
                    .cancel(crate::CancelCause::Requested);
            }
        });
        slot.set(cancel.clone()).unwrap();
        assert_eq!(
            node_key_from_text(&raw, &fixture_bounds(cancel), &owner).unwrap_err(),
            crate::Stop::Cancelled {
                cause: crate::CancelCause::Requested
            }
        );
        assert_eq!(owner.live(), 0);
    }

    #[test]
    #[trace(
        "TC-961",
        "FR-413-AC-9",
        "FR-413-AC-10",
        "FR-413-AC-11",
        "FR-413-AC-12"
    )]
    fn bounded_borrowed_dom_and_writer_owners() {
        use std::sync::{
            atomic::{AtomicU64, AtomicUsize, Ordering},
            Arc, OnceLock,
        };
        let key = NodeKey::new("package", vec![PathSegment::Text("a".repeat(1024))], 2).unwrap();
        let dom = node_key_to_json(&key).unwrap();
        let owner = fixture_owner();
        let peak = Arc::new(AtomicU64::new(0));
        let observed = peak.clone();
        let measured_owner = owner.clone();
        let bounds = fixture_bounds(crate::Cancel::observing(move || {
            observed.fetch_max(measured_owner.live(), Ordering::Relaxed);
        }));
        let decoded = node_key_from_json(&dom, &bounds, &owner).unwrap();
        let maximum = peak.load(Ordering::Relaxed).max(owner.live());
        assert_eq!(decoded, key);
        assert!(owner.live() > 0);
        drop(decoded);
        assert_eq!(owner.live(), 0);
        let exact = crate::StorageBudget::new(crate::StorageClass::Workspace, maximum);
        let short = crate::StorageBudget::new(crate::StorageClass::Workspace, maximum - 1);
        let ordinary = fixture_bounds(crate::Cancel::new());
        assert_eq!(node_key_from_json(&dom, &ordinary, &exact).unwrap(), key);
        assert!(matches!(
            node_key_from_json(&dom, &ordinary, &short),
            Err(crate::Stop::Physical(
                crate::PhysicalStop::WorkspaceLimit { .. }
            ))
        ));
        assert_eq!(short.live(), 0);
        for writer in [false, true] {
            let slot = Arc::new(OnceLock::<crate::Cancel>::new());
            let observed = slot.clone();
            let polls = AtomicUsize::new(0);
            let cancel = crate::Cancel::observing(move || {
                if polls.fetch_add(1, Ordering::Relaxed) == 100 {
                    observed
                        .get()
                        .unwrap()
                        .cancel(crate::CancelCause::Requested);
                }
            });
            slot.set(cancel.clone()).unwrap();
            let bounds = fixture_bounds(cancel);
            let stop = if writer {
                node_key_to_text(&key, &bounds, &owner).unwrap_err()
            } else {
                node_key_from_json(&dom, &bounds, &owner).unwrap_err()
            };
            assert_eq!(
                stop,
                crate::Stop::Cancelled {
                    cause: crate::CancelCause::Requested
                }
            );
            assert_eq!(owner.live(), 0);
        }
    }

    fn text(value: &str) -> PathSegment {
        PathSegment::Text(value.into())
    }

    fn nested(levels: usize) -> NodeKey {
        let mut key = NodeKey::new("lib", alloc::vec![text("leaf")], 0).unwrap();
        for level in 0..levels {
            key = NodeKey::new(
                "lib",
                alloc::vec![text("wrap"), PathSegment::Node(key)],
                level as u64,
            )
            .unwrap();
        }
        key
    }

    #[trace("TC-961", "FR-413-AC-2", "FR-413-AC-3")]
    #[test]
    fn deep_text_round_trips_and_matches_the_value_spelling() {
        let key = nested(200);
        let text = encode_fixture(&key).unwrap();
        assert_eq!(decode_fixture(&text).unwrap(), key);
        let shallow = nested(3);
        let value = node_key_to_json(&shallow).unwrap();
        assert_eq!(
            encode_fixture(&shallow).unwrap(),
            serde_json::to_string(&value).unwrap()
        );
    }

    #[trace("TC-961", "FR-413-AC-3")]
    #[test]
    fn two_thousand_deep_text_reads_in_one_pass() {
        let key = nested(2000);
        let text = encode_fixture(&key).unwrap();
        assert_eq!(decode_fixture(&text).unwrap(), key);
    }

    #[trace("TC-961", "FR-413-AC-7")]
    #[test]
    fn malformed_text_is_refused() {
        for bad in [
            "",
            "{}",
            r#"{"ordinal":1,"package":"p"}"#,
            r#"{"ordinal":1,"package":"p","path":[],"x":1}"#,
            r#"{"ordinal":01,"package":"p","path":["a"]}"#,
            r#"{"ordinal":1,"package":"p","path":[1]}"#,
            r#"{"ordinal":1,"package":"p","path":["a"]} x"#,
            r#"{"ordinal":1,"ordinal":1,"package":"p","path":["a"]}"#,
        ] {
            assert!(decode_fixture(bad).is_err(), "{bad}");
        }
        let any_order = r#" {"path":["a"], "package":"p","ordinal":2} "#;
        assert!(decode_fixture(any_order).is_ok());
    }

    #[trace("TC-961", "FR-413-AC-3")]
    #[test]
    fn a_nested_identity_round_trips() {
        let inner = NodeKey::new("dep", alloc::vec![text("a"), text("")], 7).unwrap();
        let key = NodeKey::new(
            "lib",
            alloc::vec![text("op"), PathSegment::Node(inner), text("z")],
            3,
        )
        .unwrap();
        let wire = node_key_to_json(&key).unwrap();
        assert_eq!(decode_json_fixture(&wire).unwrap(), key);
    }

    #[trace("TC-961", "FR-413-AC-1")]
    #[test]
    fn the_wire_shape_carries_package_path_and_ordinal_only() {
        let key = NodeKey::new("lib", alloc::vec![text("a")], 2).unwrap();
        let wire = node_key_to_json(&key).unwrap();
        assert_eq!(wire, json!({"package": "lib", "path": ["a"], "ordinal": 2}));
    }

    #[trace("TC-961", "FR-413-AC-3")]
    #[test]
    fn text_and_json_round_trip_empty_segments_and_maximum_ordinal() {
        let key = NodeKey::new(
            "lib",
            alloc::vec![text(""), text("leaf")],
            crate::MAX_NODE_ORDINAL,
        )
        .unwrap();
        let wire = node_key_to_json(&key).unwrap();
        assert_eq!(decode_json_fixture(&wire).unwrap(), key);
        let text = encode_fixture(&key).unwrap();
        assert_eq!(decode_fixture(&text).unwrap(), key);
    }

    #[trace("TC-961", "FR-413-AC-4")]
    #[test]
    fn nesting_far_beyond_any_small_depth_round_trips_without_stack_growth() {
        let key = nested(10_000);
        let wire = node_key_to_json(&key).unwrap();
        assert_eq!(decode_json_fixture(&wire).unwrap(), key);
        discard_node_json(wire);
    }

    #[trace("TC-961", "FR-413-AC-5")]
    #[test]
    fn malformed_shapes_are_refused_by_member() {
        let refuse = |value: Value| decode_json_fixture(&value).unwrap_err();
        assert_eq!(refuse(json!("x")), NodeWireError::Shape);
        assert_eq!(
            refuse(json!({"package": "a", "path": ["p"]})),
            NodeWireError::Shape
        );
        assert_eq!(
            refuse(json!({"package": "a", "path": ["p"], "ordinal": 0, "x": 1})),
            NodeWireError::Shape
        );
        assert_eq!(
            refuse(json!({"package": 1, "path": ["p"], "ordinal": 0})),
            NodeWireError::Package
        );
        assert_eq!(
            refuse(json!({"package": "a", "path": "p", "ordinal": 0})),
            NodeWireError::Path
        );
        assert_eq!(
            refuse(json!({"package": "a", "path": [1], "ordinal": 0})),
            NodeWireError::Path
        );
        assert_eq!(
            refuse(json!({"package": "a", "path": ["p"], "ordinal": -1})),
            NodeWireError::Ordinal
        );
    }

    #[trace("TC-961", "FR-413-AC-6")]
    #[test]
    fn an_inadmissible_identity_is_refused_by_the_key() {
        let empty_package = json!({"package": "", "path": ["p"], "ordinal": 0});
        assert_eq!(
            decode_json_fixture(&empty_package),
            Err(NodeWireError::Key(InvalidNodeKey::EmptyPackage))
        );
        let empty_path = json!({"package": "a", "path": [], "ordinal": 0});
        assert_eq!(
            decode_json_fixture(&empty_path),
            Err(NodeWireError::Key(InvalidNodeKey::EmptyPath))
        );
    }

    #[trace("TC-961", "FR-413-AC-2")]
    #[test]
    fn text_writer_escapes_round_trip_every_string_class() {
        let key = NodeKey::new(
            "\"",
            alloc::vec![
                text("\\"),
                text("\u{8}"),
                text("\u{c}"),
                text("\n"),
                text("\r"),
                text("\t"),
                text("\u{1}"),
                text("/"),
                text("é"),
            ],
            0,
        )
        .unwrap();
        let expected = r#"{"ordinal":0,"package":"\"","path":["\\","\b","\f","\n","\r","\t","\u0001","/","é"]}"#;
        let text = encode_fixture(&key).unwrap();
        assert_eq!(text, expected);
        assert_eq!(decode_fixture(&text).unwrap(), key);
    }

    #[trace("TC-961", "FR-413-AC-8")]
    #[test]
    fn text_reader_refuses_malformed_string_escapes() {
        let package_cases = [
            alloc::string::String::from(r#"{"package":"\ud800","path":["a"],"ordinal":0}"#),
            alloc::string::String::from(r#"{"package":"\q","path":["a"],"ordinal":0}"#),
            alloc::format!(r#"{{"package":"a{}","path":["a"],"ordinal":0}}"#, '\u{1}'),
        ];
        for input in package_cases {
            assert_eq!(decode_fixture(&input), Err(NodeWireError::Package));
        }

        let path_cases = [
            alloc::string::String::from(r#"{"package":"p","path":["\ud800"],"ordinal":0}"#),
            alloc::string::String::from(r#"{"package":"p","path":["\q"],"ordinal":0}"#),
            alloc::format!(r#"{{"package":"p","path":["a{}"],"ordinal":0}}"#, '\u{1}'),
        ];
        for input in path_cases {
            assert_eq!(decode_fixture(&input), Err(NodeWireError::Path));
        }
    }
}
