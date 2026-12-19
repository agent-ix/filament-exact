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

> **Bounded execution revision:** FR-359, FR-418 and FR-421 supersede ordered accounting and cumulative-limit obligations in this document. Assertions or procedures that require work pricing, charge events or counts, predicted workspace as a semantic value-limit, or cancellation encoded as an accounting denial are retired. The remaining semantic, storage and type obligations remain active under the new typed-stop and admission contracts.

## Description

Verify FR-415-AC-1 through FR-415-AC-7: `ValueType::ClockReference` admits
only clock-place references, the constructor admits exactly the canonical
`place/v2` encoding, a value round trips through its outputs, equality is by
place id text across universes including when nested in options, sequences and
map values, collection keys order by that text, map equality recognizes
cross-universe keys with the same text, Rust hash identity uses text alone,
and a value charges one occurrence and its text length.

Fixture: `A` is the literal text of FSL FR-230-AC-43. `A(K=x)` is `A` with
its second component replaced by the lowercase hex of the JCS JSON `x`, and
likewise `A(P=x)`, `A(T=x)` and `A(J=x)` for the first, fourth and fifth
components. `U1` and `U2` are two distinct `UniverseId` fixtures.
`Tq` is `[["field",["source","a","i","ix://i/C"],"ix://i/C/q",["collection","sequence","0",null,["clock"]]],["collection","sequence","0",null,["clock"]]]`.

## Test Procedure

1. For AC-1, build `c = ClockPlaceReference::new(U1, A)` and offer
   `Value::ClockReference(c)` to `ValueType::ClockReference`,
   `ValueType::Reference(EffectiveId::fixture(6))`, `Text`, `String`, `Bytes`
   and `JsonObject`. Offer to `ValueType::ClockReference` an object reference
   `ObjectReference::new(U1, EffectiveId::fixture(6), ObjectId::new(A))` and
   Text, String, Bytes and JsonObject values that hold `A`. Compare two
   `ValueType::ClockReference` values. Build `Option<ClockReference>`,
   `Sequence<ClockReference>[0, 3]` and `Map<String, ClockReference>` values
   holding `c`, call `MapType::new` with key type `ClockReference`, and build a
   `Map<ClockReference, Integer>` value from the entries `A(K="c/e") -> 1`
   and `A(K="c/d") -> 2`, in that insertion order, then read its entries and
   compare the keys of the two.
2. For AC-2, construct `A` and `A(T=Tq, J=[["slot","1","7"]])` under `U1`.
   Then construct each refused text AC-2 lists: `A` with its first hex
   letter uppercased; `A` with prefix `place/v1/`; `A` without its fifth
   component; `A` followed by `/`; `A` with its third component empty; `A`
   with its third component shortened by one digit; `A` with one digit
   replaced by `g`; `A(K="")`; `A(K=1)`; `A(T=[])`;
   `A(J=[["slot","0","0"]])`; `A(J=[["slot","01","0"]])`; `A` with its fifth
   component `5b205d` (`[ ]`); `A` with its second component `ff`;
   `A(T=Tq, J=[])`; `A(T=Tq, J=[["slot","0","7"]])`;
   `A(T=Tq, J=[["slot","1"]])`; `A(T=Tq, J=[["slots","1","7"]])`; and
   `A(P="x")`.
3. For AC-3, for each text step 2 accepts, read the value's text and
   universe, construct a second value from them, plan equality between the
   two values and compare their keys.
4. For AC-4, plan and evaluate equality under `U1` between two values of `A`,
   then between `A` and each of `A(K="c/e")`, `A` with the `field` member
   URI `ix://i/C/y`, and `A(P=["source","a","i","ix://i/other"])`, recording
   the planned pair count and charges. Plan equality between `A` under `U1`
   and the identical text under `U2`; also compare `A` under `U1` with
   `A(K="c/e")` under `U2`. Repeat the equal-text and different-text pairs
   inside `Option<ClockReference>`, `Sequence<ClockReference>` and a
   `Map<String, ClockReference>` value. Plan equality between
   `c` and the object reference of step 1, a Text holding `A` and a String
   holding `A`.
5. For AC-5, compare keys of `A(K="c")` and `A(K="c/d")`, of `A(K="c/d")`
   and `A(K="c/e")`, of `A(P=["source","a","i","ix://i/b"], K="c/e")`
   and `A(K="c/d")`, of `A` under `U1` and the identical text under `U2`,
   of `A` and `A`, and of `c` and the object reference of step 1. Inspect
   the public API of `ClockPlaceReference` and `Value` for an ordering
   operator. Build a `Set<ClockReference>` from equal-text `A` values under
   `U1` and `U2` and from different-text values in each of two insertion
   orders. Build two `Map<ClockReference, Integer>` values with the equal-text
   key under `U1` and `U2`, respectively, and compare them. Construct two
   `ClockPlaceReference` values directly from equal text under `U1` and `U2`;
   compare their Rust equality and ordering, and hash each with identically
   initialized standard hashers.
6. For AC-6, read `occ` and `text()` of `c`, taking the text's byte length as the caller's charge, then rerun
   the existing object-reference, scalar, composite, Bytes, JsonObject, UUID
   and Timestamp admission, equality, key and accounting vectors.
7. For AC-7, exercise every accepted and refused text from AC-2 with a
   preallocated recording reservation. The isolated allocation-counter test
   measures both accepted texts and asserts exactly one allocation of exactly
   `text.len()` after the matching reservation; it measures every refused
   text and asserts no allocation and no storage request. Deny the retained-
   text request and assert typed storage denial, one exact request and no
   allocation or value.

## Expected Results

1. Only `ValueType::ClockReference` admits `c`; it rejects the object
   reference and the four text-bearing values; the two types are equal; the
   three wrapper values build and admit; `MapType::new` builds the map type;
   the map value is admitted and its entries read `"c/e"` then `"c/d"` (the supplied order), and
   `compare_keys` orders `"c/d"` before `"c/e"`.
2. Both accepted texts construct. Every refused text returns
   `ConstructionRefusal { component: Component::Value, cause:
   PlaceIdNoncanonical }` with no value and no `CheckedInvariant` fault.
3. The text output equals the supplied text byte for byte, the universe
   output equals `U1`, equality is `true` and the key is `Equal`.
4. `A` against `A` is `true`; the equal-text pair under `U1` and `U2` is
   `true`; the different-text pair is `false`; the three other variants are
   `false`, each with the Boolean-leaf pair count and charges. Equal-text
   pairs nested in options, sequences and map values are true; the
   different-text counterparts are false.
   The three mixed-kind plans return `CheckedInvariant { cause:
   ValueKindMismatch }`.
5. `A(K="c")` is `Less` than `A(K="c/d")`; `A(K="c/d")` is `Less` than
   `A(K="c/e")`; the value with `P` ending `ix://i/b` is `Less` than
   `A(K="c/d")` although its `K` is greater; equal `A` texts under `U1` and
   `U2` have key `Equal`; the mixed pair is `None`. No ordering operator
   exists. The set has one entry for the equal-text pair and otherwise holds
   its values in place-text key order, independent of insertion order. The
   two maps with equal keys under different universes compare equal. Direct
   Rust equality for the two references is true, their `Ord` comparison is
   `Equal`, and hashing each with identically initialized hashers produces
   the same hash.
6. `occ` is one and `text()` is `A`, whose byte length 279 is the caller's `Charge::size`; every existing vector
   keeps its result.
7. Every accepted text produces the same value with one exact reservation
   preceding its sole allocation. Refused texts remain `PlaceIdNoncanonical`
   and request no storage. A denied reservation returns typed storage denial
   and no value.
