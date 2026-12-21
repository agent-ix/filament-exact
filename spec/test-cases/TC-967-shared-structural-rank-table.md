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

Verify [FR-389-AC-16, FR-389-AC-17 and FR-389-AC-18](../functional/FR-389-carry-admitted-structural-identities.md)
through the public rank table over `NodeKey` and an external node type.

The work counter adds one unit per tree level visited, per compare call,
per segment pair compared, per byte of the shorter string in each package or
text comparison, per traversal visit and per relabelled order entry. The
bound's weight for a node is 1 + its direct segments + its package and text
bytes.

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
   that shares the first chain's storage. Assert the counted work is at most a
   constant times the summed node weight times ⌈log₂(a+1)⌉. Rank a key that
   shares a table node and a derived key whose operand is a table node; assert
   the first allocates nothing and the second does work bounded by its own
   weight times ⌈log₂(a+1)⌉, independent of depth. Rank an independently
   built probe chain and assert its equal rank.
4. Build tables over 4,096 flat keys given in sorted, reverse-sorted and
   alternating (smallest, largest, next smallest, ...) order; assert the same
   work bound for each.
5. In the internal allocation fault-injection fixture, record the kind and byte amount of each request of an accepted
   build, with and without an up-front node count. For each request in turn,
   refuse it with a distinct caller error, and separately fail its native
   reservation. Assert the caller's error is returned unchanged, the native
   failure returns `Allocation { requested }` with the recorded amount, no
   table is returned, and every input key keeps its value and hash. Assert a
   byte count that cannot be represented returns
   `Capacity { requested: usize::MAX }`. Repeat the refusal table for a probe.
6. Build bounded tables, each with an up-front count of its pointer-distinct nodes,
   over 4,096 pointer-distinct nodes (3,072 flat keys and a 1,024-node chain),
   over a key that repeats one nested node in 100 segments, and over a
   diamond (two parents sharing one operand under one top). Measure the live maximum at cancellation checkpoints and assert that the two retained blocks total 64 bytes per pointer-distinct node on a 64-bit target, and that peak worklist storage totals at most
   max(4, 3 × (inputs + Σ (1 + nested segments))) entries, accounting for overlap during growth. For the first
   corpus, where each node has at most one nested segment, also assert the
   total is at most 96 bytes per node, the per-node storage of contract-ir's
   `StructuralOrder` (a 16-byte pointer slot, a 72-byte entry and an 8-byte
   position). Its pointer-table, entry and worklist requests are what the
   three kinds map onto in order, and it also pushes every nested segment;
   its trailing position and stack requests stay with its caller. Check the
   2³² − 1 node limit at the index boundary, a refused oversize count before
   any request, and the full-size count's first request without allocating.
7. Build an owned table and rank members and probes
   by index; compare those indices with two branded views of tables built
   from equal keys. The compile-fail example on `NodeRanks` shows that
   comparing ranks of two views does not compile.

8. Build the bounded table at the measured live maximum and one byte below it. Probe an independent equal key and a missing key with a bounded owner. Inject cancellation after comparison begins and assert zero retained storage on failure.

9. In an integration test, implement `RankedNode` for an independent node type
   with multiple leaf kinds, numeric segments and nested child segments. Build
   from a root iterator, probe independently constructed equal and missing
   identities, and verify dense componentwise ordering. Check that table lease
   bytes remain live until drop, temporary probe storage releases on return,
   and a denied workspace reservation and the original cancellation cause in
   each operation leave no newly retained bytes.

## Expected Results

1. Ranks are dense and agree with `NodeKey::cmp` for every pair, with equal
   ranks exactly for `Equal` keys.
2. The comparison probe counts zero visits.
3. The deep build completes on the small stack within the stated work bound;
   a shared member is ranked without allocating, a derived probe's work does
   not depend on its operand's depth, and the independent chain gets the same
   rank as its equal member.
4. Every input order stays within the bound.
5. Requests carry their reservation kind in a fixed order; each refusal or
   native failure returns its typed result with the recorded amount and no
   table, leaving the inputs unchanged.
6. Each counted build stays within the live record and worklist bound, the one-segment corpus within 96 bytes per node, and the
   node limit is exactly 2³² − 1.
7. The stored table gives the same indices as the branded views; branded
   ranks of different views do not compare.

8. Exact live admission succeeds; a one-byte short owner returns WorkspaceLimit, a cancelled comparison returns Cancelled and both release temporary leases. Independent probes retain their correct ranks.
