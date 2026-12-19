---
id: TC-913
title: "Six-mode decimal ties and strict default"
type: TC
relationships:
  - target: ix://agent-ix/filament-exact/FR-365
    type: verifies
---
# TC-913: Six-mode decimal ties and strict default

## Description

Verify the surviving criteria of [FR-365](../functional/FR-365-decimal-rounding-ties-and-default.md) under the bounded-execution contract.

## Test Procedure

- FR-365-AC-1. Round retained `(5, 1)` and `(-5, 1)` to a scale-zero target with coefficient bounds -10 through 10 under each of the six modes. Values or `Refused(InexactDecimal { target })` match the tie table in Behavior; each completed representation has scale zero, and refusals consume no result unit.
- FR-365-AC-2. `RoundingMode::default()` and the mode read back from a target constructed with it are `Exact`. Rounding retained `(1, 1)` to that scale-zero target returns `Refused(InexactDecimal { target })`, rather than silently rounding 0.1 to zero, with no retained result.

## Expected Results

The independent semantic controls in the procedure return the specified exact decisions, values or refusals. Where a case exercises size or storage admission, an admitted exact fit completes and the corresponding denied case returns its applicable typed stop, with no partial completed value and temporary reservations released.

## Status

Current evidence is identified by the executable trace bindings for the criteria above. The former cumulative accounting and notification assertions are retired.
