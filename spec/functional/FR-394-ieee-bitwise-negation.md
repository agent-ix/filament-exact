---
id: FR-394
title: IEEE negation flips only the sign bit
type: FR
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-specification/FR-148
    type: implements
---
# FR-394: IEEE negation flips only the sign bit

> **Bounded execution revision:** FR-359, FR-418 and FR-421 supersede ordered accounting and cumulative-limit obligations in this document. Assertions or procedures that require work pricing, charge events or counts, predicted workspace as a semantic value-limit, or cancellation encoded as an accounting denial are retired. The remaining semantic, storage and type obligations remain active under the new typed-stop and admission contracts.

## Description

When evaluating negation of a binary32 or binary64 IEEE value, the exact kernel SHALL
return a value of the same width whose bits differ from the operand only
at the sign bit.

## Inputs

- One `IeeeValue` of width `Binary32` or `Binary64`.
- A selected `RoundingMode`, including `Exact`.
- The caller's mutable `Meter`.

## Outputs

- A public `IeeeOperation::Negate` evaluated through `evaluate_ieee`, with a
  completed `IeeeResult` carrying the result value, empty flags and the selected
  width and rounding provenance.
- If the meter denies a charge, its original `Incomplete` outcome, with no
  completed bits or flags.

## Behavior

1. The kernel SHALL expose unary `Negate` in the public IEEE operation and
   operation-kind vocabularies and evaluate it for either supported width.
2. The kernel SHALL flip only bit 31 for binary32 or bit 63 for binary64.
   The kernel SHALL preserve all exponent and fraction bits, including the NaN payload
   and quiet/signaling bit. Positive and negative zero and infinity therefore
   exchange signs; a signaling NaN remains signaling.
3. The kernel SHALL complete negation under every selected rounding mode,
   including strict `Exact`, without rounding, refusal or IEEE exception flags.
   The completed result SHALL retain the selected rounding provenance.
4. The kernel SHALL charge the supplied meter at `ieee.operands` with
   `IntegerBits` equal to the source width and `ValueOccurrences` equal to one,
   followed by `ieee.result-retain` with one `ResultUnits`.
   Each admitted point SHALL consume one `WorkUnits`; no intermediate, rounding or other charge
   point belongs to negation.
5. If either charge is denied, then the kernel SHALL return `Incomplete` with
   the meter's denial details and only the prior admitted charge prefix.
   The kernel SHALL expose no completed result on that path.

The language-level behavior and vectors are specified by
[QSpec FR-148-AC-11](ix://agent-ix/filament-specification/FR-148) and
[QSpec FR-148-AC-13](ix://agent-ix/filament-specification/FR-148). This requirement
owns the kernel operation and its native meter effects; it does not define a
new source-language operation identity.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-394-AC-1 | Negating each binary32 and binary64 bit pattern in QSpec FR-148-AC-11 through evaluate_ieee returns the same width with only the sign bit toggled. Negating twice reproduces all original bits, including NaN signaling bits and payloads. | Test |
| FR-394-AC-2 | For every rounding mode selected by [QSpec FR-148-AC-11](ix://agent-ix/filament-specification/FR-148), including strict `Exact`, public negation of the referenced patterns completes with the AC-1 sign-bit result, empty flags and provenance recording that mode and the input width. No mode causes a refusal or quiets a signaling NaN. | Test |
| FR-394-AC-3 | With actual source-width bits and one value occurrence admitted, binary32 negation maps 0x40000000 to 0xc0000000 and analogous binary64 patterns toggle their sign bit without numeric conversion. | Test |
| FR-394-AC-4 | A binary32 negation under integer_bits=31 or value_occurrences=0 returns ValueLimit with no returned bits. Entry cancellation returns its typed cancelled stop. | Test |

## Dependencies

- [QSpec FR-148](ix://agent-ix/filament-specification/FR-148) owns the language's
  binary32 and binary64 negate semantics and its acceptance criteria 11 and 13.
- The existing [FR-366](./FR-366-ieee-exceptional-value-semantics.md) describes
  IEEE exceptional-value bit behavior in the kernel.
