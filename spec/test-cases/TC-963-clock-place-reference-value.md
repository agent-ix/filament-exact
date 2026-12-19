---
id: TC-963
title: "A clock-place reference is a distinct kernel value compared and keyed by place"
type: TC
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-415
    type: verifies
---
# TC-963: A clock-place reference is a distinct kernel value compared and keyed by place

## Description

Verify the surviving criteria of [FR-415](../functional/FR-415-clock-place-reference-value.md) under the bounded-execution contract.

## Test Procedure

- FR-415-AC-1. A clock-place reference is admitted by `ValueType::ClockReference` and by no other type: `ValueType::Reference(e)`, `Text`, `String`, `Bytes` and `JsonObject` each reject it. `ValueType::ClockReference` rejects an object `Value::Reference` of the same universe whose object identity is the same place id text, and rejects Text, String, Bytes and JsonObject values that hold that text. Two `ValueType::ClockReference` values are equal types. `Option<ClockReference>`, `Sequence<ClockReference>[0, 3]` and `Map<String, ClockReference>` build and admit values whose payload, elements or map values are clock-place references. `MapType::new` with key type `ClockReference` builds a map type, and a `Map<ClockReference, Integer>` value built from the keys `A(K="c/e")` and `A(K="c/d")` (TC-963 fixture notation), in that insertion order, is admitted and retains the supplied order, so its entries read `"c/e"` then `"c/d"`, while `compare_keys` still orders `"c/d"` before `"c/e"`.
- FR-415-AC-2. `ClockPlaceReference::new` builds a value from the literal `place/v2` text of FSL FR-230-AC-43, and from the same text with `J` replaced by the hex of `[["slot","1","7"]]` where `T` is `Tq`, a field entry followed by one `collection` entry at position 1 (the slot form of FSL FR-106-AC-81). It returns `PlaceIdNoncanonical`, with no value and no `CheckedInvariant` fault, for: the AC-43 text with one hex letter in uppercase; with `place/v1/` as prefix; with four components; with a trailing `/`; with an empty component; with an odd-length or non-hex component; with `K` the hex of `""`; with `K` the hex of a JSON number `1`; with `T` the hex of `[]`; with `J` the hex of `[["slot","0","0"]]` (a slot entry where `T` has no `collection` entry); with `J` the hex of `[["slot","01","0"]]`; with `J` the hex of `[ ]` (whitespace, not JCS); with a component whose octets are not UTF-8; with `T` = `Tq` and `J` the hex of `[]` (missing slot entry); with `T` = `Tq` and `J` the hex of `[["slot","0","7"]]` (wrong `pathPosition`); with `T` = `Tq` and `J` the hex of `[["slot","1"]]` (two strings); with `T` = `Tq` and `J` the hex of `[["slots","1","7"]]` (first string not `"slot"`); and with `P` the hex of `"x"` (not an array).
- FR-415-AC-3. For each text AC-2 accepts, the value's text output equals the supplied text byte for byte, its universe output equals the supplied universe, and `ClockPlaceReference::new` over those two outputs gives a value whose equality with the original is `true` and whose key is `Equal`.
- FR-415-AC-4. Equal canonical clock-place texts compare equal across universes. Texts differing in key, field member or population compare false independently of universe. These comparisons agree when nested in Option, Sequence and Map values. Pairing a clock-place reference with an object reference, Text or String refuses ValueKindMismatch.
- FR-415-AC-5. `compare_keys` orders by place id text in unsigned octet order, independent of universe: `K` = `"c"` before `K` = `"c/d"` and `"c/d"` before `"c/e"`, with the other components equal; it orders two values that differ in `P` by `P` before considering `K`. Equal place id texts in different universes have key `Equal`. A clock-place reference against an object reference returns `None`. The kernel exposes no ordering operator over clock-place references. A `Set<ClockReference>` built from values in any insertion order holds them in this key order and coalesces equal place id texts across universes. Two `Map<ClockReference, Integer>` values with equal place id text keys under different universes and equal mapped values compare equal. As Rust values, `ClockPlaceReference`s with equal text and different universes compare equal and produce equal hashes.
- FR-415-AC-6. A clock-place reference has one value occurrence and exposes its place-id text through text(); the byte length of the AC-43 fixture is 279. Existing reference, scalar and composite semantic equality and key vectors retain their meanings.
- FR-415-AC-7. For every accepted and refused place-id text in AC-2, `ClockPlaceReference::new` produces the same canonical value or `PlaceIdNoncanonical` refusal as before. The borrowed scan allocates no temporary buffers. A valid text requests exactly one reservation of `text.len()` before the only allocation; allocator-observed bytes equal that request. A denied request produces typed storage denial without a value; invalid text makes no reservation request.

## Expected Results

The independent semantic controls in the procedure return the specified exact decisions, values or refusals. Where a case exercises size or storage admission, an admitted exact fit completes and the corresponding denied case returns its applicable typed stop, with no partial completed value and temporary reservations released.

## Status

Current evidence is identified by the executable trace bindings for the criteria above. The former cumulative accounting and notification assertions are retired.
