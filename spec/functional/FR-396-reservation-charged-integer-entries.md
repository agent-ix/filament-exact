---
id: FR-396
title: "Charge integer operation storage to a caller reservation"
type: FR
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-390
    type: references
  - target: ix://agent-ix/filament-contract-ir/FR-038
    type: references
---
# FR-396: Charge integer operation storage to a caller reservation

> **Bounded execution revision:** FR-359, FR-418 and FR-421 supersede ordered accounting and cumulative-limit obligations in this document. Assertions or procedures that require work pricing, charge events or counts, predicted workspace as a semantic value-limit, or cancellation encoded as an accounting denial are retired. The remaining semantic, storage and type obligations remain active under the new typed-stop and admission contracts.

## Description

When a consumer parses a signed decimal integer or performs arithmetic on admitted `Integer` values under a memory budget, the exact kernel SHALL expose a variant of each operation that asks a caller `Reservation` for the full size of every limb block before requesting it from the allocator, and that returns the denial with no partial value. The consumer owns the budget, its locus and the refusal it reports; the kernel owns the amounts asked and their order. IR FR-038 ("Owner prerequisites of the budget-charged read") is the consuming requirement.

## Inputs

- A canonical decimal spelling, borrowed `Integer` operands, an exponent, or a `NonZeroInteger` divisor, and a `&mut` value implementing `Reservation`: `fn reserve(&mut self, bytes: usize) -> Result<(), ReservationDenied>`. The trait and the unit `ReservationDenied` have the shape of `quire-canonical`'s, so one caller meter implements both; this leaf does not depend on that crate.

## Outputs

- `Integer::parse_reserved`, `add_reserved`, `sub_reserved`, `mul_reserved`, `abs_reserved`, `pow_reserved`, `exact_div_reserved`, `div_mod_floor_reserved` and `gcd_reserved`, each returning the value or `IntegerReserveError::{Denied, Allocation { requested }}`; the parse returns `IntegerParseError::{NonCanonical, Reserve}`.

## Behavior

1. **Charge before request, in full.** Each limb block an operation requests is a `Vec<u32>` requested once with its exact capacity. The operation calls `reserve` once per block with that capacity in bytes (limb count times four, `usize::MAX` reported as `Allocation` if the product overflows), and requests the block only after `Ok`. Nothing is credited back when a block is released. The sum of the amounts asked therefore equals the bytes the operation requests from the allocator; a block that holds a temporary result later narrowed to an inline value is charged in full.
2. **Blocks per operation.** The hot loops read two limbs as one 64-bit digit, so a block that holds digits has an even limb count (a zero pad limb on top of an odd-length value). Parse of a spelling outside `i128`: one block of `even(ceil(ceil(10 * digits / 3) / 32))` limbs. Sum and subtraction: one result block sized to the larger magnitude plus one limb for equal signs (`max(left, right)` limbs for opposite signs). Product: one block of `left + right` limbs, then, when the shorter factor has at least 64 limbs (Karatsuba), one scratch block of exactly the limbs the recursive split needs, asked after the product block. Absolute value of an inline value other than `i128::MIN` requests nothing; `i128::MIN` and a large value request one result block containing the magnitude limbs. Exact division: a divisor work copy and a dividend work copy of one more digit and a quotient of `dividend - divisor + 1` digits, in that order (one-digit divisors: the quotient block only). Floor division uses a quotient block plus a dividend remainder work copy; for a multi-digit divisor it also uses one divisor work copy, and reuses that block as the adjusted floor remainder when signs differ and the remainder is nonzero. A one-digit divisor keeps the remainder in a scalar. A dividend smaller than the divisor copies only the remainder when it must return a large remainder. GCD: one even-length work copy of each operand (a single copy of the nonzero operand when the other is zero). Power uses square-and-multiply over the absolute exponent: an initial reserved copy of the base, then each multiplication's result and any Karatsuba scratch blocks in algorithm order; exponent zero and a zero base request nothing, while exponent one returns the reserved base copy. A native result that fits `i128` requests nothing. A parse, sum, subtraction, product, quotient or gcd whose operands and result fit `i128` requests nothing, as does a zero product, a quotient with magnitude below the divisor's for exact division, and equal operands of opposite sign in a sum or subtraction.
3. **Denial.** When `reserve` returns `ReservationDenied`, the operation requests no further block, releases those it holds and returns `IntegerReserveError::Denied` (or `IntegerParseError::Reserve(Denied)`) with no value. A failed allocator request after an admitted charge returns `Allocation { requested }` with the amount charged for that block. A non-canonical spelling is refused before any request.
4. **Allocation-free reads.** Comparison (`Ord`, `Eq`), `is_zero`, `is_negative` and `is_even` allocate nothing for every storage form, including a value held as limbs; they do not build the lazy `BigInt` image.
5. **One implementation.** The unmetered `Integer::add`, `sub`, `mul`, `abs`, `pow`, `exact_div`, `div_mod_floor`, `gcd` and `FromStr` are these operations run with a reservation that admits every request, so the result and its limb storage are the reserved operation's. Every value outside `i128` is held as limbs, none as a bare `BigInt`; `as_big` builds the image on first use as it does for a copy, and `from_big` drops the image it was given after taking its limbs. The previously measured entries retain their existing performance criteria: within 1.5 times `num-bigint`'s time at 300 and 3,000 digits for multiplication, exact division and parse, and within about 1.5 times for gcd, measured by `tests/ir1404_perf.rs` (ignored by default). No new benchmark criterion is added for the four reserved siblings in this change.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-396-AC-1 | For zero, both signs, the `i128` edges and the first values outside them, and multi-limb spellings, `parse_reserved` returns a value equal to an independent `BigInt` parse. The bytes recorded by the reservation equal the bytes the allocator observes around the call, with one request per block; a spelling inside `i128` requests nothing; a non-canonical spelling returns `NonCanonical` with no request. | Test (TC-943) |
| FR-396-AC-2 | For every pair of the AC-1 values, in both large storage forms, `add_reserved` equals the independent sum, charges exactly the bytes allocated, is admitted by a provision equal to the bytes charged, and for every smaller provision returns `Denied` having allocated exactly the bytes it admitted. | Test (TC-943) |
| FR-396-AC-3 | The same holds for `mul_reserved` against the independent product. | Test (TC-943) |
| FR-396-AC-4 | The same holds for `exact_div_reserved` of each product by each nonzero factor, against the other factor, across the one-digit and multi-digit divisor routes. | Test (TC-943) |
| FR-396-AC-5 | The same holds for `gcd_reserved` over multi-limb common factors, mixed signs, a zero operand, both zero and `gcd(i128::MIN, i128::MIN)` (outside `i128`), and the unmetered `gcd` returns the same values. | Test (TC-943) |
| FR-396-AC-6 | `Ord`, `Eq`, `is_zero`, `is_negative` and `is_even` over all AC-1 values in both large storage forms perform zero allocations, and `cmp` agrees with the independent order on adjacent values. | Test (TC-943) |
| FR-396-AC-7 | For every pair of AC-1 values the unmetered `add`, `mul` and `exact_div` equal the independent results and the reserved operation run with an unlimited provision. | Test (TC-943) |
| FR-396-AC-8 | For random decimal operands of 1 to 3,000 digits on both sides of every limb-pair, 64-limb Karatsuba and unbalanced-split boundary, and for runs of equal limbs (`2^k` and `2^k - 1`), sum, product, parse, exact quotient and gcd equal the independent `num-bigint` results; the charge equals the allocation, the exact provision admits, and a provision one byte short of each cumulative request refuses having allocated exactly the requests before it (the product's scratch block is one of those requests). | Test (TC-943) |
| FR-396-AC-9 | For signed operands including `i128::MIN`, values just outside `i128`, and multi-limb values, `sub_reserved` and `abs_reserved` equal an independent `BigInt` oracle. The reserved amounts equal the result blocks requested; native results allocate nothing, and each denied request returns no value with no request after the denial. The unmetered operations equal the reserved operations with an unlimited provision. | Test (TC-943) |
| FR-396-AC-10 | `pow_reserved` agrees with an independent `BigInt` oracle for zero, one, negative and positive bases and exponents including zero, one, negative, and a multi-limb exponent. Each reserved multiply requests its result and Karatsuba scratch blocks in square-and-multiply order; a denial at each request returns no value and makes no later request. The unmetered `pow` equals the unlimited reserved result. | Test (TC-943) |
| FR-396-AC-11 | `div_mod_floor_reserved` agrees with an independent Euclidean floor quotient/remainder oracle for all sign combinations, exact and inexact division, one- and multi-digit divisors, `i128` boundaries and multi-limb operands. The reservation covers the documented work blocks; a denial at each block returns no pair and makes no later request. The unmetered operation equals the unlimited reserved result. | Test (TC-943) |

## Status

Implemented.

## Dependencies

- [FR-390](./FR-390-fallible-integer-copy-and-decimal-output.md) owns the fallible copy and decimal output that share the limb representation.
- IR FR-038 owns the budget, its read-storage locus and the consuming call sites.
