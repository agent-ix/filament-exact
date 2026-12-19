---
id: FR-361
title: "The kernel admits semantic sizes and workspace before large exact work"
type: FR
relationships:
  - target: ix://agent-ix/filament-exact/FR-357
    type: depends_on
  - target: ix://agent-ix/filament-exact/FR-359
    type: depends_on
---
# FR-361: The kernel admits semantic sizes and workspace before large exact work

> **Bounded execution revision:** FR-359, FR-418 and FR-421 supersede ordered accounting and cumulative-limit obligations in this document. Assertions or procedures that require work pricing, charge events or counts, predicted workspace as a semantic value-limit, or cancellation encoded as an accounting denial are retired. The remaining semantic, storage and type obligations remain active under the new typed-stop and admission contracts.

## Description

A kernel operation SHALL check semantic operand bounds, decisive result lower bounds, and separately admitted raw workspace before growing its allocation. A conservative raw upper bound alone does not violate the result's semantic limit.

## Behavior

Large input operands are constructed before the test's measured operation. The operation observes typed value-limit, workspace, physical allocation or cancellation stops, makes no denied allocation and releases its temporary reservation. Integer division and modulus admit workspace before computing exposed members; decimal alignment checks its scale bound before expansion.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-361-AC-1 | Integer multiplication refuses a decisively too-large result before allocating it. | Test |
| FR-361-AC-2 | A subtraction whose actual result fits succeeds with admitted raw workspace; an over-bound operand is refused first. | Test |
| FR-361-AC-3 | Division and modulus refuse an oversized operand or denied workspace before its growth. | Test |
| FR-361-AC-4 | Decimal scale expansion admits exact fit and refuses one-over before constructing a power. | Test |
| FR-361-AC-5 | ⛔ RETIRED (QSL-4936) — predicted raw arithmetic size treated as a semantic limit. | Withdrawn |
| FR-361-AC-6 | Retained Decimal coefficient limits use actual bits and digits, with cheap decisive lower-bound admission before a lift. | Test |
| FR-361-AC-7 | A floor division with admitted operand bits and sufficient workspace returns the independently calculated quotient. | Test |
| FR-361-AC-8 | One below an operand's actual bit length refuses before operand use. | Test |
| FR-361-AC-9 | Decimal multiplication rejects an excessive retained lift before retaining it; zero and fitting retained results are admitted according to actual size. | Test |

## Dependencies

FR-357 defines division semantics. FR-359 defines typed size stops. FR-418 defines operation workspace owners and FR-421 defines cancellation. TC-909 verifies the bounded allocation cases.
