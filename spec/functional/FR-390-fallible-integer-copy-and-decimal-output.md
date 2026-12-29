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

When a consumer copies an admitted `Integer` or an exact composite value that owns it, learns what that copy will reserve, or renders its decimal spelling for a bounded identity preimage, the exact kernel SHALL expose fallible operations that preserve the stored value and distinguish a failed storage reservation from a byte-limit refusal. The consumer remains responsible for its enclosing identity's admission, ordering, encoding and total byte limit.

## Inputs

- A borrowed admitted Integer, Rational, Decimal, Quantity or UnitId.
- Immutable Bounds, including integer magnitude and decimal output bytes (TextInputBytes), a cancellation handle and the live storage owner.

## Outputs

- A numerically equal owned copy carrying its actual heap allocation lease, or a typed Stop.
- The exact canonical decimal text in a DecimalText carrying the output lease, or a typed Stop identifying semantic size, cancellation, workspace, native allocation or unrepresentable capacity.
- Allocation-free IntegerCopyFootprint and magnitude bit length.

## Behavior

1. **Fallible copy.** Integer::checked_copy SHALL preserve the source payload class, magnitude and sign. For a large value it SHALL reserve and transfer the exact limb allocation. Inline copies perform no heap allocation. On failure the source remains unchanged and no copy is returned.
2. **Bounded decimal output.** Integer::to_decimal_text SHALL render canonical base-ten spelling with no leading zeros or plus sign, and a minus sign only for a negative nonzero value. The kernel checks source magnitude bits and the complete output byte count against the supplied bounds before retention. The minus sign counts as a byte. Scratch and output storage are independently admitted and the output retains its lease.
3. **Physical refusal.** A retained copy made for a collection or checker owner SHALL account for its retained allocation against that owner. Scalar copies check value size and perform fallible allocation. A native refusal returns PhysicalStop::Allocation with its requested bytes; an unrepresentable count or layout returns PhysicalStop::Capacity; a live storage denial retains the WorkspaceLimit cause and bytes. Each temporary lease releases on failure or cancellation.
4. **Consumer boundary.** The QSV caller supplies the canonical preimage byte bound through TextInputBytes and retains the distinct typed stop. Enclosing encoding, JSON escaping and total preimage admission remain caller responsibilities.
5. **Copy footprint.** Integer::copy_footprint SHALL return the exact base-2^32 limb count and byte amount its bounded copy reserves. An inline value reports zero limbs and bytes. Checked byte overflow reports usize::MAX. The query does not allocate or materialize a lazy image.
6. **Bit length.** Integer::magnitude_bits SHALL return the magnitude bit length, reporting one for zero, without allocating or materializing a lazy image.
7. **Cancellation.** The kernel SHALL poll during limb copying, conversion scratch, radix operations and text output, and return the original cancellation cause without retaining partial output.
8. **Composite copy.** Bounded copies of Rational, Decimal, Quantity and compound UnitId SHALL preserve all stored scalar parts and structural identities, including separate authored and normalized decimal representations, and admit each native block before growth. Declared UnitId and shared NodeKey operands retain their admitted identity handles. Compound term storage and its shared metadata have their own leases.
9. **Internal allocation controls.** Internal fixture adapters may inject individual native allocation and cancellation failures to verify exact request sizes and canonical conversion. The public API returns Stop and uses live owners.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-390-AC-1 | `try_clone` returns an equal, independently owned value for zero, a small positive and negative value, and positive and negative values larger than one machine limb; changing or dropping the returned value leaves the source unchanged. Each actual copy reservation is injectable in a crate test: refusal yields `Allocation { requested }`, no copy and an unchanged source, with `requested` equal to that reservation's minimum additional payload bytes. | Test |
| FR-390-AC-2 | The bounded public renderer and internal conversion fixture return `0`, `1`, `-1` and independently supplied large positive and negative decimal literals byte for byte, matching the canonical spelling on success without a leading plus, leading zero or negative zero. The large controls cross multiple internal magnitude limbs. | Test |
| FR-390-AC-3 | At an exact output-byte bound decimal text completes; one byte less returns a TextInputBytes value limit, including the minus sign. Internal checked-length controls distinguish representable over-bound lengths from unrepresentable output count, before output allocation. | Test |
| FR-390-AC-4 | With the same prepared integers and a sufficient bound, injected refusal at every actual decimal scratch or output reservation yields `Allocation { requested }`, no partial output and an unchanged source. Each amount equals the minimum additional payload bytes of the failed request, including multiplication by element size where applicable; a synthetic checked-count overflow yields `usize::MAX`. An independent source inspection confirms that production calls the checked-count calculation tested with synthetic overflow inputs and has no hidden infallible allocation on either fallible route. | Test |
| FR-390-AC-5 | Public checked_copy and to_decimal_text borrow their source, preserve the exact value or spelling, retain actual live allocation bytes and return distinct typed stops. | Test |
| FR-390-AC-6 | For zero, `-7`, `i128::MAX`, `i128::MIN`, `2^127`, `-(2^127 + 1)`, `2^4096` and `-2^4096`, `copy_footprint` returns `limbs` of 0, 0, 0, 0, 4, 4, 129 and 129 with `bytes` four times `limbs`, identically for the original and for a fresh `try_clone` of it. For each, the total bytes and allocation count observed around each actual `try_clone` and `Clone::clone` equal `bytes` and one allocation (none for an inline value). | Test |
| FR-390-AC-7 | Observing only the call, `copy_footprint` and `magnitude_bits` on a freshly copied value perform zero allocations for every AC-6 value, and `magnitude_bits` returns 1, 127, 128, 128, 128, 129 and 4097 for zero, `i128::MAX`, `i128::MIN`, `2^127`, `-(2^127 + 1)`, `2^128` and `2^4096`, for the original and for a fresh copy. | Test |
| FR-390-AC-8 | Decimal conversion returns independently supplied zero, positive, negative, inline and multi-limb literals byte for byte. Internal byte-count and allocation fault controls distinguish actual output size from scratch workspace and native failure. | Test |
| FR-390-AC-9 | Cancellation triggered after conversion scratch admission stops the next bounded action, leaves no partial output, preserves the source and retains the original cause. Storage-denial controls refuse before allocating the denied scratch block. | Test |
| FR-390-AC-10 | Budgeted copies of Rational, Decimal, Quantity and the two UnitId variants preserve every stored part and identity. Storage is admitted before native growth, cancellation is polled during copies, denial leaves no partial copy, and allocator refusal names the exact requested bytes. | Test (TC-966) |

## Status

Specified. Copy footprint and allocation-free bit length are implemented; QSV consumption is pending IR-1149.

## Dependencies

- [FR-389](./FR-389-carry-admitted-structural-identities.md) owns structural node copying; `UnitId` copies retain those shared node handles rather than copying node backing.
- QSV uses these operations for compound-unit terms and remains responsible for caller-owned identity retention, graph admission and canonical encoding. FSL FR-259 owns the compound-unit identity interpretation.
