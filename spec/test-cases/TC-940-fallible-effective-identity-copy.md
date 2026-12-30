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

Verify [FR-391](../functional/FR-391-fallible-effective-identity-copy.md) through `EffectiveId::checked_copy` and the retained no-policy `NodeKey::try_clone` path. Use caller-authored identities.

## Test Procedure

1. Build a root-only identity and a 10,000-link identity; copy with `EffectiveId::checked_copy`, compare chain components, equality, hash and order, then drop source and copy separately.
2. Exercise native allocation refusal through the crate test hook and verify typed allocation failure, no partial copy and unchanged source. No per-reservation policy callback is used.
3. Exercise checked count and layout boundary helpers with synthetic sizes and verify capacity failure before allocation. Verify the no-policy `NodeKey::try_clone` retains FR-389-AC-12's private mapping.

## Expected Results

1. Copies preserve identity semantics and use bounded stack depth.
2. Native allocation failure returns its exact typed amount and leaves the source unchanged.
3. Checked sizing distinguishes capacity failure from allocator refusal; no callback accounting is part of the contract.
