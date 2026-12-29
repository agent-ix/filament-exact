---
id: FR-396
title: "Integer arithmetic under value bounds"
type: FR
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-390
    type: references
  - target: ix://agent-ix/filament-contract-ir/FR-038
    type: references
---
# FR-396: Integer arithmetic under value bounds

## Description

The kernel SHALL parse and compute exact signed integers under the caller’s value bounds. It SHALL check applicable operand and result size limits and return the original semantic or physical failure without a partial value. Integer arithmetic SHALL use the same implementation for inline and large operands within their respective representations. Work and temporary buffers have no per-operation byte accounting.

Cancellation SHALL be observed at a coarse stride within loops whose length depends on the size of the admitted value. Inline arithmetic uses no cancellation poll.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-396-AC-1 | Parsing preserves the canonical decimal spelling and agrees with an independent integer oracle for both signs, inline edges and multi-limb values. | Test |
| FR-396-AC-2 | Addition agrees with an independent integer oracle across signed inline and multi-limb values. | Test |
| FR-396-AC-3 | Multiplication agrees with an independent integer oracle across signed inline and multi-limb values. | Test |
| FR-396-AC-4 | Exact division of each product by a nonzero factor gives the other factor for single-limb and multi-limb divisors. | Test |
| FR-396-AC-5 | GCD agrees with an independent oracle on signed and zero operands, inline edges and multi-limb common factors. | Test |
| FR-396-AC-6 | Comparison and sign and parity reads allocate nothing and agree with an independent oracle. | Test |
| FR-396-AC-7 | The bounded and internal arithmetic entries agree on admitted sums, products and exact quotients. | Test |
| FR-396-AC-8 | Randomized decimal operands around limb and multiplication split boundaries agree with an independent oracle. | Test |
| FR-396-AC-9 | Subtraction and absolute value agree with an independent oracle, including at the inline edges. | Test |
| FR-396-AC-10 | Power agrees with an independent oracle. Trivial bases precede host exponent-width conversion, and an over-bound result is refused before construction. | Test |
| FR-396-AC-11 | Floor quotient and remainder agree with an independent oracle for all sign combinations and both exact and inexact division. | Test |

## Dependencies

FR-418 defines value bounds and physical failures. FR-421 defines cancellation.
