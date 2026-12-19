---
id: TC-907
title: "Kernel value limits and typed stops"
type: TC
relationships:
  - target: ix://agent-ix/filament-exact/FR-359
    type: verifies
---
# TC-907: Kernel value limits and typed stops

## Description

Verify immutable value limits and typed stop causes against FR-359.

## Test Procedure

For each value limit, admit exact fit and refuse the first amount above the limit. Check needed-size representation and stop variants. Repeat admissions with cloned bounds. Compare subtraction of admitted near-bound operands whose result fits with rejection of an oversized operand. Verify failure precedence and absence of cumulative public accounting APIs.

## Expected Results

Every value dimension admits its exact bound and reports the next amount as a typed value-limit stop. The shared handle observes the first cancellation cause.
