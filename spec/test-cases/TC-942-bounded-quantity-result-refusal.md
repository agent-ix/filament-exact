---
id: TC-942
title: "Bounded quantity result retains its typed target on refusal"
type: TC
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-395
    type: verifies
---
# TC-942: Bounded quantity result retains its typed target on refusal

## Description

Verify the surviving criteria of [FR-395](../functional/FR-395-bounded-quantity-result-refusal.md) under the bounded-execution contract.

## Test Procedure

- FR-395-AC-1. For a target `Quantity<U>[-1/1, 1/1]`, exact results at `-1/1` and `1/1` complete in `U`; results of `2/1` and `-2/1` refuse with no value.
- FR-395-AC-2. The refusals from `2/1` and `-2/1` carry `U`, `-1/1` and `1/1` as typed values, returns `rational_out_of_domain`/`outside-domain`, and contains no converted magnitude.
- FR-395-AC-4. For a reversed target `Quantity<U>[5/1, 3/1]`, construction retains `U`, `5/1`, and `3/1`, and results `2/1`, `4/1`, and `6/1` each refuse with that same target.
- FR-395-AC-5. When an applicable operand bound or bounded comparison workspace refuses, result admission returns its typed Stop before the denied step.
- FR-395-AC-3. The old `RationalOutOfDomain` variant still carries its `RationalDomain` and returns `rational_out_of_domain`/`outside-domain`.

## Expected Results

The independent semantic controls in the procedure return the specified exact decisions, values or refusals. Where a case exercises size or storage admission, an admitted exact fit completes and the corresponding denied case returns its applicable typed stop, with no partial completed value and temporary reservations released.

## Status

Current evidence is identified by the executable trace bindings for the criteria above. The former cumulative accounting and notification assertions are retired.
