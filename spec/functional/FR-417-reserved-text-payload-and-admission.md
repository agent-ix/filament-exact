---
id: FR-417
title: "Reserve text payload and admission storage before allocation"
type: FR
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-396
    type: references
  - target: ix://agent-ix/filament-exact/FR-399
    type: references
  - target: ix://agent-ix/filament-exact/FR-400
    type: references
---
# FR-417: Reserve text payload and admission storage before allocation

## Description

Construct and compare exact text in the declared profile using per-operand raw UTF-8 bytes and decoded scalar bounds, normalized scalar bounds, and an independent live storage budget.

## Inputs

Borrowed source text or already-owned provenance-bearing text payload, the declared text type, immutable Bounds and a StorageBudget. Each source operand is checked independently.

## Outputs

An admitted Text or Boolean comparison, or a typed Stop preserving semantic bounds, cancellation, domain refusal and physical storage or allocator failure.

## Behavior

1. Poll cancellation and admit raw UTF-8 bytes before copying input. Check decoded scalar count while decoding.
2. Perform Unicode 17 normalization under checked scratch storage, polling bounded traversal and sort loops. Preserve raw provenance and normalized retained text.
3. Check normalized scalar size and declared profile length before publication. Text comparison checks profile compatibility and each operand's bounds.
4. On failure, reclaim temporary leases and publish no partial result. The former caller-policy event interface and the unbounded owner constructor are retired.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-417-AC-1 | `from_utf8_reserved` rejects invalid UTF-8 before requesting storage; valid UTF-8 requests the full copied byte capacity once (zero times for empty input), preserves the exact scalar sequence, and distinguishes reservation denial from allocator refusal. | Test (TC-965) |
| FR-417-AC-2 | For each text profile, admit_text_reserved and admit_text agree on type, payload, provenance, retained sequence and typed bounded outcome under all-admitting external storage policy. Non-normalizing profiles retain the source payload without a second buffer; normalized growth is admitted before allocation. | Test (TC-965) |
| FR-417-AC-3 | Denying a storage request returns its typed reservation denial with no Text and no later request. Semantic size and declared length stops preserve their causes and source provenance. | Test (TC-965) |
| FR-417-AC-4 | For every growth request observed on normalized output, the reservation receives the full required String capacity before allocation; an exact cumulative provision succeeds and a one-byte-short provision denies at the corresponding request. | Test (TC-965) |
| FR-417-AC-5 | Native literal construction preserves Runtime provenance, type, payload, retained sequence and length refusal of the ordinary owner for all six profiles, including empty, non-ASCII, supplementary and combining/compatibility inputs. Both use applicable Bounds; normalization retains no fixed native-capacity restriction. | Test |
| FR-417-AC-6 | Native literal construction uses original external storage policy and bounded cancellation through normalization, copying and checking. Each denied request stops before allocation without a partial Text. Initialization notifications distinguish temporary work and retained storage from physical requests. | Test |

## Status

Planned (QSL-3989).

## Dependencies

- [FR-399](./FR-399-non-metered-text-constructor-from-admitted-parts.md)
  defines the already-admitted, no-meter constructor and its provenance.
- [FR-400](./FR-400-text-payload-byte-bound-per-profile.md) defines payload
  byte bounds and normalization expansion.
- [FR-396](./FR-396-reservation-charged-integer-entries.md) owns the shared
  reservation interface and typed storage-denial distinction.
