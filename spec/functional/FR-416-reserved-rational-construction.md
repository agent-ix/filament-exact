---
id: FR-416
title: "Construct canonical rationals under value bounds"
type: FR
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-396
    type: depends_on
---
# FR-416: Construct canonical rationals under value bounds

## Description

Normalize rational numerator and denominator through bounded integer primitives.

## Behavior

Admit operand magnitude and result occurrence bounds, refuse a zero denominator, and reduce numerator and denominator by their greatest common divisor using admitted scratch. Canonical zero has denominator one, the denominator is positive, and the mathematical result is reduced. Check reduced result dimensions independently. Failure or cancellation releases temporary storage and retains no partial rational. Raw crate-private primitives retain their independent arithmetic controls.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-416-AC-1 | Zero denominators, including `0/0`, return a zero-denominator error. A zero numerator and a nonzero denominator yield `0/1` without allocating. | Test |
| FR-416-AC-2 | For all sign combinations, reduced, unreduced, coprime and large parts, and the inline minimum and adjacent boundaries, the returned parts match an independent mathematical oracle, are coprime, have a positive denominator and preserve the input fraction. The internal arithmetic route gives the same canonical values. | Test |
| FR-416-AC-3 | Withdrawn. | Withdrawn |
| FR-416-AC-4 | Allocation errors preserve the requested bytes and remain distinct from zero-denominator and observed cancellation errors. | Test |
| FR-416-AC-5 | Withdrawn. | Withdrawn |

## Dependencies

- [FR-396](./FR-396-reservation-charged-integer-entries.md) owns integer arithmetic and typed allocation errors.
