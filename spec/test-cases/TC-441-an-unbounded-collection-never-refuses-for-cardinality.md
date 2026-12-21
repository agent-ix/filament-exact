---
id: TC-441
title: "An unbounded collection never refuses for cardinality and stops only on the caller's meter"
type: TC
relationships:
  - target: ix://agent-ix/filament-exact/FR-097
    type: verifies
---
# TC-441: An unbounded collection never refuses for cardinality and stops only on the caller's meter

## Description

Verify the surviving criteria of [FR-097](../functional/FR-097-unbounded-collection-in-the-kernel.md) under the bounded-execution contract.

## Test Procedure

- FR-097-AC-7. An unbounded collection type admits any cardinality under sufficient semantic and storage limits, without a cardinality refusal. A bounded execution failure preserves its typed Stop. K<T> and K<T>[0,u64::MAX] remain distinct types.
- FR-097-AC-8. A caller outside the crate can call `CardinalityBound::violation(count)` and receive the existing `Option<BoundViolation>` type. For `[2, 4]`, counts 1, 2, 3, 4 and 5 return below-minimum, none, none, none and above-maximum respectively; singleton `[2, 2]` admits only 2. `[0, u64::MAX]` reports no violation at either extreme, `[0, 0]` rejects 1 above, and `[u64::MAX, u64::MAX]` rejects `u64::MAX - 1` below. The query is pure and unmetered; for `[2, 4]`, collection admission agrees with its decisions at counts 1 through 5.

## Expected Results

The independent semantic controls in the procedure return the specified exact decisions, values or refusals. Where a case exercises size or storage admission, an admitted exact fit completes and the corresponding denied case returns its applicable typed stop, with no partial completed value and temporary reservations released.

## Status

Current evidence is identified by the executable trace bindings for the criteria above. The former cumulative accounting and notification assertions are retired.
