---
id: TC-931
title: "Request-proportional meter accounting and bounded integer-arithmetic proof"
type: TC
relationships:
  - target: ix://agent-ix/filament-exact/FR-359
    type: verifies
---
# TC-931: Request-proportional meter accounting and bounded integer-arithmetic proof

## Description

Verify the surviving criteria of [FR-359](../functional/FR-359-cumulative-meter-boundary.md) under the bounded-execution contract.

## Test Procedure

- FR-359-AC-1. For each of the eight limits the exact bound is admitted and the next amount returns a value-limit stop carrying the correct limit, bound and needed amount.
- FR-359-AC-2. Shared bounds and repeated admissions do not change a bound or consume a cumulative allowance.
- FR-359-AC-3. Admitted near-bound operands that subtract to a fitting result succeed; an over-bound operand fails even with a tiny result.
- FR-359-AC-4. Exact, lower-bound and unrepresentable sizes retain their distinction; the four stop categories and nested causes remain distinct through the operation boundary.
- FR-359-AC-5. Simultaneously decidable failures follow the operation's documented order.

## Expected Results

The independent semantic controls in the procedure return the specified exact decisions, values or refusals. Where a case exercises size or storage admission, an admitted exact fit completes and the corresponding denied case returns its applicable typed stop, with no partial completed value and temporary reservations released.

## Status

Current evidence is identified by the executable trace bindings for the criteria above. The former cumulative accounting and notification assertions are retired.
