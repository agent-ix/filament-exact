---
id: TC-940
title: "Fallible structural identity copy with checked sizing"
type: TC
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-391
    type: verifies
---
# TC-940: Fallible structural identity copy with checked sizing

## Description

Verify [FR-391](../functional/FR-391-fallible-effective-identity-copy.md) through the `EffectiveId` and `NodeKey` copy entry points. Use caller-authored identities; this test case stores no other repository's fixture.

## Test Procedure

1. Build a root-only identity and a 10,000-link member identity with independently authored root, middle, and leaf `OriginalDeclarationKey` values. Copy both through `try_clone`, compare every owner-chain component, equality, one hasher's hash, and ordering against identities changed at each of those positions. Drop the copy and source separately while monitoring stack depth.
2. Inject a native allocation refusal into a nontrivial `EffectiveId` copy. Check for a typed allocation failure, no partial copy and an unchanged source. Exercise successful no-policy copies for both identity types.
3. Invoke the same checked-count calculation used by production with synthetic chain lengths at `usize::MAX / size_of::<OriginalDeclarationKey>()` and one above it. Check the exact product at the representable boundary and `Capacity { requested: usize::MAX }` on product overflow. Exercise a representable product whose `Vec` layout is impossible (including the platform `isize::MAX` bound); verify `Capacity` before allocator invocation. Use `NodeKey` count/layout calculations to assert capacity on synthetic impossibility, then use its no-policy copy calculation to assert [FR-389-AC-12](../functional/FR-389-carry-admitted-structural-identities.md)'s `InvalidNodeKey::Allocation { requested: usize::MAX }` on count/byte overflow. Inspect the copy paths to confirm they use the checked calculations.
4. Compile a bounded `EffectiveId` consumer matching native allocation refusal and capacity failure through the public `Stop` result: verify allocation bytes and capacity `Needed` separately, without parsing text. Separately verify that no-policy `NodeKey::try_clone` preserves FR-389-AC-12 by mapping native refusal and capacity incapacity to `InvalidNodeKey::Allocation { requested }`.

## Expected Results

1. Both copies are independent and componentwise identical to their sources; equality, hashes and comparisons preserve [FR-389](../functional/FR-389-carry-admitted-structural-identities.md), and the deep case uses bounded call-stack depth.
2. An injected native allocation refusal returns `Allocation { requested }`, no partial copy and an unchanged source. Successful copies preserve identity values and ownership.
3. Checked-count helpers return the exact representable product and refuse synthetic overflow without an attempted allocation or impossible-size fixture. The no-policy `NodeKey::try_clone` keeps FR-389-AC-12's overflow-as-`InvalidNodeKey::Allocation { requested: usize::MAX }` contract.
4. The bounded `EffectiveId` result preserves its typed physical allocation/capacity distinction, while the no-policy `NodeKey` API retains its FR-389 allocation mapping; the copy paths contain no infallible allocation or depth-proportional recursion.
