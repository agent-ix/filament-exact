---
id: FR-393
title: Collection membership uses bit identity at float leaves
type: FR
relationships:
  - target: ix://agent-ix/filament-specification/FR-145
    type: implements
---
# FR-393: Collection membership uses bit identity at float leaves

> **Bounded execution revision:** FR-359, FR-418 and FR-421 supersede ordered accounting and cumulative-limit obligations in this document. Assertions or procedures that require work pricing, charge events or counts, predicted workspace as a semantic value-limit, or cancellation encoded as an accounting denial are retired. The remaining semantic, storage and type obligations remain active under the new typed-stop and admission contracts.

## Description

Canonical collection membership SHALL compare float leaves by their complete
width-specific bit identity. This relation serves collection formation,
contains and removeOne. Ordinary float equality is a separate relation, admitted by QSpec FR-149-AC-25.

## Behavior

The membership occurrence-pair walk SHALL retain the existing traversal of
options, composites, unions and collections, pair counts, declaration and
reference checks, and typed malformed-value refusals. At two float leaves of
the same width it SHALL compare every bit, including NaN sign/payload and
signed zero. Different widths SHALL retain the typed value-kind refusal.

The caller SHALL still charge `collection.member-walk` before planning and
`collection.member-test` after a successful plan, with unchanged exact
occurrence/work amounts. A false leaf SHALL NOT short-circuit the remaining
pair traversal. Denied charges SHALL preserve the admitted prefix and return
the original typed incomplete cause without a Boolean result retain.
Ordinary equality admits float operands by IEEE numeric equality (QSpec FR-149-AC-25) through the same planner; membership does not change it.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-393-AC-1 | At both widths identical NaN patterns compare true; changed payload, sign, signaling bit, signed zero and infinity sign compare false. | Test |
| FR-393-AC-2 | Float leaves nested in options and collections use the same membership relation, visiting all occurrence pairs after an unequal leaf. | Test |
| FR-393-AC-3 | Nested float comparisons use membership identity and preserve bitwise distinction including signed zeros and NaN payloads. Bounded cancellation or workspace refusal stops traversal without a result. | Test |
| FR-393-AC-4 | Wrong width and wrong value kind preserve typed membership refusals; ordinary equality plans direct and nested float operands (QSpec FR-149-AC-25). | Test |

## Dependencies

- QSpec FR-145 owns collection membership semantics.
- The existing occurrence-pair planner owns traversal and typed invariant causes.
- The canonical meter owns charge admission and incomplete causes.
