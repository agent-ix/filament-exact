---
id: FR-361
title: "The kernel admits size charges before large exact work"
type: FR
relationships:
  - target: ix://agent-ix/filament-exact/FR-357
    type: depends_on
  - target: ix://agent-ix/filament-exact/FR-358
    type: depends_on
---
# FR-361: The kernel admits size charges before large exact work

> **Bounded execution revision:** FR-359, FR-418 and FR-421 supersede ordered accounting and cumulative-limit obligations in this document. Assertions or procedures that require work pricing, charge events or counts, predicted workspace as a semantic value-limit, or cancellation encoded as an accounting denial are retired. The remaining semantic, storage and type obligations remain active under the new typed-stop and admission contracts.

## Description

When a size charge for integer or rational arithmetic, integer division or modulus, or decimal scale expansion, arithmetic or result retention is denied, the `filament-exact` kernel SHALL return `Incomplete` at that point before requesting an allocation as large as the value being bounded.

## Behavior

The kernel sizes integer and rational arithmetic from operands before forming their intermediate result. Integer division and modulus charge their arithmetic amount before computing the quotient and remainder. Decimal evaluation charges scale expansion and arithmetic from its plan before making the corresponding intermediate, and charges result retention before expanding the retained coefficient by a target-scale power of ten.

For the allocation criteria, construct operands before opening a measurement window around only the denied call. Observe the largest single allocation request on that thread through a test-only external allocator observer with a safe API. The observer's implementation is outside this crate; this crate's `unsafe_code = "forbid"` remains in force and its tests contain no unsafe allocator implementation.

For an integer or rational arithmetic, division or modulus fixture with operand magnitude at least 65,536 bits, the peak request during denial shall be less than one eighth of the largest operand's byte length. For a decimal fixture with a `2^20`-place shift, the peak shall be below 4,096 bytes. These bounds permit small charge-accounting allocations while excluding the large result, quotient, intermediate and power-of-ten allocations the charge is intended to guard.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-361-AC-1 | For an integer multiplication with a large operand, set `integer_bits` to one below the exact `integer-arithmetic.arithmetic` amount while permitting the operand charge. The outcome is `Incomplete` at `integer-arithmetic.arithmetic` with `limit_kind = IntegerBits` and that exact `next_charge`; the observed peak request meets the arithmetic allocation bound in Behavior. Repeat with operands whose subtraction mathematically cancels to 1 but whose operand-derived arithmetic amount exceeds the limit. | Test |
| FR-361-AC-2 | For a rational operation with a large numerator or denominator, set `integer_bits` to one below the exact `rational-arithmetic.arithmetic` amount while permitting the operand charge. The outcome is `Incomplete` at `rational-arithmetic.arithmetic` with `limit_kind = IntegerBits` and that exact `next_charge`; the observed peak request meets the arithmetic allocation bound in Behavior. Include a multiplication whose unreduced large factors cancel mathematically to 1. | Test |
| FR-361-AC-3 | Inject a one-shot denial at each of `integer-division.arithmetic` and `integer-modulus.arithmetic` for large nonzero operands. Each returns `Incomplete` at the selected point with `limit_kind = WorkUnits`, admits no later point from that call, and meets the division allocation bound in Behavior. | Test |
| FR-361-AC-4 | For valid decimal operands requiring a `2^20`-place scale expansion, set `scale_expansion` to one below the planned shift and leave other limits sufficient. The outcome is `Incomplete` at `decimal.scale-expansion` with `limit_kind = ScaleExpansion` and `next_charge` equal to the exact shift; the observed peak request is below 4,096 bytes. | Test |
| FR-361-AC-5 | For decimal addition of small coefficients at scales 0 and `2^20`, set `integer_bits` to the admitted scale-expansion bit amount, one below the planned arithmetic bit amount, with other limits sufficient. The outcome is `Incomplete` at `decimal.arithmetic` with `limit_kind = IntegerBits` and `next_charge` equal to that planned bit amount; the observed peak request is below 4,096 bytes. | Test |
| FR-361-AC-6 | For a decimal value retained at a target scale requiring a `2^20`-place power of ten, set `decimal_digits` one below the exact result-retain amount while permitting preceding charges. Evaluation returns `Incomplete` at `decimal.result-retain` with `limit_kind = DecimalDigits` and that exact `next_charge`; the observed peak request is below 4,096 bytes. | Test |
| FR-361-AC-7 | On a fresh meter, floor division of a positive at-least-65,536-bit dividend by 3, exposing the quotient in the mathematical domain, completes to the independently calculated floor quotient with `integer_bits` limit equal to the dividend magnitude bit length. Final consumed `integer_bits` equals that exact bit length. | Test |
| FR-361-AC-8 | For that floor quotient fixture, lower the `integer_bits` limit by one. The call returns `Incomplete` at `integer-division.operands` with `limit_kind = IntegerBits`, `consumed = 0` and `next_charge` equal to the dividend bit length; it admits no point and the measured peak allocation request stays below one eighth of the largest operand byte length. | Test |
| FR-361-AC-9 | Multiply retained decimals `(1, 0)` and `(1, 0)` into an Exact target with coefficient bounds 0 through 1 and scales 0 through `2^20`. At `decimal_digits = 2^20`, the `decimal.result-retain` charge returns `Incomplete` with `limit_kind = DecimalDigits`, `limit = 2^20`, `consumed = 2`, `next_charge = 2^20 + 1`; only the three preceding decimal points are admitted, no result unit is consumed, and the peak request is below 4096 bytes. | Test |

## Status

PR #9 adds executable Trace bindings for AC-7 through AC-9. Run `quire matrix` for the current criterion-to-test mapping.

## Dependencies

- [FR-357](./FR-357-single-member-integer-division.md) defines the existing division outcome and charge order. [FR-358](./FR-358-meter-denial-and-bounded-diagnostic-log.md) defines the one-shot denial used in AC-3. [TC-909](../test-cases/TC-909-admission-before-large-exact-work.md) is the test-case home. The kernel implementation is in `src/numeric.rs`, `src/division.rs`, and `src/decimal.rs`.
