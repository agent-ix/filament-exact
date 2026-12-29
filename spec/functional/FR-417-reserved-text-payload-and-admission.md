---
id: FR-417
title: "Text payload and bounded admission"
type: FR
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-399
    type: references
  - target: ix://agent-ix/filament-exact/FR-400
    type: references
---
# FR-417: Text payload and bounded admission

## Description

Construct and compare exact text in the declared profile using per-operand raw UTF-8 bytes and decoded scalar bounds, normalized scalar bounds, checked capacity and fallible allocation.

## Inputs

Borrowed source text or already-owned provenance-bearing text payload, the declared text type and immutable Bounds. Each source operand is checked independently.

## Outputs

An admitted Text or Boolean comparison, or a typed Stop preserving semantic bounds, cancellation, domain refusal and physical capacity or allocator failure.

## Behavior

1. Check decoded scalar count while decoding and honor observed cancellation.
2. Perform Unicode 17 normalization with checked capacity and fallible allocation. Preserve raw provenance and normalized retained text, and honor coarse cancellation during long normalization work.
3. Check normalized scalar size and declared profile length before publication. Text comparison checks profile compatibility and each operand's bounds.
4. On failure, release temporary allocations and publish no partial result. The former caller-policy event interface and the unbounded owner constructor are retired.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-417-AC-1 | `TextPayload::from_utf8` rejects invalid UTF-8, preserves the exact scalar sequence for valid input, and returns typed value-size, capacity or allocation refusals where applicable. | Test (TC-965) |
| FR-417-AC-2 | For each text profile, bounded admission preserves the declared type, source payload, provenance and retained sequence. Non-normalizing profiles retain the source payload without a second buffer. | Test (TC-965) |
| FR-417-AC-3 | Capacity or allocation refusal returns its typed cause with no Text. Semantic size and declared length stops preserve their causes and source provenance. | Test (TC-965) |
| FR-417-AC-4 | Normalized output growth uses checked capacity and fallible allocation; capacity and allocation failures produce no partial Text. | Test (TC-965) |
| FR-417-AC-5 | Native literal construction preserves Runtime provenance, type, payload, retained sequence and length refusal of the ordinary owner for all six profiles, including empty, non-ASCII, supplementary and combining/compatibility inputs. Both use applicable Bounds; normalization retains no fixed native-capacity restriction. | Test |
| FR-417-AC-6 | Native literal construction uses bounded cancellation through normalization, copying and checking. A stop produces no partial Text. | Test |

## Status

Planned (QSL-3989).

## Dependencies

- [FR-399](./FR-399-non-metered-text-constructor-from-admitted-parts.md)
  defines the already-admitted, no-meter constructor and its provenance.
- [FR-400](./FR-400-text-payload-byte-bound-per-profile.md) defines payload
  byte bounds and normalization expansion.
