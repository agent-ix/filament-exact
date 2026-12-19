---
id: FR-363
title: "Decimal ordering compares values under bounds"
type: FR
relationships:
  - target: ix://agent-ix/filament-exact/FR-362
    type: references
  - target: ix://agent-ix/filament-exact/FR-359
    type: depends_on
---
# FR-363: Decimal ordering compares values under bounds

> **Bounded execution revision:** FR-359, FR-418 and FR-421 supersede ordered accounting and cumulative-limit obligations in this document. Assertions or procedures that require work pricing, charge events or counts, predicted workspace as a semantic value-limit, or cancellation encoded as an accounting denial are retired. The remaining semantic, storage and type obligations remain active under the new typed-stop and admission contracts.

## Description

The kernel SHALL compare exact mathematical Decimal values while admitting retained coefficient bits, digits and scale alignment before computation.

## Behavior

For retained pairs (c1,s1) and (c2,s2), check each coefficient's actual magnitude bits and decimal digits. The raw alignment distance is max(s1,s2) minus min(s1,s2). Admit that distance before comparison. Workspace is independent of semantic operands. Retained representations are preserved, including different scales for equal mathematical values.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-363-AC-1 | Decimal pairs with equal values and different retained scales and signed or zero values at differing scales agree with independent exact rational ordering for every operator. Retained representations remain unchanged. | Test |
| FR-363-AC-2 | ⛔ RETIRED (QSL-4936) — ordered accounting points and totals. | Withdrawn |
| FR-363-AC-3 | Comparing (0,5) >= (0,0) and (100,2) <= (2,0) completes true within actual admitted operand and alignment limits. | Test |
| FR-363-AC-4 | Comparing (1,0) < (1,u32::MAX) with a smaller scale-expansion allowance stops before materializing a scale-alignment power. | Test |
| FR-363-AC-5 | ⛔ RETIRED (QSL-4936) — injection of numbered charge denials. | Withdrawn |
| FR-363-AC-6 | For retained decimals (110,2) and (11,1), compare returns Equal, numeric equality is true, their normalized representations are (11,1), and retained representations are unchanged. | Test |
| FR-363-AC-7 | Both (110,2) < (11,1) and (11,1) < (11,1) complete false; operand size and alignment checks use the authored representations. | Test |

## Dependencies

FR-362 owns exact numeric ordering. FR-359 and FR-418 specify semantic operands and workspace, and FR-421 specifies cancellation. TC-911 verifies Decimal ordering.
