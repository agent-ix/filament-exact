---
id: FR-413
title: "Node key text and JSON wire form"
type: FR
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-389
    type: references
  - target: ix://agent-ix/filament-spec-language/FR-531
    type: references
  - target: ix://agent-ix/filament-spec-language/FR-070
    type: references
---
# FR-413: Node key text and JSON wire form

> **Bounded execution revision:** FR-359, FR-418 and FR-421 supersede ordered accounting and cumulative-limit obligations in this document. Assertions or procedures that require work pricing, charge events or counts, predicted workspace as a semantic value-limit, or cancellation encoded as an accounting denial are retired. The remaining semantic, storage and type obligations remain active under the new typed-stop and admission contracts.

## Description

The `filament-exact` kernel SHALL provide the module `filament_exact::node_wire`, behind the optional cargo feature `json`, which converts a structural `NodeKey` to and from its JSON object form `{"package": string, "path": [string | node-identity object, ...], "ordinal": u64}` and to and from the compact JSON text of that object. The module is the one shared codec for the form, and it is `no_std` plus `alloc`. Every conversion walks nested path segments with an explicit stack and reserves its own storage fallibly, so nesting depth is bounded only by memory and no input makes it recurse or abort on allocation failure.

The wire form is the form the language specification already defines (filament-spec-language FR-531 for the shape of an original producer key, and FR-070-AC-12 for its compact spelling). This requirement relocates that form to the kernel, which owns `NodeKey`, so that every consumer shares one codec. It changes no spelling, member order, refusal or bound. The language requirement stays normative for where the form appears in a language artifact and for the nesting limit a language reader applies; this requirement is normative for the codec.

## Use case

A package writer holds a `NodeKey` and needs its text for a `record_key` member, and a reader holds that text and needs the key back. Both call this module instead of each writing a tokenizer, so the writer's bytes and the reader's refusals are the same wherever the key travels. A reader fed untrusted text under immutable bounds and a live storage owner calls the bounded reader and learns whether a refusal was malformed text, an inadmissible identity, a native allocation failure or a typed workspace, cancellation or value-limit stop.

## Inputs

- A borrowed NodeKey to write as compact canonical text.
- Borrowed JSON text or a caller-owned serde_json::Value to decode.
- Immutable Bounds and a live StorageBudget available to each public codec operation.

## Outputs

- `node_key_to_text(&NodeKey, &Bounds, &StorageBudget) -> Result<NodeWireText, Stop>`.
- `node_key_from_text(&str, &Bounds, &StorageBudget) -> Result<NodeKey, Stop>` and `node_key_from_json(&Value, &Bounds, &StorageBudget) -> Result<NodeKey, Stop>`.
- Crate-internal bare DOM encoder and iterative disposal fixtures used to verify the JSON shape and deep decoding. No public bare DOM output bypasses live ownership.

## Behavior

The public canonical text reader and writer take Bounds and a live StorageBudget. The reader accepts the closed JSON shape containing exactly package, path and ordinal, validates canonical integer spelling and structural identity shape, and preserves typed semantic wire failures, cancellation, value limits and physical failures. Path frames, decoded text and output buffers are admitted before growth. The returned key or canonical wire text retains its allocation owner. The borrowed JSON DOM reader uses the same bounded structural construction while the caller retains its input DOM. The bare DOM encoder and discard helper are crate-private semantic fixtures because the foreign map allocator and bare DOM result cannot carry the kernel's storage lease. The canonical text writer remains the public encoding operation. Nested path traversal and copy loops poll the original cancellation handle. Canonical compact output orders members ordinal, package, path without whitespace. It escapes quote and backslash, the five short control escapes and other C0 controls as lowercase Unicode escapes; it writes slash and non-ASCII scalars literally.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-413-AC-1 | The internal bare DOM fixture encoder `node_key_to_json` of the key with package `lib`, path `["a"]` and ordinal 2 is the object `{"package":"lib","path":["a"],"ordinal":2}` and carries no other member; a key with a nested node segment is written as a nested object inside the path, in path order. | Test (TC-961) |
| FR-413-AC-2 | `node_key_to_text` of a key nested three levels equals `serde_json::to_string` of its JSON object, writes `ordinal`, `package`, `path` in that order at every level with no whitespace, and writes `"`, `\`, the five short control escapes, a `\u00xx` control and a literal `/` and non-ASCII scalar as stated in Behavior. | Test (TC-961) |
| FR-413-AC-3 | A nested key (a node segment among text segments, including an empty text segment) round trips through the internal bare DOM encoder and public bounded `node_key_from_json`, and a key nested 200 levels and one nested 2,000 levels round trip through `node_key_to_text` and `node_key_from_text`, each equal to the original. | Test (TC-961) |
| FR-413-AC-4 | A key nested 10,000 levels round trips through the internal DOM form and bounded borrowed-DOM decoder with no stack growth. The internal fixture-only `discard_node_json` releases the DOM iteratively. | Test (TC-961) |
| FR-413-AC-5 | `node_key_from_json` refuses `"x"`, a missing `ordinal` and an extra member as `Shape`; a numeric `package` as `Package`; a string `path` and a numeric path element as `Path`; ordinal `-1` as `Ordinal`. | Test (TC-961) |
| FR-413-AC-6 | `node_key_from_json` of an empty `package` is `Key(InvalidNodeKey::EmptyPackage)` and of an empty `path` is `Key(InvalidNodeKey::EmptyPath)`, with no key. | Test (TC-961) |
| FR-413-AC-7 | `node_key_from_text` refuses the empty text, `{}`, a text without `path`, an extra member, an `ordinal` written `01`, a numeric path element, content after the object and a repeated `ordinal` member, each with an error and no key; it accepts the members in the order `path`, `package`, `ordinal` with whitespace around the object and its tokens. | Test (TC-961) |
| FR-413-AC-8 | `node_key_from_text` reads the escapes `k`, the surrogate pair `😀`, and `\" \\ \b \f \n \r \t \/` to the same key `node_key_from_json` returns for the same document, and refuses a lone `\ud800`, an unknown escape and a raw control character in a string as an error with no key. | Test (TC-961) |
| FR-413-AC-9 | At a fitting live workspace cap, the bounded reader returns the same structural key. A cap one byte below the required live peak returns a workspace stop with no key and releases temporary storage. | Test (TC-961) |
| FR-413-AC-10 | A cancelled bounded wire parser returns a Cancelled stop preserving the original cause and releases temporary storage. | Test (TC-961) |
| FR-413-AC-11 | A live workspace denial during bounded wire parsing returns the typed physical stop with no key or partial retained allocation. | Test (TC-961) |
| FR-413-AC-12 | Public wire output, decoded strings and frame/path buffers own live leases before allocation or growth. Capacity, allocation and workspace denials are typed and return no partial result. Bare DOM fixture helpers are crate-private. | Inspection (TC-961) |

## Status

Specified, not yet implemented on main. The code and its tests move from `fsl-foundation::node_wire`, which then re-exports or calls this module.

## Dependencies

- [FR-389](./FR-389-carry-admitted-structural-identities.md) owns `NodeKey`, `InvalidNodeKey`, bounded `NodeKey::construct` and `MAX_NODE_ORDINAL`; this requirement adds only the wire form.
- filament-spec-language `ix://agent-ix/filament-spec-language/FR-531` specifies the `record_key` shape this codec reads and writes and the nesting limit a language reader applies; `ix://agent-ix/filament-spec-language/FR-070` specifies the compact spelling in FR-070-AC-12. Those requirements stay normative for the language and point here for the codec.
- The falsifying controls are [TC-961](../test-cases/TC-961-node-key-text-and-json-wire-form.md).
