---
id: FR-362
title: "Exact scalar arithmetic agrees with independent oracles"
type: FR
relationships:
  - target: ix://agent-ix/filament-exact/FR-359
    type: depends_on
---
# FR-362: Exact scalar arithmetic agrees with independent oracles

> **Bounded execution revision:** FR-359, FR-418 and FR-421 supersede ordered accounting and cumulative-limit obligations in this document. Assertions or procedures that require work pricing, charge events or counts, predicted workspace as a semantic value-limit, or cancellation encoded as an accounting denial are retired. The remaining semantic, storage and type obligations remain active under the new typed-stop and admission contracts.

## Description

The kernel SHALL evaluate exact integer and rational arithmetic, comparisons and already-decided Boolean connectives under caller-supplied bounds. Rational values use a positive denominator, reduced terms and a unique representation of zero.

## Behavior

Integer operations are arbitrary-precision. References use checked machine arithmetic where it fits and independent wider literals or BigInt values elsewhere. Rational references independently reduce their mathematical numerator and denominator. The caller owns expression evaluation, temporal traversal and short-circuit decisions.

Operand bit limits check the actual magnitude width of each Integer or each reduced rational part (zero has width one). Workspaces for arithmetic and normalization are separately admitted. Value-limit checks on results use the actual result after reduction. A zero divisor returns the typed undefined cause after operand admission; a value outside a declared domain returns its typed semantic refusal. Boolean operations on already-decided operands produce one Boolean value within its applicable occurrence limit. Decimal ordering is specified by FR-363.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-362-AC-1 | For binary operations, use pairs from a fixed set including `i128::MIN`, -1, 0, 1 and `i128::MAX`; for negate, use each member as a unary operand. Compare integer add, subtract, multiply and negate only when the corresponding checked `i128` operation returns a value. Repeat over reproducibly sampled signed inputs. Every compared kernel result equals the independent checked result. | Test |
| FR-362-AC-2 | Under sufficient limits, `Integer::from(i128::MAX)` multiplied by 2 completes to the independently authored decimal value `340282366920938463463374607431768211454`; negating `Integer::from(i128::MIN)` completes to `170141183460469231731687303715884105728`. Neither result is narrowed to `i128`. | Test |
| FR-362-AC-3 | For fixed and reproducibly sampled rational pairs whose independent checked i128 intermediates fit and whose denominators are nonzero, add, subtract, multiply, divide by nonzero and negate agree with an independently reduced-fraction oracle. A zero divisor returns Semantic(Undefined(DivisionByZero)). | Test |
| FR-362-AC-4 | Integer and rational comparisons over fixed and reproducibly sampled pairs equal independently checked numeric comparisons for equality and order. Decimal comparison is specified by [FR-363](./FR-363-metered-decimal-ordering.md). | Test |
| FR-362-AC-5 | ⛔ RETIRED (QSL-4936) — cumulative points, counters or injected numbered-charge denial. | Withdrawn |
| FR-362-AC-6 | ⛔ RETIRED (QSL-4936) — cumulative points, counters or injected numbered-charge denial. | Withdrawn |
| FR-362-AC-7 | ⛔ RETIRED (QSL-4936) — cumulative points, counters or injected numbered-charge denial. | Withdrawn |
| FR-362-AC-8 | ⛔ RETIRED (QSL-4936) — cumulative points, counters or injected numbered-charge denial. | Withdrawn |
| FR-362-AC-9 | For every already-decided Boolean connective, the completed value matches its truth table. | Test |
| FR-362-AC-10 | ⛔ RETIRED (QSL-4936) — cumulative points, counters or injected numbered-charge denial. | Withdrawn |
| FR-362-AC-11 | Public scalar operations distinguish Completed(false), Semantic(Undefined(DivisionByZero)), typed domain refusal, and value-limit, storage and cancellation stops. A stopped operation returns no completed value. | Test |
| FR-362-AC-12 | `Rational::new(4, 8)` and `Rational::new(-4, -8)` each expose numerator 1 and denominator 2, proving reduction to lowest terms and cancellation of two negative signs. `Rational::new(1, -2)` exposes -1/2. For either denominator 5 or -5, a zero numerator exposes exactly 0/1. | Test |
| FR-362-AC-13 | A RationalDomain with numerator interval [0,1] and denominator interval [1,2] excludes 1/3. Dividing 1/1 by 3/1 under that domain returns its exact target refusal; the unbounded domain completes to 1/3. | Test |
| FR-362-AC-14 | The five scalar atoms 2 > 0, 2 - 1, 1 > 0, 1 - 1, 0 > 0 complete to true, 1, true, 0, false under shared sufficient bounds. | Test |
| FR-362-AC-15 | Rational division of 3/1 by 2/1 completes to 3/2 under sufficient bounds. | Test |
| FR-362-AC-16 | Repeated direct additions 0 + 1 and 1 + 2 complete to 1 and 3 under shared sufficient bounds. | Test |
| FR-362-AC-17 | ⛔ RETIRED (QSL-4936) — cumulative points, counters or injected numbered-charge denial. | Withdrawn |
| FR-362-AC-18 | For k in 63, 64, 65, 127, 128, 200 and 511, verify exact values around 2^k, including fitting subtraction despite a larger conservative intermediate estimate; distinguish actual result bit size from raw scratch size. | Test |
| FR-362-AC-19 | With sufficient workspace, 8+3, 3+8, 8-7 and 8*3 complete to 11, 11, 1 and 24 at integer bit bounds 4, 4, 4 and 5. At one less than each relevant operand or result bit bound, the operation returns the corresponding ValueLimit with no value. | Test |
| FR-362-AC-20 | The six canonical results for (1/2)+(2/3), (5/7)-(4/7), (2/3)*(3/2), (3/4)/(5/7), negate -5/8 and (1/2)-(1/2) are 7/6, 1/7, 1/1, 21/20, 5/8 and 0/1. Reduced results are checked independently from unreduced workspace. | Test |
| FR-362-AC-21 | ⛔ RETIRED (QSL-4936) — cumulative points, counters or injected numbered-charge denial. | Withdrawn |
| FR-362-AC-22 | ⛔ RETIRED (QSL-4936) — cumulative points, counters or injected numbered-charge denial. | Withdrawn |

## Dependencies

[FR-359](./FR-359-cumulative-meter-boundary.md) defines value limits and typed stops. [FR-418](./FR-418-caller-funded-value-operations.md) defines workspace admission and [FR-421](./FR-421-opt-in-meter-charge-timing.md) defines bounded cancellation. [TC-910](../test-cases/TC-910-exact-scalar-arithmetic-and-atom-charges.md) verifies the surviving scalar obligations.
