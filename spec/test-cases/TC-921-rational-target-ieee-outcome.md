---
id: TC-921
title: "Direct Rational IEEE outcomes preserve charge and stop boundaries"
type: TC
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-373
    type: verifies
---
# TC-921: Direct Rational IEEE outcomes preserve charge and stop boundaries

## Description

Verify the surviving criteria of [FR-373](../functional/FR-373-rational-target-ieee-outcome.md) under the bounded-execution contract.

## Test Procedure

- FR-373-AC-2. Binary32 `0x3fc00000` and binary64 `0x3ff8000000000000` complete as `3/2` with no loss in numerator domain `[-3,3]`, denominator domain `[1,2]`. Both signed zeros at both widths complete as `0/1`; only negative zero carries `NegativeZeroSign`, preserving FR-366's original binary32 control.
- FR-373-AC-3. Quiet NaN, signaling NaN and positive and negative infinity at each width return the typed IeeeNotFinite undefined stop after operand admission, without a retained rational.
- FR-373-AC-4. Converting 3/2 to numerator domain [-1,1], denominator domain [1,2], and to numerator domain [-3,3], denominator domain [1,1], returns IeeeRationalOutOfDomain with the corresponding exact target.
- FR-373-AC-5. Finite IEEE conversion checks source width, actual reduced numerator and denominator widths, and result domain. Exact fit admits; one over returns a typed value-limit stop. Smallest positive subnormal at either width retains the exact rational when all applicable bounds and workspace fit.
- FR-373-AC-6. Requested and Deadline cancellation through the original shared Bounds before entry and during conversion propagate the observed cause without retaining a rational. A live handle under sufficient bounds completes.

## Expected Results

The independent semantic controls in the procedure return the specified exact decisions, values or refusals. Where a case exercises size or storage admission, an admitted exact fit completes and the corresponding denied case returns its applicable typed stop, with no partial completed value and temporary reservations released.

## Status

Current evidence is identified by the executable trace bindings for the criteria above. The former cumulative accounting and notification assertions are retired.
