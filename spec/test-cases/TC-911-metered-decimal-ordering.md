---
id: TC-911
title: "Decimal ordering values, retained charges and analytic refusal"
type: TC
relationships:
  - target: ix://agent-ix/filament-exact/FR-363
    type: verifies
---
# TC-911: Decimal ordering values, retained charges and analytic refusal

## Description

Verify the surviving criteria of [FR-363](../functional/FR-363-metered-decimal-ordering.md) under the bounded-execution contract.

## Test Procedure

- FR-363-AC-1. Decimal pairs with equal values and different retained scales and signed or zero values at differing scales agree with independent exact rational ordering for every operator. Retained representations remain unchanged.
- FR-363-AC-3. Comparing (0,5) >= (0,0) and (100,2) <= (2,0) completes true within actual admitted operand and alignment limits.
- FR-363-AC-4. Comparing (1,0) < (1,u32::MAX) with a smaller scale-expansion allowance stops before materializing a scale-alignment power.
- FR-363-AC-6. For retained decimals (110,2) and (11,1), compare returns Equal, numeric equality is true, their normalized representations are (11,1), and retained representations are unchanged.
- FR-363-AC-7. Both (110,2) < (11,1) and (11,1) < (11,1) complete false; operand size and alignment checks use the authored representations.

## Expected Results

The independent semantic controls in the procedure return the specified exact decisions, values or refusals. Where a case exercises size or storage admission, an admitted exact fit completes and the corresponding denied case returns its applicable typed stop, with no partial completed value and temporary reservations released.

## Status

Current evidence is identified by the executable trace bindings for the criteria above. The former cumulative accounting and notification assertions are retired.
