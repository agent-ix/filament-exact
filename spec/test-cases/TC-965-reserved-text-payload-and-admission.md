---
id: TC-965
title: "Reserved text payload construction and admission"
type: TC
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-417
    type: verifies
---
# TC-965: Reserved text payload construction and admission

## Description

Verify the surviving criteria of [FR-417](../functional/FR-417-reserved-text-payload-and-admission.md) under the bounded-execution contract.

## Test Procedure

- FR-417-AC-1. `from_utf8_reserved` rejects invalid UTF-8 before requesting storage; valid UTF-8 requests the full copied byte capacity once (zero times for empty input), preserves the exact scalar sequence, and distinguishes reservation denial from allocator refusal.
- FR-417-AC-2. For each text profile, admit_text_reserved and admit_text agree on type, payload, provenance, retained sequence and typed bounded outcome under all-admitting external storage policy. Non-normalizing profiles retain the source payload without a second buffer; normalized growth is admitted before allocation.
- FR-417-AC-3. Denying a storage request returns its typed reservation denial with no Text and no later request. Semantic size and declared length stops preserve their causes and source provenance.
- FR-417-AC-4. For every growth request observed on normalized output, the reservation receives the full required String capacity before allocation; an exact cumulative provision succeeds and a one-byte-short provision denies at the corresponding request.
- FR-417-AC-5. Native literal construction preserves Runtime provenance, type, payload, retained sequence and length refusal of the ordinary owner for all six profiles, including empty, non-ASCII, supplementary and combining/compatibility inputs. Both use applicable Bounds; normalization retains no fixed native-capacity restriction.
- FR-417-AC-6. Native literal construction uses original external storage policy and bounded cancellation through normalization, copying and checking. Each denied request stops before allocation without a partial Text. Initialization notifications distinguish temporary work and retained storage from physical requests.

## Expected Results

The independent semantic controls in the procedure return the specified exact decisions, values or refusals. Where a case exercises size or storage admission, an admitted exact fit completes and the corresponding denied case returns its applicable typed stop, with no partial completed value and temporary reservations released.

## Status

Current evidence is identified by the executable trace bindings for the criteria above. The former cumulative accounting and notification assertions are retired.
