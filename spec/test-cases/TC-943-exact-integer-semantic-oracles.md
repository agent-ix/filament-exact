---
id: TC-943
title: "Exact integer semantic oracle checks"
type: TC
org: agent-ix
---
# TC-943: Exact integer semantic oracle checks

## Description

Check canonical integer parsing and exact arithmetic against an independent
`BigInt` oracle. This case does not prescribe operation funding, limb request
counts, reservation order, or cumulative accounting.

## Test Procedure

- Parse zero, signed values, the `i128` edges, the first values outside those
  edges, and multi-limb values; compare each result with an independent parse.
- Compare addition, subtraction, multiplication, absolute value and gcd for
  the fixture values with independent `BigInt` results.
- Compare floor quotient and remainder for every nonzero fixture divisor with
  the independent mathematical oracle. Check exact division on products.
- Preserve canonical spelling rejection through the integer parser's existing
  canonicality tests.

## Expected Results

Every accepted spelling and arithmetic result is exact. Floor division follows
the specified mathematical quotient and remainder. Existing value-size limits,
fallible allocation and capacity failures, and cancellation behavior remain
covered by their bounded-operation cases.

## Status

Verified by crate semantic tests and bounded-operation cases.
