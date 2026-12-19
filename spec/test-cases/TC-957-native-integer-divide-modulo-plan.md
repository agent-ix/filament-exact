---
id: TC-957
title: "The native integer Divide and Modulo plan matches divide and modulo and settles each Kani harness"
type: TC
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-409
    type: verifies
---
# TC-957: The native integer Divide and Modulo plan matches divide and modulo and settles each Kani harness

## Description

Verify the surviving criteria of [FR-409](../functional/FR-409-kernel-checked-native-integer-divide-and-modulo-plan.md) under the bounded-execution contract.

## Test Procedure

- FR-409-AC-1. `NativeIntegerOperation` has `Divide { profile, member, dividend, divisor }` and `Modulo { dividend, divisor }`, and `NativeIntegerOperationKind` has `Divide` and `Modulo`. A `Divide` plan under each of the three profiles and both members, and a `Modulo` plan, construct for in-capacity intervals and admit binary operands that are members, including a zero divisor in the divisor interval. A dividend or divisor outside its interval returns `OperandOutsideInterval` with the failing position, and unary operands return `OperandShapeMismatch` naming `Divide` or `Modulo`, each before any charge.
- FR-409-AC-2. A quotient plan whose dividend interval contains `i128::MIN` and whose divisor interval contains `-1` returns `CapacityExceeded { operation: Divide }` under each profile, with no result interval and with a result interval that excludes `2^127`. The same intervals for the remainder member and for `Modulo` construct. A dividend `[i128::MIN, i128::MIN]` with a divisor `[1, 2]`, and a dividend `[i128::MIN + 1, 0]` with a divisor `[-1, -1]`, construct. Each capacity equals Behavior 5's interval, including `B` = `2^127` (capacity `[-i128::MAX, i128::MAX]` for the remainder member) and a divisor `[0, 0]` (capacity `[0, 0]`).
- FR-409-AC-3. Over the Behavior 21 grid under each profile/member and modulo, with and without a target interval, admitted native evaluation agrees with exact Integer and plan-free evaluation on typed outcomes and values within common admitted bounds, including zero divisor and member-specific out-of-domain causes.
- FR-409-AC-7. The probe of Behavior 17 ran before the full set, and its two records exist with time and peak. Every harness of AC-5 has one terminal record in one of Behavior 19's three states: VERIFIED with every cover reached and its assigned harness mutant FAILED; a measured row of timeout, memory exhaustion or unreliable; or, for a symbolic width above its combination's smallest failing width, not run and covered by that row. Each executed record has its time, peak with provenance and harness id. A peak above 16 GiB is not VERIFIED. A FAILED verdict on a healthy harness fails this criterion.
- FR-409-AC-11. The Verus proof of Behavior 24 verifies with no error (`make verus`) on the production function `native_div_rem`.
- FR-409-AC-12. Every mutant of `scripts/ir1556_verus_mutants.py` makes the proof of Behavior 24 fail with a failed proof obligation (a postcondition, precondition or assertion that does not hold, or a possible overflow). A run that only exhausts the solver's resource limit is no verdict and does not count.

## Expected Results

The independent semantic controls in the procedure return the specified exact decisions, values or refusals. Where a case exercises size or storage admission, an admitted exact fit completes and the corresponding denied case returns its applicable typed stop, with no partial completed value and temporary reservations released.

## Status

Current evidence is identified by the executable trace bindings for the criteria above. The former cumulative accounting and notification assertions are retired.
