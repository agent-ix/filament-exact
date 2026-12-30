---
id: FR-391
title: "Fallible structural identity copy and checked sizing"
type: FR
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-389
    type: references
---
# FR-391: Fallible structural identity copy and checked sizing

## Description

When a caller needs a separate owned copy of an admitted structural `EffectiveId` or `NodeKey`, the exact kernel SHALL provide fallible copying. The caller remains responsible for admitting the identity and enclosing registry publication.

## Inputs

- A borrowed `EffectiveId` with its flat owner chain, or a borrowed `NodeKey` with its flat path and owned text.

## Outputs

- A separately owned, structurally equal identity on success.
- A typed allocation or capacity error with no partial identity. No policy callback is exposed; `NodeKey::try_clone` retains its existing local error mapping.

## Behavior

1. **Structural copy.** `EffectiveId::checked_copy` SHALL copy its flat chain and package/node strings with fallible allocation. Copies preserve root-first order, bytes, equality, hashing and componentwise ordering and use bounded stack depth.
2. **Checked sizing.** The fallible copy SHALL calculate allocation counts and layouts with checked arithmetic. An unrepresentable count, byte product or layout SHALL return `Capacity { requested }` without attempting an allocation. The retained no-policy `NodeKey::try_clone` remains governed by [FR-389-AC-12](./FR-389-carry-admitted-structural-identities.md), including its typed overflow result.
3. **Failure atomicity.** On allocator refusal or capacity failure, the copy SHALL return no identity and leave the source unchanged.
   The copy SHALL perform no reservation through `Clone`, `to_owned`, `collect`, an unreserved push, or equivalent infallible allocation.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-391-AC-1 | Root-only and deep `EffectiveId` values copy successfully through `checked_copy`; results preserve identity, hash, ordering and root-first bytes with bounded stack depth. | Test |
| FR-391-AC-2 | Native allocation refusal returns typed `Allocation { requested }`, no partial copy and an unchanged source. Allocation failure remains distinct from count or layout incapacity. | Test |
| FR-391-AC-3 | The checked-count calculation used by production chain reservation is exercised with synthetic counts at the exact representable multiplication boundary and one above it, without allocating a near-`usize::MAX` vector. The boundary returns the exact product; overflow returns `Capacity { requested: usize::MAX }` before allocation. A representable count with an unrepresentable layout returns `Capacity`, not `Allocation`. The no-policy `NodeKey::try_clone` reports synthetic count or byte overflow as `InvalidNodeKey::Allocation { requested: usize::MAX }` under FR-389-AC-12. Source values remain unchanged. | Test |
| FR-391-AC-4 | The bounded `EffectiveId` consumer maps allocation refusal to `Stop::Physical(Allocation { requested_bytes })` and capacity failure to `Stop::Physical(Capacity { requested })`. Private `NodeKey::try_clone` retains FR-389-AC-12's mapping. | Test |
| FR-391-AC-5 | ⛔ RETIRED (QSL-5105). Structural copies do not expose per-allocation policy callbacks. Fallible allocation and checked capacity behavior remain covered by FR-391-AC-2/3 and FR-389. | Withdrawn |

## Dependencies

- [FR-389](./FR-389-carry-admitted-structural-identities.md) defines the structural components, order and existing `NodeKey` copy semantics. This requirement adds checked, fallible `EffectiveId` copying.
- QSV FR-108 and FR-115 own type-environment admission and sealing, including the typed storage carrier and atomic registry publication. The exact kernel does not publish an environment.
