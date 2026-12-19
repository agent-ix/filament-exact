---
id: TC-941
title: "Checked typed collection prestate and poststate readback"
type: TC
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-392
    type: verifies
---
# TC-941: Checked typed collection prestate and poststate readback

## Description

Verify the surviving criteria of [FR-392](../functional/FR-392-typed-collection-state-boundary.md) under the bounded-execution contract.

## Test Procedure

- FR-392-AC-1. From outside the crate, a caller builds `Sequence<Integer>[1,3]` from `[2,2,1]` with the checked path and reads the same three elements in the same order; `OrderedSet<Integer>[1,3]` from `[2,2,1]` reads `[2,1]`. The values retain their exact kind, element type and bound.
- FR-392-AC-2. For reachable counts 1, 2, 3, 4 and 5 under the inclusive bound `[2,4]`, checked prestate construction counts occurrences for `Sequence` and retained members for `OrderedSet`; counts 1 and 5 refuse below and above respectively, 2 and 4 are admitted, and no partial collection escapes. `[0,0]` admits empty and refuses one above. An absent bound and `[0,u64::MAX]` admit tested counts but remain different types.
- FR-392-AC-3. Typed prestate with a member outside the exact declared element type returns Stop::Semantic(Construction(TypeMismatch)) at Element(index). Schema-authority refusal preserves its component and typed cause. Source storage and cancellation are checked before authority runs; stopped operations publish no collection.
- FR-392-AC-4. With a caller-authenticated schema-aware admission authority, the public poststate inspector yields a borrowed view of an exactly typed sequence or ordered set, exposing the declared type and elements without changing stored order or allocating a replacement collection; a wrong kind, element type, bound, or noncollection value is refused at the whole value.
- FR-392-AC-5. Public `from_admitted` values with a wrong element, out-of-bound count, or duplicate ordered-set member are refused by poststate inspection at the offending element or bound, without silent normalization. A matching outer `Composite(P)` element whose nested required slot is forged or missing is rejected by the caller-authenticated schema authority at that element even though `ValueType::admits` is true; without that authority, inspection returns typed missing-admission-authority refusal and no view. A conforming descendant-declared `Composite(C)` stored under exact element type `Composite(P)` is refused at that element by the exact type test even if the authority would admit its conformance; only FR-378's separately trusted path may hold it.
- FR-392-AC-6. Typed inspection preserves a sequence's stored duplicates and order. An admitted OrderedSet retains its order and is checked for unique members. The bounded builder groups distinct members before cardinality checks. A stopped inspection returns no view.

## Expected Results

The independent semantic controls in the procedure return the specified exact decisions, values or refusals. Where a case exercises size or storage admission, an admitted exact fit completes and the corresponding denied case returns its applicable typed stop, with no partial completed value and temporary reservations released.

## Status

Current evidence is identified by the executable trace bindings for the criteria above. The former cumulative accounting and notification assertions are retired.
