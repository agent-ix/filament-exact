---
id: TC-905
title: "Division and modulo return exact typed outcomes"
type: TC
relationships:
  - target: ix://agent-ix/filament-exact/FR-357
    type: verifies
---
# TC-905: Division and modulo return exact typed outcomes

## Description

Verify the surviving criteria of [FR-357](../functional/FR-357-single-member-integer-division.md) under the bounded-execution contract.

## Test Procedure

- FR-357-AC-1. Given a zero divisor under any profile and either member, `divide` returns `Undefined(DivisionByZero)`.
- FR-357-AC-2. Given `10 div y` over `1..=10` at `y = 5`, `divide` of the quotient returns 2; given `x rem -1` over `-10..=5` at `x = -10`, `divide` of the remainder returns 0.
- FR-357-AC-3. Given a quotient outside the domain, `divide` refuses with cause `quotient-outside-domain`; given a remainder outside the domain, it refuses with `remainder-outside-domain`.
- FR-357-AC-4. Given -7 and 2, truncating returns (-3, -1), floor (-4, 1) and Euclidean (-4, 1); given -7 and -2, truncating returns (3, -1), floor (3, -1) and Euclidean (4, 1).
- FR-357-AC-5. Given `i64::MIN` and -1 under any profile, `divide` of the quotient returns 2^63 in a domain that holds it. In a signed 64-bit domain the quotient refuses with `quotient-outside-domain` and the remainder completes with 0.
- FR-357-AC-6. Successful div/rem returns the selected exact member under fitting operand/result and workspace limits. A zero divisor returns the typed undefined stop after operand admission; a domain refusal preserves its exact target. A bound or physical failure exposes no partial result.
- FR-357-AC-7. For dividend/divisor pairs `(7, 3)`, `(7, -3)`, `(-7, 3)` and `(-7, -3)`, public `modulo` in the mathematical domain completes to 1, 1, 2 and 2 respectively. Running a `divide` under each of Truncating, Floor and Euclidean before each `modulo` call does not change those results; `modulo` has no profile argument.

## Expected Results

The independent semantic controls in the procedure return the specified exact decisions, values or refusals. Where a case exercises size or storage admission, an admitted exact fit completes and the corresponding denied case returns its applicable typed stop, with no partial completed value and temporary reservations released.

## Status

Current evidence is identified by the executable trace bindings for the criteria above. The former cumulative accounting and notification assertions are retired.
