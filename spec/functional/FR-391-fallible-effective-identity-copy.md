---
id: FR-391
title: "Fallible structural identity copy and checked sizing"
type: FR
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-389
    type: references
---
# FR-391: Fallible public checked copies and checked sizing

## Description

When a caller needs a separate owned copy of an admitted value or text payload, the exact kernel SHALL expose a fallible public checked-copy path. The caller remains responsible for admission and publication.

## Inputs

- A borrowed `Value` or `TextPayload` and the caller's existing value bounds and storage owner.

## Outputs

- A separately owned, structurally equal identity on success.
- `Value::checked_copy` and `TextPayload::from_utf8` apply caller value bounds, use checked sizing and fallible allocation, and return public typed `Stop::Physical(Allocation { requested_bytes })` failures without publishing a partial result. Private structural identity clone helpers retain their local error mappings.

## Behavior

1. **Checked copy.** Public checked-copy paths SHALL preserve the mathematical value and enforce current applicable value-size bounds. Text input validates UTF-8 before publication. Copies SHALL use bounded call-stack depth.
2. **Checked sizing.** The fallible copy SHALL calculate allocation counts and layouts with checked arithmetic. An unrepresentable count, byte product or layout SHALL return `Capacity { requested }` without attempting an allocation. The retained no-policy `NodeKey::try_clone` remains governed by [FR-389-AC-12](./FR-389-carry-admitted-structural-identities.md), including its typed overflow result.
3. **Failure atomicity.** On allocator refusal or capacity failure, the copy SHALL return no identity and leave the source unchanged.
   The copy SHALL perform no reservation through `Clone`, `to_owned`, `collect`, an unreserved push, or equivalent infallible allocation.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-391-AC-1 | Public `Value::checked_copy` preserves the source value and returns an independently owned copy; `TextPayload::from_utf8` preserves valid UTF-8 and rejects malformed bytes. Both use bounded stack depth. | Test |
| FR-391-AC-2 | Public copy allocation refusal returns `Stop::Physical(Allocation { requested_bytes })`, no partial copy and an unchanged source. Allocation failure remains distinct from count or layout incapacity. | Test |
| FR-391-AC-3 | The checked-count calculation used by production chain reservation is exercised with synthetic counts at the exact representable multiplication boundary and one above it, without allocating a near-`usize::MAX` vector. The boundary returns the exact product; overflow returns `Capacity { requested: usize::MAX }` before allocation. A representable count with an unrepresentable layout returns `Capacity`, not `Allocation`. The no-policy `NodeKey::try_clone` reports synthetic count or byte overflow as `InvalidNodeKey::Allocation { requested: usize::MAX }` under FR-389-AC-12. Source values remain unchanged. | Test |
| FR-391-AC-4 | Public callers observe typed physical allocation and capacity causes with preserved requested amounts. Private `NodeKey::try_clone` retains FR-389-AC-12's local mapping. | Test |
| FR-391-AC-5 | ⛔ RETIRED (QSL-5105). Structural copies do not expose per-allocation policy callbacks. Fallible allocation and checked capacity behavior remain covered by FR-391-AC-2/3 and FR-389. | Withdrawn |

## Dependencies

- [FR-389](./FR-389-carry-admitted-structural-identities.md) defines the structural components, order and existing `NodeKey` copy semantics. This requirement adds checked, fallible `EffectiveId` copying.
- QSV FR-108 and FR-115 own type-environment admission and sealing, including the typed storage carrier and atomic registry publication. The exact kernel does not publish an environment.
