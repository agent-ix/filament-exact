---
id: TC-905
title: "Division and modulo return exact typed outcomes"
type: TC
relationships:
  - target: ix://agent-ix/filament-exact/FR-357
    type: verifies
---
# TC-905: Division and modulo return exact typed outcomes

> **Bounded execution revision:** FR-359, FR-418 and FR-421 supersede ordered accounting and cumulative-limit obligations in this document. Assertions or procedures that require work pricing, charge events or counts, predicted workspace as a semantic value-limit, or cancellation encoded as an accounting denial are retired. The remaining semantic, storage and type obligations remain active under the new typed-stop and admission contracts.

## Description

Verify FR-357-AC-1 to AC-7. It catches a `divide` that checks the unexposed member against the domain, that confuses a zero divisor with a refusal, that applies the wrong law to a negative operand, that overflows at `i64::MIN div -1`, or that charges the wrong points or amounts.

Scope: FR-357-AC-1, FR-357-AC-2, FR-357-AC-3, FR-357-AC-4, FR-357-AC-5, FR-357-AC-6, FR-357-AC-7.

## Test Procedure

1. Divide by zero under each profile and member.
2. Evaluate `10 div 5` over `1..=10` and `-10 rem -1` over `-10..=5`.
3. Under each profile, evaluate a quotient and a remainder outside a bounded domain, and read `Refusal::code()` and `Refusal::cause()`.
4. Evaluate -7 by 2 and -7 by -2 under each profile, both members.
5. Evaluate `i64::MIN div -1` over a domain holding 2^63, then quotient and remainder in a signed 64-bit domain.
6. Read the admitted charge points and result units for a success, a refusal and a zero divisor, and divide with a result limit of 0.

7. Through the public `modulo` API, compute `(7, 3)`, `(7, -3)`, `(-7, 3)` and `(-7, -3)` on fresh sufficiently funded meters in the mathematical domain. For each `DivisionProfile`, first call `divide`, then call `modulo` using the same generously limited meter and repeat the four sign pairs. Compare exact values, not only signs.

## Expected Results

Steps 1 through 6 return the value or refusal named in their criteria. Step 7 returns 1, 1, 2 and 2 for the four sign pairs under every preceding division profile.

## Status

PR #9 adds executable Trace bindings for FR-357-AC-7. Run `quire matrix` for the current criterion-to-test mapping.
