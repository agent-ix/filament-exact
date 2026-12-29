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

When a caller needs a separate owned copy of an admitted structural `EffectiveId` or `NodeKey`, the exact kernel SHALL expose a fallible copy. The caller remains responsible for admitting the identity and for its enclosing registry's publication.

## Inputs

- A borrowed `EffectiveId` containing a flat root-first chain of `OriginalDeclarationKey` values, each with owned package and node UTF-8 strings; or a borrowed `NodeKey` containing a flat path and owned text.
- The caller's existing value bounds and storage owner when using bounded construction.

## Outputs

- A separately owned, structurally equal identity on success.
- The public `EffectiveId::checked_copy` copies under the caller's existing value bounds and storage owner and returns typed physical allocation or capacity stops. Its internal checked traversal preserves those causes. The no-policy `EffectiveId::try_clone` and `NodeKey::try_clone` remain crate-internal fallible copies; `NodeKey::try_clone` retains its existing `InvalidNodeKey::Allocation { requested }` mapping for native refusal and impossible capacity. No partial identity is returned. `requested` is the minimum additional payload-byte amount, or `usize::MAX` when that amount cannot be represented.

## Behavior

1. **Structural declaration copy.** `EffectiveId::checked_copy(&self, bounds, storage)` SHALL copy the flat chain and each key's package and node strings through fallible, caller-bounded allocation. Its crate-internal no-policy copy path SHALL also report native allocation and capacity failures without panicking.
   The resulting identity SHALL preserve root-first chain order, original UTF-8 bytes, equality, hash, and componentwise ordering against every other `EffectiveId`.
   The copy SHALL use bounded call-stack depth independent of owner depth.
   The existing `Clone` trait and construction signatures remain available.
2. **Checked sizing.** The fallible copy SHALL calculate allocation counts and layouts with checked arithmetic. An unrepresentable count, byte product or layout SHALL return `Capacity { requested }` without attempting an allocation. The retained no-policy `NodeKey::try_clone` remains governed by [FR-389-AC-12](./FR-389-carry-admitted-structural-identities.md), including its typed overflow result.
3. **Failure atomicity.** On allocator refusal or capacity failure, the copy SHALL return no identity and leave the source unchanged.
   The copy SHALL perform no reservation through `Clone`, `to_owned`, `collect`, an unreserved push, or equivalent infallible allocation.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-391-AC-1 | A root-only `EffectiveId` and a member identity with at least 10,000 owner links each copy successfully through the public `EffectiveId::checked_copy` path. The result is separately owned, equals and hashes like the source, retains its exact root-first package/node bytes and compares identically against identities differing at the root, a middle owner, or the leaf. Copy and destruction use bounded call-stack depth independent of owner depth. | Test |
| FR-391-AC-2 | An injected native allocation refusal through public `EffectiveId::checked_copy` returns `Allocation { requested }`, no partial copy and an unchanged source. The copy returns an equal identity on success, and allocation failure remains distinct from count or layout incapacity. | Test |
| FR-391-AC-3 | The checked-count calculation used by production chain reservation is exercised with synthetic counts at the exact representable multiplication boundary and one above it, without allocating a near-`usize::MAX` vector. The boundary returns the exact product; overflow returns `Capacity { requested: usize::MAX }` before allocation. A representable count with an unrepresentable layout returns `Capacity`, not `Allocation`. The no-policy `NodeKey::try_clone` reports synthetic count or byte overflow as `InvalidNodeKey::Allocation { requested: usize::MAX }` under FR-389-AC-12. Source values remain unchanged. | Test |
| FR-391-AC-4 | A bounded `EffectiveId` consumer maps native allocator refusal to `Stop::Physical(Allocation { requested_bytes })` and overflow or layout incapacity to `Stop::Physical(Capacity { requested })`, preserving the byte amount without parsing text. The no-policy `NodeKey::try_clone` continues to map allocator refusal and capacity incapacity to `InvalidNodeKey::Allocation { requested }` under FR-389-AC-12. Copy and destruction use bounded call-stack depth independent of owner depth. | Test |
| FR-391-AC-5 | ⛔ RETIRED (QSL-5105). Structural copies do not expose per-allocation policy callbacks. Fallible allocation and checked capacity behavior remain covered by FR-391-AC-2/3 and FR-389. | Withdrawn |

## Dependencies

- [FR-389](./FR-389-carry-admitted-structural-identities.md) defines the structural components, order and existing `NodeKey` copy semantics. This requirement adds checked, fallible `EffectiveId` copying.
- QSV FR-108 and FR-115 own type-environment admission and sealing, including the typed storage carrier and atomic registry publication. The exact kernel does not publish an environment.
