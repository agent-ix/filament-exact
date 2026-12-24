---
id: TC-971
title: "Decimal retention stops are sized exactly without materializing the coefficient"
type: TC
relationships:
  - target: ix://agent-ix/filament-exact/FR-418
    type: verifies
---
# TC-971: Decimal retention stops are sized exactly without materializing the coefficient

## Description

Verify that decimal retention never expands a zero coefficient and raises its
size stops without materializing a lifted coefficient.

## Test Procedure

1. Place a zero coefficient into a type at scale 4294967295 by evaluation and by
   placement, under a 64 KiB storage budget.
2. Under the same budget, multiply `(1,0)` by `(1,0)` into scale 1000000 one bit
   under its size, and divide `(1,0)` by `(1,0)` into scale 4294967295 under a
   64-digit limit.
3. At scale 1000, multiply and divide at integer-bit bounds 3322 and 3321. Add
   `(30,0)` and `(3,0)` under a 5-bit limit.

## Expected Results

- Step 1 completes with a zero coefficient at the target scale.
- Step 2 returns value-limit stops with exact needed sizes 3321929 bits and
  4294967296 digits.
- Step 3 completes at 3322 bits, stops needing exactly 3322 at 3321, and the sum
  stops needing exactly 6 bits.
