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

## Description

Verify the surviving criteria of [FR-396](../functional/FR-396-reservation-charged-integer-entries.md) under the bounded-execution contract.

## Test Procedure

- FR-396-AC-1. For zero, both signs, the `i128` edges and the first values outside them, and multi-limb spellings, `parse_reserved` returns a value equal to an independent `BigInt` parse. The bytes recorded by the reservation equal the bytes the allocator observes around the call, with one request per block; a spelling inside `i128` requests nothing; a non-canonical spelling returns `NonCanonical` with no request.
- FR-396-AC-2. For each pair of AC-1 values, add_reserved equals the independent sum. Each native block is admitted before allocation; a physical denial yields no partial result.
- FR-396-AC-3. The same holds for `mul_reserved` against the independent product.
- FR-396-AC-4. The same holds for `exact_div_reserved` of each product by each nonzero factor, against the other factor, across the one-digit and multi-digit divisor routes.
- FR-396-AC-5. The same holds for gcd_reserved over multi-limb common factors, mixed signs, a zero operand, both zero and gcd(i128::MIN, i128::MIN). The internal pure arithmetic control returns the same values.
- FR-396-AC-6. `Ord`, `Eq`, `is_zero`, `is_negative` and `is_even` over all AC-1 values in both large storage forms perform zero allocations, and `cmp` agrees with the independent order on adjacent values.
- FR-396-AC-7. For every pair of AC-1 inputs the internal arithmetic control and reserved arithmetic agree with independent sum, product and exact quotient results.
- FR-396-AC-8. For reproducibly random decimal operands of 1 to 3,000 digits around limb-pair, Karatsuba and split boundaries, sum, product, parse, quotient and gcd agree with independent num-bigint. Each native block is admitted before allocation, including the multiplication scratch block.
- FR-396-AC-9. For signed operands including i128::MIN, immediately outside i128 and multi-limb values, sub_reserved and abs_reserved agree with independent BigInt. Native results allocate nothing; denied storage returns no partial result.
- FR-396-AC-10. Power agrees with independent BigInt for zero, one, negative and positive bases and exponents including zero, one, negative and multi-limb exponent. Trivial bases precede host exponent-width conversion. Nontrivial exponents use bounded pre-sizing and no over-bound result is constructed. Denied physical storage returns no partial power.
- FR-396-AC-11. Floor quotient and remainder agree with the independent mathematical oracle for every sign combination, exact and inexact, one- and multi-digit divisors, i128 boundaries and multi-limb inputs. Denied storage returns no pair.

## Expected Results

The independent semantic controls in the procedure return the specified exact decisions, values or refusals. Where a case exercises size or storage admission, an admitted exact fit completes and the corresponding denied case returns its applicable typed stop, with no partial completed value and temporary reservations released.

## Status

Current evidence is identified by the executable trace bindings for the criteria above. The former cumulative accounting and notification assertions are retired.
