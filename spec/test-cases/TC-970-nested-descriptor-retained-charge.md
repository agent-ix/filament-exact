---
id: TC-970
title: "Nested descriptor bytes are charged once per allocation and never under-charged"
type: TC
relationships:
  - target: ix://agent-ix/filament-exact/FR-418
    type: verifies
---
# TC-970: Nested descriptor bytes are charged once per allocation and never under-charged

## Description

Verify the retained-byte charge of nested options, sequences and maps.

## Test Procedure

1. Build values 500 and 1000 levels deep whose levels share their descriptor
   allocations, and read each retained-byte charge.
2. Build shared values, values whose every level declares a separately built
   child type, a value declaring a much larger child type than its child holds,
   and an absent option of a deep type. Count the live heap bytes of each
   construction with an allocation counter and read its charge.

## Expected Results

- Step 1: doubling the depth at most multiplies the charge by 2.1.
- Step 2: every charge is at least the live bytes.
