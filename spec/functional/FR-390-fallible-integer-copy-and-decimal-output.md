---
id: FR-390
title: "Copy and render arbitrary-precision integers with typed allocation refusal"
type: FR
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-389
    type: references
---
# FR-390: Copy and render arbitrary-precision integers with typed allocation refusal

> **Bounded execution revision:** FR-359, FR-418 and FR-421 supersede ordered accounting and cumulative-limit obligations in this document. Assertions or procedures that require work pricing, charge events or counts, predicted workspace as a semantic value-limit, or cancellation encoded as an accounting denial are retired. The remaining semantic, storage and type obligations remain active under the new typed-stop and admission contracts.

## Description

When a consumer copies an admitted `Integer` or renders its decimal spelling for a bounded identity preimage, the exact kernel SHALL expose fallible operations that preserve the stored value and distinguish native allocation failure from a value-size refusal. Scalar copy and comparison do not acquire a storage lease or run an accounting callback. The consumer remains responsible for its enclosing identity's admission, ordering, encoding and total byte limit; named retained owners account for storage they keep.

## Inputs

- A borrowed admitted Integer, Rational, Decimal, Quantity or UnitId.
- Immutable Bounds, including integer magnitude and decimal output bytes (TextInputBytes), and a cancellation handle. `to_decimal_text` also receives its named output owner.

## Outputs

- A numerically equal owned copy or a typed allocation error.
- Either canonical decimal text in a DecimalText whose output owner accounts for retained bytes, or canonical ASCII appended to a caller-owned buffer by the bounded writer; both return typed stops on refusal.
- Allocation-free IntegerCopyFootprint and magnitude bit length.

## Behavior

1. **Fallible copy.** Integer::try_clone SHALL preserve the source payload class, magnitude and sign. For a large value it SHALL allocate an exact-capacity limb copy through the fallible allocator. Inline copies perform no heap allocation. On failure the source remains unchanged and no copy is returned. No storage budget or reservation callback is part of the copy operation.
2. **Bounded decimal output.** Integer::to_decimal_text SHALL render canonical base-ten spelling with no leading zeros or plus sign, and a minus sign only for a negative nonzero value. The kernel checks source magnitude bits and the complete output byte count against the supplied bounds before retention. The minus sign counts as a byte. Scratch and output storage are independently admitted and the output retains its lease.
3. **Physical refusal.** Scalar copies check value size and perform fallible allocation. A native allocator refusal returns PhysicalStop::Allocation with the requested bytes; an unrepresentable count or layout returns PhysicalStop::Capacity. Named retained owners account for storage they retain and preserve their typed workspace denial. Temporary owner reservations release on failure or cancellation.
4. **Consumer boundary.** The QSV caller supplies the canonical preimage byte bound through TextInputBytes and retains the distinct typed stop. Enclosing encoding, JSON escaping and total preimage admission remain caller responsibilities.
5. **Copy footprint.** Integer::copy_footprint SHALL return the exact base-2^32 limb count and byte amount its large copy allocates. An inline value reports zero limbs and bytes. Checked byte overflow reports usize::MAX. The query does not allocate or materialize a lazy image.
6. **Bit length.** Integer::magnitude_bits SHALL return the magnitude bit length, reporting one for zero, without allocating or materializing a lazy image.
7. **Cancellation.** The kernel SHALL poll during limb copying, conversion scratch, radix operations and text output, and return the original cancellation cause without retaining partial output.
8. **Composite copy.** Bounded copies of Rational, Decimal, Quantity and compound UnitId SHALL preserve all stored scalar parts and structural identities, including separate authored and normalized decimal representations, and admit each native block before growth. Declared UnitId and shared NodeKey operands retain their admitted identity handles. Compound term storage and its shared metadata have their own leases.
9. **Internal allocation controls.** Internal fixtures may verify checked byte counts and typed native allocation errors. The public API uses fallible allocation directly; it exposes no per-copy reservation callback or accounting channel.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-390-AC-1 | `try_clone` returns an equal, independently owned value for zero, a small positive and negative value, and positive and negative values larger than one machine limb; changing or dropping the returned value leaves the source unchanged. Inline copies allocate nothing; large copies use fallible exact-capacity allocation and return a typed allocation error if the allocator refuses. | Test + source inspection |
| FR-390-AC-2 | The bounded public renderer and internal conversion fixture return `0`, `1`, `-1` and independently supplied large positive and negative decimal literals byte for byte, matching the canonical spelling on success without a leading plus, leading zero or negative zero. The large controls cross multiple internal magnitude limbs. | Test |
| FR-390-AC-3 | At an exact output-byte bound decimal text completes; one byte less returns a TextInputBytes value limit, including the minus sign. Internal checked-length controls distinguish representable over-bound lengths from unrepresentable output count, before output allocation. | Test |
| FR-390-AC-4 | The bounded writer checks the complete output length before mutation, uses fallible allocation, preserves the source and existing output on refusal, and returns a typed allocation error for native allocator refusal. A synthetic checked-count overflow yields `usize::MAX`. Source inspection confirms there is no hidden infallible allocation on the bounded writer path. | Test + source inspection |
| FR-390-AC-5 | Public copy and decimal-output operations borrow their source, preserve the exact value or spelling, and return distinct typed stops. Any retained output storage is accounted by its named owner; scalar copying has no per-operation lease. | Test |
| FR-390-AC-6 | For zero, `-7`, `i128::MAX`, `i128::MIN`, `2^127`, `-(2^127 + 1)`, `2^4096` and `-2^4096`, `copy_footprint` returns `limbs` of 0, 0, 0, 0, 4, 4, 129 and 129 with `bytes` four times `limbs`, identically for the original and for a fresh `try_clone` of it. Actual allocation count around `try_clone` and `Clone::clone` is one for large magnitudes and none for inline values. | Test |
| FR-390-AC-7 | Observing only the call, `copy_footprint` and `magnitude_bits` on a freshly copied value perform zero allocations for every AC-6 value, and `magnitude_bits` returns 1, 127, 128, 128, 128, 129 and 4097 for zero, `i128::MAX`, `i128::MIN`, `2^127`, `-(2^127 + 1)`, `2^128` and `2^4096`, for the original and for a fresh copy. | Test |
| FR-390-AC-8 | Decimal conversion returns independently supplied zero, positive, negative, inline and multi-limb literals byte for byte. Checked length and fallible allocation distinguish value-size refusal from native allocation failure; there is no per-operation scratch reservation channel. The bounded writer's allocation refusal preserves the caller's existing output prefix. | Test + source inspection |
| FR-390-AC-9 | Cancellation during conversion leaves no partial output, preserves the source and retains the observed cause. A storage refusal does not publish partial output. No poll position or count is prescribed. | Test |
| FR-390-AC-10 | Budgeted copies of Rational, Decimal, Quantity and the two UnitId variants preserve every stored part and identity. Storage is admitted before native growth, cancellation is polled during copies, denial leaves no partial copy, and allocator refusal names the exact requested bytes. | Test (TC-966) |

## Status

Specified. Copy footprint and allocation-free bit length are implemented; QSV consumption is pending IR-1149.

## Dependencies

- [FR-389](./FR-389-carry-admitted-structural-identities.md) owns structural node copying; `UnitId` copies retain those shared node handles rather than copying node backing.
- QSV uses these operations for compound-unit terms and remains responsible for caller-owned identity retention, graph admission and canonical encoding. FSL FR-259 owns the compound-unit identity interpretation.
