---
id: TC-955
title: "The native enum carrier matches the owner's compare_enum and verifies"
type: TC
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-407
    type: verifies
---
# TC-955: The native enum carrier matches the owner's compare_enum and verifies

> Bounded-execution proof evidence. The prior second-read and result-unit denial harnesses are retired. Their replacement checks the one-operand occurrence bound. The current kernel version requires new measurements before using historical proof timings or VERIFIED records.

## Description

Verify the surviving criteria of [FR-407](../functional/FR-407-kani-tractable-native-enum-carrier.md) under the bounded-execution contract.

## Test Procedure

- FR-407-AC-1. `NativeEnum` is `Copy`, has no drop glue, holds no `NodeKey`, `VariantId`, `Arc`, `String`, `Box` or `Vec`, and has no public field; construction, comparison and the round-trip conversion perform zero allocations under a counting allocator.
- FR-407-AC-2. `from_index` refuses `index == member_count`, `index == member_count + 1`, `u32::MAX` against a smaller count and any index with a count of zero, each with `IndexOutOfRange` and no carrier, takes no `Meter`, never clamps or wraps, and admits `0` and `member_count - 1`.
- FR-407-AC-3. `from_member` agrees with `from_index` for every member of an ordered and an unordered `EnumShape`, refuses a member whose rank differs from the shape's rank for its variant and a foreign variant with `MemberNotInShape`, and takes the count and ordered flag from the shape.
- FR-407-AC-4. For the six operators over every ordered pair of an `ordered enum` of three members, the Boolean equals the native operator over the indices; for an unordered enum `Equal` and `NotEqual` equal the same and the four orderings are refused.
- FR-407-AC-5. Distinct declaration tags or incompatible count or ordered flags return DistinctEnumDeclarations before UnorderedEnumOrdering. An ordering over a common unordered declaration returns UnorderedEnumOrdering.
- FR-407-AC-6. Under one admitted value occurrence, native enum comparison returns the independently specified Boolean relation. A zero occurrence bound returns ValueLimit.
- FR-407-AC-7. The differential of Behavior 10, in filament-semantic-value's `tests/` under its own QSV ticket, passes beside the owner's `compare_enum` (including the same-key, different-member-list case), and each Behavior 6 to 8 mutant of TC-955 fails it at step 5.
- FR-407-AC-9. PLANNED: the Kani harness of Behavior 9 returns an executed terminal VERIFIED verdict, its cover paths are reached and its mutant fails, with time, peak memory, tool version and harness id recorded in TC-955's evidence record. A FAILED verdict fails the criterion; a timeout, memory exhaustion or unreliable outcome is recorded as the measured row and claims no proof.

## Expected Results

The independent semantic controls in the procedure return the specified exact decisions, values or refusals. Where a case exercises size or storage admission, an admitted exact fit completes and the corresponding denied case returns its applicable typed stop, with no partial completed value and temporary reservations released.

## Status

Current evidence is identified by the executable trace bindings for the criteria above. The former cumulative accounting and notification assertions are retired.
