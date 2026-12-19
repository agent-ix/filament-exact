---
id: TC-943
title: "Reservation-charged integer parse and arithmetic"
type: TC
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-396
    type: verifies
---
# TC-943: Reservation-charged integer parse and arithmetic

> **Bounded execution revision:** FR-359, FR-418 and FR-421 supersede ordered accounting and cumulative-limit obligations in this document. Assertions or procedures that require work pricing, charge events or counts, predicted workspace as a semantic value-limit, or cancellation encoded as an accounting denial are retired. The remaining semantic, storage and type obligations remain active under the new typed-stop and admission contracts.

## Description

Verify FR-396-AC-1 through FR-396-AC-11 through the public `Integer` API with a recording reservation and an allocation counter. Prepare operands, the independent `num-bigint` oracle and both large storage forms outside each measurement window.

## Test Procedure

1. For each of zero, small signed values, the `i128` edges, the first values outside them and multi-limb spellings, run each reserved operation under a provision of `usize::MAX` that records the bytes and count of admitted requests. Compare the value with the oracle and the recorded bytes and count with the allocator's observed total bytes and allocation count.
2. Re-run each under a provision equal to the recorded bytes and assert the same value is admitted with nothing left over.
3. Re-run each under every provision from zero to one byte below the recorded bytes. Assert `Denied` and that the bytes the allocator observed equal the bytes that provision admitted.
4. Parse the non-canonical spellings under a provision of zero and assert `NonCanonical` and no request; parse an `i128` spelling under zero and assert success.
5. Observe comparison, equality, `is_zero`, `is_negative` and `is_even` over every pair with the allocation counter and assert zero allocations; compare adjacent orders with the oracle.
6. For seeded random operands of 1 to 3,000 digits, runs of equal limbs and powers of two, compare each reserved operation with the oracle; assert charged bytes equal allocated bytes, an exact provision admits, and a provision one byte short of each cumulative request refuses with exactly the earlier requests allocated.
7. Compare the unmetered `add`, `sub`, `mul`, `abs`, `pow`, `exact_div`, `div_mod_floor` and `gcd` with the oracle and the unlimited-provision reserved results.
8. Exercise `sub_reserved` and `abs_reserved` over both signs, `i128::MIN`, values just outside `i128`, and multi-limb values. Record every block request, compare to allocator requests, run with an exact provision and deny each request in turn. Compare with independent `BigInt` results and the unmetered methods.
9. Exercise `pow_reserved` for exponent zero and one, positive and negative exponents, zero and negative bases, and multi-limb operands. Record each request size and compare the observed sequence with a separately executed least-significant-bit square-and-multiply walk: the base copy, each set-bit result multiply, and each intervening square, including each multiply's result and scratch blocks. Compare results with `BigInt::pow`, admit exact total provision, and deny each request in turn. Compare unmetered `pow` with the unlimited reserved result.
10. Exercise `div_mod_floor_reserved` across all dividend/divisor sign combinations, exact and inexact division, one- and multi-digit divisors, values around `i128` edges and multi-limb values. Check the floor quotient and divisor-signed remainder against an independent `BigInt` oracle, compare all recorded requests to allocations, admit exact provision, and deny each request in turn.

## Expected Results

- Charged bytes equal requested bytes for every operation, one request per block.
- The exact provision admits the identical value and every smaller provision refuses with no value and no allocation beyond what it admitted.
- Reads allocate nothing; unmetered and reserved results agree.
- Every reserved arithmetic denial returns no partial value and makes no later reservation request.

## Status

Implemented.
