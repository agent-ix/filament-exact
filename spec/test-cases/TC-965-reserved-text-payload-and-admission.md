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

> **Bounded execution revision:** FR-359, FR-418 and FR-421 supersede ordered accounting and cumulative-limit obligations in this document. Assertions or procedures that require work pricing, charge events or counts, predicted workspace as a semantic value-limit, or cancellation encoded as an accounting denial are retired. The remaining semantic, storage and type obligations remain active under the new typed-stop and admission contracts.

## Description

Verify FR-417-AC-1 through FR-417-AC-4 through the public `TextPayload` and
`admit_text_reserved` APIs using a recording `Reservation` that can deny a
selected request. Prepare all input bytes and scalar meter limits before each
measurement window.

## Test Procedure

1. Call `TextPayload::from_utf8_reserved` with invalid UTF-8 and an empty
   reservation; assert `InvalidUtf8` and no request. Repeat with the empty
   string (no request) and representative valid ASCII and multibyte strings
   (one request for the exact input byte capacity and the original scalar
   sequence).
2. For `binary-utf8`, `unicode-scalars`, and each normalizing profile, build a
   runtime payload and a `SourceLiteral` payload. Run `admit_text_reserved`
   with an all-admitting reservation and a generous scalar meter. Compare its
   result, payload, provenance, retained value, length, ordered charges and
   consumed counters with `admit_text` on the same input. Confirm the
   non-normalizing result retains the payload without a second retained
   buffer.
3. Use a normalizing input whose output grows beyond the initial String
   capacity. Record the requested full capacities in order and compare them
   with allocator-observed requests in the call window. Admit with the exact
   cumulative total, then retry with a provision one byte smaller than that
   total. The exact provision succeeds; the shorter provision denies the final
   growth request without allocating it or making a later request. Also deny
   each recorded request in turn and assert typed storage denial and no `Text`.
4. Deny `TextInputBytes`, `TextDecodeScalars`, `TextNormalizeInput`, one
   `TextNormalizeOutput`, and `TextResultRetain` in turn using scalar limits.
   Assert the same `Outcome` variant, refusal or incomplete record, charge
   sequence and consumed prefix as the existing `admit_text`; no storage
   request occurs after the scalar meter denial point.
5. Use a payload whose normalized retained sequence is outside its `TextType`
   bounds. Assert the same `TextLengthOutOfDomain` refusal and scalar meter
   prefix as `admit_text`, with no partial `Text`.

## Expected Results

- Every private payload or normalization String growth is preceded by the
  caller's exact storage admission; denied storage returns no partial value.
- `SourceLiteral` and runtime provenance survive the consuming admission
  unchanged.
- Scalar meter denials and text length refusals preserve their existing typed
  outcomes and charge schedules.
