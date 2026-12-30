---
id: TC-965
title: "Text payload and bounded admission"
type: TC
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-417
    type: verifies
---
# TC-965: Text payload and bounded admission

## Description

Verify text semantics, size limits, provenance and bounded physical outcomes.
Do not assert exact growth request counts, capacities, cumulative accounting or
request order.

## Test Procedure

- Reject invalid UTF-8 and preserve valid scalar sequences.
- For each text profile, verify type, payload, provenance, retained sequence
  and typed bounded outcome. Check normalized growth against declared limits.
- Verify storage, capacity and allocator refusals return their typed causes
  without publishing partial Text.
- Check native literal provenance, type, payload, retained sequence and length
  refusal for empty, non-ASCII, supplementary and combining/compatibility
  inputs across all profiles.
- Check cancellation through normalization, copying and validation.

## Expected Results

Text results preserve their exact source and normalized values. Declared length
and normalized size refusals retain their causes. Physical refusal and
cancellation return no partial Text and release temporary ownership.
