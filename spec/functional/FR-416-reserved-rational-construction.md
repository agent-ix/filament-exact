---
id: FR-416
title: "Construct canonical rationals under a caller reservation"
type: FR
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-396
    type: depends_on
---
# FR-416: Construct canonical rationals under a caller reservation

## Description

Normalize rational numerator and denominator through bounded integer primitives with live workspace ownership.

## Behavior

Admit operand magnitude and result occurrence bounds, refuse a zero denominator, and reduce numerator and denominator by their greatest common divisor using admitted scratch. Canonical zero has denominator one, the denominator is positive, and the mathematical result is reduced. Check reduced result dimensions independently. Failure or cancellation releases temporary storage and retains no partial rational. Raw crate-private primitives retain their independent arithmetic controls.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-416-AC-1 | Zero denominators, including `0/0`, return `ZeroDenominator` before any caller hook, allocation or storage reservation; nonzero denominators with zero numerators return exactly `0/1` when admission hooks permit, without allocation or storage reservation. | Test |
| FR-416-AC-2 | For all sign combinations, reduced, unreduced, coprime and large parts, and the inline minimum and adjacent boundaries, the returned parts match an independent mathematical oracle, are coprime, have a positive denominator and preserve the input fraction. The unreserved constructor returns the same canonical values. | Test |
| FR-416-AC-3 | Actual allocated bytes and block counts equal storage admissions by the supplied reservation across gcd, sign normalization and short and multi-digit quotient paths. Refusing each caller admission request in turn stops further requests, returns `Reserve(Denied)` without partial success, releases temporary storage and preserves operands and the reservation's retained cause. An exact byte provision succeeds when the optional hooks permit. | Test |
| FR-416-AC-4 | Allocator errors retain `IntegerReserveError::Allocation { requested }` within `RationalReserveError::Reserve`; zero-denominator and reservation-denial errors remain distinct typed variants. | Test |
| FR-416-AC-5 | ⛔ RETIRED (QSL-4936). Optional work and initialized-length notification hooks are removed from the public seam. FR-418 governs bounded arithmetic, storage and cancellation. | Withdrawn |

## Dependencies

- [FR-396](./FR-396-reservation-charged-integer-entries.md) owns the shared reservation, typed allocation errors and reserved Integer operations.
