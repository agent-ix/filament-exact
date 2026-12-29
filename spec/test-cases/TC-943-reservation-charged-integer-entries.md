---
id: TC-943
title: "Integer parse and arithmetic under value bounds"
type: TC
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-396
    type: verifies
---
# TC-943: Integer parse and arithmetic under value bounds

## Description

Verify the surviving criteria of [FR-396](../functional/FR-396-reservation-charged-integer-entries.md) under the bounded-execution contract.

## Test Procedure

1. Compare canonical parsing, sums, differences, products, exact divisibility, GCD and floor quotients against independent BigInt operations. Cover both signs, zero, i128 edges and limbs around the multiplication split boundaries.
2. Check division results across exact and inexact cases for every sign combination and for one-digit and multi-digit divisors.
3. Check power on zero, one and signed trivial bases before general sizing. Check a straddling result bracket and the value-size refusal before any over-bound power is constructed.
4. Observe cancellation during long traversals and verify that inline scalar operations do not poll.

## Expected Results

The independent semantic controls in the procedure return the specified exact decisions, values or refusals. An out-of-bound value is refused with its typed value limit. A failure returns no partial value.

## Status

Current evidence is identified by the executable trace bindings for the criteria above. The former cumulative accounting and notification assertions are retired.
