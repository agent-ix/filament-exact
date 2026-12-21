---
id: TC-956
title: "The native Rational carrier matches the owner route and verifies"
type: TC
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-408
    type: verifies
---
# TC-956: The native Rational carrier matches the owner route and verifies

> Bounded-execution proof evidence. The prior Kani work-unit, result-unit and charge-prefix denial harnesses and the Verus accounting-sequence row contracts are retired. The canonical fraction, arithmetic and ordering mathematics remain in source; the current kernel version requires new measurement before using historical proof timings or VERIFIED records.

## Description

Verify the surviving criteria of [FR-408](../functional/FR-408-kani-tractable-native-rational-carrier.md) under the bounded-execution contract.

## Test Procedure

- FR-408-AC-1. `NativeRational` is `Copy`, has no drop glue, holds no `Integer`, `Rational`, `BigInt`, `Arc`, `String`, `Box` or `Vec`, and has no public field (a struct-literal program fails with `E0451`); construction, accessors and all operations perform zero allocations under a counting allocator.
- FR-408-AC-2. `from_i64_parts` admits `(0, 1)`, `(1, 1)`, `(-1, 1)`, `(1, 2)`, `(-1, 2)`, `(i64::MIN, 1)`, `(1, i64::MAX)` and `(i64::MIN, i64::MAX)`; refuses `(1, 0)` and `(0, 0)` with `ZeroDenominator`; refuses `(2, 4)`, `(1, -2)`, `(-1, -2)`, `(0, 2)`, `(0, -1)`, `(i64::MIN, -1)` and `(1, i64::MIN)` with `NonCanonical`; never builds a normalized value; takes no `Meter`; and `ZeroDenominator` takes precedence over `NonCanonical`.
- FR-408-AC-3. `from_rational` and `to_rational` round-trip every canonical value of the CG domain and of the boundary set, equal under `Eq` to `Rational::new` of the same parts; a `Rational` with a part outside signed 128 bits (for example `2^127` over `1`) is `Capacity(Input)`; the canonical pair is unique, so `0` is only `0/1`.
- FR-408-AC-4. Add, subtract and multiply complete to the exact reduced value: `1/2 + 1/3 = 5/6`, `1/2 + 1/2 = 1/1`, `1/2 - 1/2 = 0/1`, `-1/2 - 1/3 = -5/6`, `2/3 * 3/2 = 1/1`, `0/1 * 7/9 = 0/1`, `-9/1 + -9/1 = -18/1`, `9/1 + 9/1 = 18/1` (a sum outside the input domain), `i64::MAX/1 + i64::MAX/1 = (2^64 - 2)/1` and `(i64::MIN/1) * (i64::MIN/1) = 2^126/1`. The result of every operation is canonical (Behavior 1).
- FR-408-AC-5. Ordering by the four operators equals the numeric order of the values: `1/3 < 1/2`, `1/2 <= 1/2`, `-1/2 > -2/3`, `7/3 >= 5/8`, with the equal pair true for `<=` and `>=` and false for `<` and `>`. Equality is true only for the identical canonical pair and false for `1/2` against `2/3`, `1/2` against `-1/2` and `0/1` against `1/1`.
- FR-408-AC-6. All common admitted signed64 arithmetic carriers agree with owner values. A checked capacity failure preserves the first failing quantity in LeftProduct, RightProduct, Combination, Denominator order on the boundary set.
- FR-408-AC-8. Native rational equality compares reduced structural pairs; the composed predicate add(a,b)==add(b,a) completes true for sufficient shared bounds without consuming a cumulative allowance.
- FR-408-AC-9. For the CG and boundary domains, native and owner arithmetic, ordering and equality agree on mathematical values and typed outcomes across applicable semantic size bounds. Enumerated native capacity refusals preserve their distinct typed quantity.
- FR-408-AC-11. The Kani harnesses of Behavior 18 (b over the CG domain, c) return an executed terminal VERIFIED verdict, their covers are reached and each mutant fails, with time, peak memory and harness id recorded in TC-956's evidence record. A FAILED verdict fails the criterion; a timeout, memory exhaustion or unreliable outcome is the measured row and claims no proof. Behavior 18 (a) and the full-`i64` rows of Behavior 18 (b) are measured not-tractable rows under Kani and claim no Kani proof; their executed verdict is the Verus proof of Behavior 18a (FR-408-AC-13 to AC-15).
- FR-408-AC-12. The `u8` tier of the reduction (Behavior 17b) agrees with Euclid's algorithm on every pair: for every numerator in `[-600, 600]` and denominator in `[1, 600]`, native multiply of `n/1` by `1/d` completes to the lowest-terms pair that Euclid's algorithm gives, which covers every pair inside the tier, the pairs just above `255` that take the `u64` tier, and zero as `0/1`; and a Kani harness proves the tier body equal to `u8` Euclid over every magnitude up to 255 with its cover reached. Each mutant of the tier (threshold, step count, shifted-out common factor) fails the host sweep or the Kani harness.
- FR-408-AC-13. The Verus proofs of Behavior 18a verify with no error (`make verus`) on the production functions, and the two assumption files of Behavior 18a hold every assumption this crate adds. The run is recorded in TC-956's evidence record.
- FR-408-AC-14. Every mutant of `scripts/ir1544_verus_mutants.py` makes a Verus proof of Behavior 18a fail with a failed proof obligation (a postcondition, precondition or assertion that does not hold, or a possible overflow). A run that only exhausts the solver's resource limit is no verdict and does not count.
- FR-408-AC-15. The Kani harness `native_rational_equal_all_parts_is_structural` is VERIFIED with its covers reached, under the runner of AC-11, and fails its mutant (equality on the numerators only).

## Expected Results

The independent semantic controls in the procedure return the specified exact decisions, values or refusals. Where a case exercises size or storage admission, an admitted exact fit completes and the corresponding denied case returns its applicable typed stop, with no partial completed value and temporary reservations released.

## Status

Current evidence is identified by the executable trace bindings for the criteria above. The former cumulative accounting and notification assertions are retired.
