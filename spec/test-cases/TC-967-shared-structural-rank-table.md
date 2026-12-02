---
id: TC-967
title: "Shared structural rank table"
type: TC
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-389
    type: verifies
---
# TC-967: Shared structural rank table

## Description

Verify [FR-389-AC-16](../functional/FR-389-carry-admitted-structural-identities.md)
through the public rank table over `NodeKey`.

## Test Procedure

1. Generate a deterministic corpus of `NodeKey`s with several packages, text
   segments (including empty text and proper prefixes), ordinals, nested
   operands shared between keys and equal operands built independently. Build
   one rank table over the corpus. For every pair of keys, compare the order
   of their ranks with `NodeKey::cmp`, and check that the ranks are dense from
   zero.
2. With the comparison probe counter reset, build the table and rank probes,
   then assert that no `NodeKey` structural comparison was visited.
3. On a 512 KiB worker stack, build a table over an independently built
   10,000-level chain, a second equal chain built independently, and a key
   that shares the first chain's storage. Count the table's segment work and
   assert it is at most a constant times Σ (direct segments) over the
   pointer-distinct reachable nodes times ⌈log₂(n+1)⌉. Rank a key that shares
   a table node, and a derived key whose operand is a table node; assert the
   first allocates nothing and the second does work bounded by its own direct
   segments times ⌈log₂(n+1)⌉, independent of depth. Rank an independently
   built probe chain and assert its equal rank.
4. Record the policy requests of an accepted build. For each request in turn,
   refuse it with a distinct caller error, and separately fail its native
   reservation. Assert the caller's error is returned unchanged, the native
   failure returns `Allocation { requested }` with the recorded amount, no
   table is returned, and every input key keeps its value and hash. Assert a
   byte count that cannot be represented returns
   `Capacity { requested: usize::MAX }`.

## Expected Results

1. Ranks are dense and agree with `NodeKey::cmp` for every pair, with equal
   ranks exactly for `Equal` keys.
2. The comparison probe counts zero visits.
3. The deep build completes on the small stack within the stated work bound;
   a shared member is ranked without allocating, a derived probe's work does
   not depend on its operand's depth, and the independent chain gets the same
   rank as its equal member.
4. Each refusal or native failure returns its typed result with the recorded
   amount and no table, leaving the inputs unchanged.
