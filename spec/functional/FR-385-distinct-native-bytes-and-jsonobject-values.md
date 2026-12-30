---
id: FR-385
title: "Keep Bytes and JsonObject as distinct native kernel values"
type: FR
relationships:
  - target: ix://agent-ix/filament-spec-language/FR-056
    type: references
  - target: ix://agent-ix/filament-specification/FR-149
    type: references
  - target: ix://agent-ix/filament-specification/FR-322
    type: references
  - target: ix://agent-ix/filament-exact/FR-370
    type: references
---
# FR-385: Keep Bytes and JsonObject as distinct native kernel values

## Description

The kernel carries Bytes and canonical JsonObject as distinct native value kinds, preserving their language-defined equality, key and canonical representation.

## Behavior

1. Bytes equality compares the complete octet sequence. Canonical JSON equality compares the RFC 8785 retained spelling. Neither kind is interchangeable with text or the other kind.
2. JSON construction admits raw input size before parsing, uses fallible parser frames and sorting buffers, accounts for owned member spellings and output buffers, and observes cancellation during decoding and output copying.
3. A JSON object canonicalizes members by UTF-16 lexical order, refuses duplicate member names, preserves array order and canonicalizes valid string and binary64 number spelling. Reject malformed input and nonfinite number representations.
4. Invalid input, workspace refusal, allocator failure and capacity failure have distinct typed outcomes. Release temporary storage on failure and transfer the canonical output lease to the returned JsonObject.
5. The public operation takes Bounds and a storage owner; the former parallel callback route and initialized-length event schedule are retired.
6. An admitted JsonObject exposes an ordered structural walk of its retained spelling. It reports array and object boundaries and closing counts, property names in canonical UTF-16 order, decoded string scalars, and borrowed canonical number tokens. Construction and the walk share the lexical rules. The walk applies its supplied Bounds and grows temporary frames with checked, fallible allocation; it takes no storage owner or storage budget. It polls cancellation on entry before checking `text_input_bytes` against the complete retained spelling. It polls before each value node and property name and checks each increment against `value_occurrences` before visiting that occurrence. Decoded scalars are part of their string or property occurrence. The walk allocates each required frame before sending its opening event. It returns the first execution or recipient stop.
7. Copying an admitted JsonObject checks the canonical spelling against `text_input_bytes` and counts one `value_occurrences` before allocating. Copies of spellings up to eight bytes use fallible allocation without a storage lease. Larger copies admit their requested bytes before allocation and retain a lease for the resulting buffer capacity. Long copies poll cancellation at a coarse stride.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-385-AC-1 | A Bytes value is admitted only by `ValueType::Bytes` and a JsonObject value only by `ValueType::JsonObject`; crossed kinds and Text, Integer, Reference, UUID and Timestamp values are rejected by both, without a conversion. | Test |
| FR-385-AC-2 | Bytes payloads the empty text, `00`, `00ff` and `deadbeef` construct; `00FF`, `0`, `0x00`, `00 ff`, ` 00` and `gg` return `BytesNoncanonical` with no value and no `CheckedInvariant` fault. | Test |
| FR-385-AC-3 | JsonObject payloads `{}`, `[]`, `3`, `"x"`, `null`, `{"a":1,"b":[true,null]}` and `{"a":9007199254740992}`, the literal-character strings `"é"` (U+00E9), `"\n"`, `"\u001f"`, `"\\"`, `"\""` and `"/"`, and the members `{"𐀀":1,"￿":2}` (printed in canonical form: the member names are the literal characters U+10000, whose UTF-16 code units D800 DC00 precede U+FFFF, then U+FFFF, with no escape in the payload) construct; `{"b":1,"a":1}`, `{"a": 1}`, `{"a":1.0}`, `{"a":1e2}`, `{"a":-0}`, `{"a":9007199254740993}`, `{"a":1e999}`, `{"a":1,"a":2}`, `"\u00e9"` (an escape JCS writes literally), `"\/"`, `"\u001F"` (uppercase hex), `"\u000a"` (JCS writes `\n`), `"\ud83d\ude00"` (an escaped supplementary-plane character), `"\ud800"` (a lone surrogate), `{"￿":2,"𐀀":1}` (the same two literal member names in code point order, not UTF-16 code unit order), the empty text and `{` return `JsonObjectNoncanonical` with no value. A payload of 100000 nested arrays constructs without a stack overflow. | Test |
| FR-385-AC-4 | Bytes 00ff equals 00ff and differs from 00fe and 00ff00. The JSON object {"a":1,"b":[true,null]} equals itself and differs from {"a":1,"b":[null,true]}, {"a":2,"b":[true,null]} and {"a":1}. Each same-kind pair has one planned leaf pair. | Test |
| FR-385-AC-5 | A direct equality plan pairing Bytes or JsonObject with another kind returns `Refusal::CheckedInvariant { cause: ValueKindMismatch }`, and a direct mixed-kind `compare_keys` returns `None`. | Test |
| FR-385-AC-6 | `compare_keys` over Bytes `02` and `0a` orders `02` first, over `0a` and `0a00` orders `0a` first (proper prefix), and over `0200` and `10` orders `0200` first, equal payloads have equal keys, and neither kind exposes an ordering operator. | Test |
| FR-385-AC-7 | Bytes `deadbeef` accounts four variable octets and the JsonObject `{"a":1}` accounts seven; existing scalar, composite, UUID and Timestamp admission, equality, key and accounting vectors retain their results. | Test |
| FR-385-AC-8 | Bounded JSON construction preserves canonical output and invalid-input decisions for all JSON kinds, whitespace, reordered members, escaped and literal Unicode, supplementary pairs, lone surrogates, duplicate names at nested depths, UTF-16 ordering, finite binary64 rounding and malformed input. | Test |
| FR-385-AC-9 | JSON construction bounds parser and output workspace, observes cancellation during scanning, escape decoding, sorting and serialization, and distinguishes invalid input, capacity, storage and allocator failures. | Test |
| FR-385-AC-10 | With serde_json arbitrary_precision both enabled and disabled, one Exact numeric owner produces the same helper bytes and strict canonical-caller outcomes: fraction `1.5` and exponent `1e+30` remain numbers and admit; out-of-range `1e999` refuses; non-shortest `1.0` canonicalizes to `1` in the helper and strictly refuses; authored object `{"$serde_json::private::Number":"1.5"}` remains that object and admits. Differential controls record pre-change helper bytes and strict outcomes in both configurations, including the corrected private-map helper output and strict rejection of valid numbers in the old arbitrary-precision build. The existing 128-container limit remains unchanged. | Test |
| FR-385-AC-11 | An admitted nested object and array produce paired boundaries with exact child counts, property names in UTF-16 order, decoded escaped and literal scalars, and unmodified canonical number tokens. Top-level null, Booleans, strings and numbers are visited directly. Simultaneous walk entry cancellation and excess bytes or occurrences report cancellation. A deeply nested walk succeeds without a storage owner. The first excessive active occurrence, native frame capacity or allocation failure, cancellation during a walk, and a recipient stop halt the walk without publishing an owned result or retaining temporary storage. A checked copy up to eight bytes succeeds under exact byte and occurrence limits with a zero-byte storage budget and makes no cancellation poll. A larger copy refuses a byte-short owner budget, succeeds at exact fit, and releases its reservation on drop. A smaller value limit or an allocator failure returns its typed cause. | Test |

## Dependencies

- FSL `ix://agent-ix/filament-spec-language/FR-056` "Native Bytes, JsonObject and Duration" defines the canonical payloads and the closed caller wire forms and maps the two constructor causes to `invalid_runtime_input`/`invalid-value`; QSpec `ix://agent-ix/filament-specification/FR-149` owns their typed equality and key relation, and QSpec `ix://agent-ix/filament-specification/FR-322` resolves the member types.
- The spellings `BytesNoncanonical` and `JsonObjectNoncanonical` are this kernel's names for the two payload classes that FR-056 leaves to IR-704's Rust variant spellings; IR-704 owns the final variant spellings.
- FR-370 states the UUID and Timestamp natives this requirement parallels.
