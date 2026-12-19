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

> **Bounded execution revision:** FR-359, FR-418 and FR-421 supersede ordered accounting and cumulative-limit obligations in this document. Assertions or procedures that require work pricing, charge events or counts, predicted workspace as a semantic value-limit, or cancellation encoded as an accounting denial are retired. The remaining semantic, storage and type obligations remain active under the new typed-stop and admission contracts.

## Description

When a consumer prepares or admits a `TextPayload` under a memory budget, the
exact kernel SHALL expose paths that ask the caller's existing
[`Reservation`](./FR-396-reservation-charged-integer-entries.md) before each
private String buffer grows. The scalar `Meter` still decides text input,
normalization, length and result charges; storage admission is a separate typed
result. A consumer can therefore preserve its own cancellation or denial cause
without replacing the text kernel's scalar outcome.

Native literal construction additionally SHALL expose a typed-str entry using
the original caller's mechanical funding policy, without a scalar Meter. This
entry constructs a native value; it does not execute a scalar text operation.
The Meter obligations above continue to apply to the existing Meter-taking
admission entries.

## Inputs

- UTF-8 bytes for `TextPayload::from_utf8_reserved`, or an owned
  `TextPayload`, a `TextType`, a `Meter` and a mutable `Reservation` for
  `admit_text_reserved`.
- A borrowed Rust `str`, `TextType` and original generic mechanical funding
  callback for native literal construction.

## Outputs

- `TextPayload::from_utf8_reserved(bytes, reservation)` returns a payload or
  `TextPayloadError::{InvalidUtf8, Reservation}`.
- `admit_text_reserved(payload, text_type, meter, reservation)` returns
  `Result<Outcome<Text>, TextReservationError>`. Scalar meter outcomes remain
  `Outcome::{Completed, Incomplete, Refused, Fault}`; storage denial and actual
  allocation failure remain distinct `TextReservationError` variants.
- Native literal construction returns `Result<Outcome<Text>,
  ValueFundingError<E>>`, retaining semantic length refusal separately from
  the original policy `E`, native capacity failure and allocation failure.

## Behavior

1. UTF-8 validity is checked before requesting storage. For valid bytes, the
   reserved payload constructor requests the full new String capacity before
   copying. An empty input makes no reservation request.
2. Reserved admission consumes its payload. It moves the original payload and
   its `Runtime` or `SourceLiteral` provenance into the result; it does not
   clone either. For `binary-utf8` and `unicode-scalars`, retained text is a
   view of that payload and no second retained buffer is allocated. For a
   normalizing profile, each growth of the retained String is preceded by one
   reservation for its full required capacity and then a fallible exact
   reservation. No normalization output is appended before both the scalar
   meter charge and storage reservation admit it.
3. The reserved path preserves the existing scalar meter charge order and
   refusal values exactly. A scalar meter denial returns its original
   `Outcome`; a storage denial returns `TextReservationError::Denied` and no
   `Text`; allocator refusal returns `Allocation { requested }` and no `Text`.
   No later storage request occurs after any denial.
4. Existing unreserved constructors and admission retain their public behavior.
   They perform the same decisions and meter charges as the reserved path when
   the reservation admits every request.
5. Native literal construction from a borrowed Rust `str` and `TextType` SHALL
   share the existing payload-copy, profile interpretation, normalization,
   length-domain and retention owners. It SHALL preserve Runtime provenance,
   declared type, payload, retained scalar sequence and semantic refusal of
   ordinary payload construction followed by all-permitting scalar admission.
   It SHALL NOT create a Meter, scalar allowance or diagnostic custody bridge.
   The original callback SHALL fund input visits, copies, normalization work
   and workspace, length checks and temporary/output storage before action,
   using FR-418's typed policy/capacity/allocation envelope. Existing
   Meter-taking entries SHALL retain their charge order and outcomes.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-417-AC-1 | `from_utf8_reserved` rejects invalid UTF-8 before requesting storage; valid UTF-8 requests the full copied byte capacity once (zero times for empty input), preserves the exact scalar sequence, and distinguishes reservation denial from allocator refusal. | Test (TC-965) |
| FR-417-AC-2 | For each text profile, `admit_text_reserved` returns the same type, payload, provenance, retained sequence and scalar meter outcomes as `admit_text` under an all-admitting reservation. Non-normalizing profiles retain the payload without a second buffer; normalized output is admitted before every buffer growth. | Test (TC-965) |
| FR-417-AC-3 | Denying each actual storage request in turn returns the typed reservation denial with no `Text` and no later request. Scalar meter denial, length refusal, `Text`/`SourceLiteral` provenance and the original consumed meter prefix remain unchanged. | Test (TC-965) |
| FR-417-AC-4 | For every growth request observed on normalized output, the reservation receives the full required String capacity before allocation; an exact cumulative provision succeeds and a one-byte-short provision denies at the corresponding request. | Test (TC-965) |
| FR-417-AC-5 | All-permit native literal construction preserves ordinary construction's Runtime provenance, type, payload, retained sequence and length refusal for binary-utf8, unicode-scalars, NFC, NFD, NFKC and NFKD, including empty, non-ASCII, supplementary, combining and compatibility inputs and exact/outside length bounds. It neither creates a Meter nor imposes a fixed native text capacity or Stream-Safe restriction. Existing Meter-taking entry charge/outcome vectors remain unchanged. | Test |
| FR-417-AC-6 | Native literal construction funds each reached input/normalization/copy/check/storage action through the original callback. Per-event denial preserves the exact policy error and consumed prefix with no later action or Text; entry/final cancellation uses that same callback. Initialization requests classify normalization workspace as temporary and retained payload/output bytes as kept; physical allocation permission remains a separate request. Payload alias retention emits no second owned-buffer charge, while separately owned normalized retention funds its actual initialization and allocation. | Test |

## Status

Planned (QSL-3989).

## Dependencies

- [FR-399](./FR-399-non-metered-text-constructor-from-admitted-parts.md)
  defines the already-admitted, no-meter constructor and its provenance.
- [FR-400](./FR-400-text-payload-byte-bound-per-profile.md) defines payload
  byte bounds and normalization expansion.
- [FR-396](./FR-396-reservation-charged-integer-entries.md) owns the shared
  reservation interface and typed storage-denial distinction.
