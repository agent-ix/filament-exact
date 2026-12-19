---
id: FR-399
title: "Construct an owner Text from already-admitted parts without a Meter"
type: FR
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-404
    type: depends_on
  - target: ix://agent-ix/filament-exact/FR-367
    type: references
  - target: ix://agent-ix/filament-exact/FR-400
    type: references
  - target: ix://agent-ix/filament-exact/FR-401
    type: depends_on
  - target: ix://agent-ix/filament-contract-codegen/FR-052
    type: references
---
# FR-399: Construct an owner Text from already-admitted parts without a Meter

## Description

Bounded owner text admission is specified by FR-417. The earlier direct public constructor for already-admitted parts is retired. Retain the proof-path correspondence for fixed-capacity native text under FR-404.

## Behavior

The fixed-capacity proof path preserves the existing admitted representation, canonical normalization and profile-length decisions. Its host controls use bounded owner text admission or an independent semantic normalization reference. The generated proof obligations remain allocated to their owning requirements.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-399-AC-1 | ⛔ RETIRED (QSL-4936). The unbounded public owner constructor is removed; bounded text admission is FR-417. | Withdrawn |
| FR-399-AC-2 | ⛔ RETIRED (QSL-4936). The former unbounded constructor is removed. | Withdrawn |
| FR-399-AC-3 | ⛔ RETIRED (QSL-4936). The former unbounded constructor is removed. | Withdrawn |
| FR-399-AC-4 | ⛔ RETIRED (QSL-4936). The former unbounded constructor is removed. | Withdrawn |
| FR-399-AC-5 | ⛔ RETIRED (QSL-4936). The former unbounded constructor is removed. | Withdrawn |
| FR-399-AC-6 | The host-callable proof-path fixed-capacity constructor agrees with the independent host normalization and admission reference for every string and retained candidate in the CG FR-052-AC-2 enumeration and the FR-400 input-boundary family. Capacity overflow is read separately. | Test (TC-947) |
| FR-399-AC-7 | When the carrier of [FR-404](./FR-404-kani-tractable-native-text-carrier.md) exists, the proof-path counterpart of the constructor is checked by the methods of FR-401-AC-3 and FR-401-AC-4: zero allocations under a per-thread counting allocator over the AC-6 inputs of the profiles the proof path supports (the four normalizing profiles take the host-only path of FR-404 Behavior 10 and are not measured), and a comment-stripped source scan of its module for the banned constructs and the loop-header form of FR-401-AC-4. | Test (TC-947) |

## Status

AC-1 to AC-5 and the host constructor: Planned (IR-1499); no Rust, test or proof exists for them. AC-6 and AC-7 are owned by IR-1445 (planner ruling) and bound now that the carrier of [FR-404](./FR-404-kani-tractable-native-text-carrier.md) exists: `NativeText::from_admitted` is the proof-path counterpart, and the tests `proof_path_constructor_decides_like_the_owner_over_the_enumeration`, `proof_path_constructor_refuses_c_plus_one_and_allocates_nothing` and `proof_path_constructor_module_scans_clean` (TC-947, `src/semantic_tests/ir1445_native_text.rs`) bind them. Two deviations from the AC text, both recorded in TC-947: (1) the host `Text::from_admitted` that AC-6 names does not exist, so the host decision the counterpart is compared with is the owner's admission `admit_text`; (2) the zero-allocation check of AC-7 covers the supported profiles (`unicode-scalars`, `binary-utf8`) only, because the four normalizing profiles take the host-only `std` path of `normal_form.rs` (FR-404 Behavior 10), which the proof path does not support. The enumeration of AC-6 is every UTF-8 byte string of at most two bytes plus every string of at most three scalars over a four-scalar alphabet, per profile and for two type bounds, and the C - 1 and C boundary payloads; the longer strings of CG FR-052-AC-2 are not enumerated here.

## Dependencies

- [FR-367](./FR-367-text-profile-mismatch-before-charging.md) owns `compare_text` and the distinct-profile refusal this constructor leaves unchanged.
- [FR-400](./FR-400-text-payload-byte-bound-per-profile.md) states the payload-byte bound that decides whether a payload fits the carrier.
- [FR-401](./FR-401-loop-free-proof-path-text-normalization.md) is the proof-path normalization the counterpart uses.
- [FR-404](./FR-404-kani-tractable-native-text-carrier.md) (ticket IR-1445, Kani-tractable text carrier) owns the carrier, C and the memory evidence; IR-1500 and IR-1501 are the sibling prerequisites.
- [TC-947](../test-cases/TC-947-non-metered-text-constructor-from-admitted-parts.md) is the verification home.
