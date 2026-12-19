---
id: TC-953
title: "The native float carrier matches the owner's float path and verifies under Kani"
type: TC
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-405
    type: verifies
---
# TC-953: The native float carrier matches the owner's float path and verifies under Kani

## Description

Verify the surviving criteria of [FR-405](../functional/FR-405-kani-tractable-native-float-carrier.md) under the bounded-execution contract.

## Test Procedure

- FR-405-AC-1. The carrier is `Copy`, has no drop glue and holds no owner `Integer`, `Rational`, `IeeeValue` or heap type, and the conversions to and from `IeeeValue` round-trip every boundary pattern.
- FR-405-AC-2. The fixed native constructor refuses a Binary32 pattern above u32::MAX with OutsideCarrierDomain, preserving the pattern instead of masking. Signed zero and NaN payload structural equality preserve bit identity.
- FR-405-AC-3. Native IEEE evaluation supports exactly Negate, Add, Subtract, Multiply, Divide, SquareRoot and FusedMultiplyAdd, and comparison NumericEqual, TotalOrder and BitIdentical. Cross-width calls are ill-typed before evaluation.
- FR-405-AC-4. For each of the five rounding modes and `Exact`, the native result bits equal the owner's on the tie and one-ulp-off-tie operands of each mode, including the overflow result of each mode (infinity or the largest finite), the exact-zero sum sign, and subnormal results; the `Exact` refusal carries only the would-be flags and no bits.
- FR-405-AC-5. The flag set equals the owner's on the boundary grid, including `invalid` from a NaN-producing operation, `divide_by_zero` from a finite nonzero over zero, `overflow`, `underflow` and `inexact`; and the NaN result equals the owner's in sign, quietness and payload.
- FR-405-AC-6. Native and general IEEE routes agree on values, flags, typed semantic outcomes and actual operand/output size bounds at sufficient, exact and one-over limits for common boundary cases. Ill-typed calls are rejected before evaluation.
- FR-405-AC-8. A counting allocator around the native operations over the boundary grid observes zero allocations (the conversions of Behavior 5 are outside that window), and a host test calls each native operation and comparison.
- FR-405-AC-10. The host differential passes on the full boundary grid, each of the six rounding spellings and each operation and comparison, and each mutant of TC-953 fails it at the step TC-953 names; a mutant with no distinguishing input is rejected.
- FR-405-AC-11. For each combination of operation and width, either a Kani harness of Behavior 19 returns an executed terminal VERIFIED verdict, or a measured row exists whose outcome is one of timeout, memory exhaustion or unreliable, recorded in TC-953's evidence record with its time, peak memory and harness id. A FAILED verdict (a counterexample) fails this criterion for that combination. Each combination is gated on its own harness: a non-VERIFIED outcome for one combination does not fail the criterion for any other. A harness that was not run is neither state.
- FR-405-AC-12. Each VERIFIED harness has vacuity covers that are reached (for an arithmetic harness including a numeric result that completes) and a harness mutant that it fails, each `Exact` harness also fails the numeric-path mutant that refuses every finite result and, except where TC-953 records no verdict, the one that returns the rounded value (Behavior 20), and its expected side determines the full outcome of Behavior 19 or lists exactly the outputs it covers.
- FR-405-AC-13. The peak memory of every executed harness, VERIFIED or not, is recorded with its provenance and is at most the 16 GiB ceiling of CG FR-028; a harness whose peak exceeds it is a non-VERIFIED row under AC-11.
- FR-405-AC-16. Every arithmetic harness holds the outcome of the native operation in `ManuallyDrop` and reads it by reference (only the Negate harness, which always completes and so has no refusal drop glue, binds it by value), and each region where the host oracle's model is wrong is decided by IEEE 754 rule in the harness and recorded in TC-953 as a tool fault whose model-only reproduction harness exists and is not a failure of the kernel.
- FR-405-AC-17. The Verus proofs of Behavior 23 verify with no error (`make verus`) on the production functions Behavior 23 lists.
- FR-405-AC-18. Every mutant of `scripts/ir1551_verus_mutants.py` makes a proof of Behavior 23 fail with a failed proof obligation (a postcondition, precondition, assertion or loop invariant that does not hold, or a possible overflow). A run that only exhausts the solver's resource limit is no verdict and does not count.

## Expected Results

The independent semantic controls in the procedure return the specified exact decisions, values or refusals. Where a case exercises size or storage admission, an admitted exact fit completes and the corresponding denied case returns its applicable typed stop, with no partial completed value and temporary reservations released.

## Status

Current evidence is identified by the executable trace bindings for the criteria above. The former cumulative accounting and notification assertions are retired.
