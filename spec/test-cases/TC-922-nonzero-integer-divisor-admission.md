---
id: TC-922
title: "Nonzero Integer admission prevents direct zero division"
type: TC
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-374
    type: verifies
---
# TC-922: Nonzero Integer admission prevents direct zero division

## Description

Verify the surviving criteria of [FR-374](../functional/FR-374-nonzero-integer-divisor-admission.md) under the bounded-execution contract.

## Test Procedure

- FR-374-AC-1. Admission of zero constructed by primitive, canonical parse and zero-producing arithmetic returns exactly `Err(ZeroDivisor)` and no token. Positive and negative values, including values outside i128, admit; `get` borrows the original integer, with no Integer/BigInt clone or materialization for admission. The public exports and typed unit error match the stated contract.
- FR-374-AC-2. An external caller can construct, copy and borrow a valid `NonZeroInteger` token with `get`. The three crate-internal representation helpers accept only that token as the divisor, with no plain-borrow compatibility overload. External field construction, writable access and a token outliving its referent are rejected by the public type/lifetime boundary; no Default or unchecked public constructor permits zero bypass.
- FR-374-AC-3. Direct truncating/floor calls on `(7,2)`, `(7,-2)`, `(-7,2)` and `(-7,-2)` return respectively truncating `(3,1)`, `(-3,1)`, `(-3,-1)`, `(3,-1)` and floor `(3,1)`, `(-4,-1)`, `(-4,1)`, `(3,-1)`. A zero dividend with either divisor sign returns `(0,0)` in both helpers. Dividing `680564733841876926926749214863536422912` by either `2` or `-2` returns respectively quotient `340282366920938463463374607431768211456` or its negative and remainder zero, without narrowing.
- FR-374-AC-4. Direct exact_div on every sign combination of dividend 6 and divisor 2 returns the signed quotient 3; zero dividend with either divisor sign returns zero. The beyond-i128 divisible literals in AC-3 return the same signed quotient. The nondivisible controls `5/2 = 2` and `-5/2 = -2` retain the prior behavior, without divisibility rejection or a fallible helper result.
- FR-374-AC-6. Zero divisor under all three division profiles, both members, and modulo returns Semantic(Undefined(DivisionByZero)) after operand admission. An operand limit takes precedence. Nonzero controls preserve the division laws and exposed-member domain causes.

## Expected Results

The independent semantic controls in the procedure return the specified exact decisions, values or refusals. Where a case exercises size or storage admission, an admitted exact fit completes and the corresponding denied case returns its applicable typed stop, with no partial completed value and temporary reservations released.

## Status

Current evidence is identified by the executable trace bindings for the criteria above. The former cumulative accounting and notification assertions are retired.
