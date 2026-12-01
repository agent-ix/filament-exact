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

When a consumer constructs a rational from admitted integers under a memory budget, the exact kernel SHALL expose `Rational::new_reserved` that reduces the fraction using the caller's existing `Reservation` and returns a complete canonical rational or a typed error.

## Inputs

- Borrowed numerator and denominator `Integer` values.
- A mutable caller `Reservation`, including dynamically sized implementations.

## Outputs

- `Result<Rational, RationalReserveError>`.
- `RationalReserveError::ZeroDenominator(ZeroDenominator)` for a zero denominator.
- `RationalReserveError::Reserve(IntegerReserveError)` for caller denial or actual allocator failure, retaining the owner's typed details.

## Behavior

1. If the denominator is zero, then the constructor SHALL return the zero-denominator error before any reservation or allocation, including when the numerator is also zero.
2. If only the numerator is zero, then the constructor SHALL return `0/1` without requesting storage.
3. When the denominator is nonzero, the constructor SHALL return the same mathematical fraction with coprime parts and a positive denominator.
4. When reduction or sign normalization requests storage, the constructor SHALL use the caller's reservation through the reserved Integer operations defined by [FR-396](./FR-396-reservation-charged-integer-entries.md). This includes scratch and temporary blocks even when a result narrows to inline storage. Input reads and inline constants allocate nothing; the constructor does not clone inputs or materialize their lazy `BigInt` images.
5. If reservation or allocation fails, then the constructor SHALL return the typed failure with no partial rational, release its temporary storage and leave the borrowed operands intact. The reservation's prior admissions are not refunded.
6. The constructor SHALL document that it controls allocation admission only. Its caller bounds admitted input sizes, prepays a finite conservative bound for gcd, division and sign work, and preserves and checks the original cancellation handle before and after this synchronous operation. Polling that handle inside `reserve` is a caller option. Allocation-free work has no callback or cancellation guarantee. A reservation can retain the precise denial cause externally because `ReservationDenied` carries no cause.
7. The existing unreserved constructor and arithmetic SHALL retain their public APIs and ordinary behavior. The reserved constructor introduces no meter, numeric ceiling or replacement cancellation handle.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-416-AC-1 | Zero denominators, including `0/0`, return `ZeroDenominator` before any allocation or reservation; nonzero denominators with zero numerators return exactly `0/1` without allocation or reservation. | Test |
| FR-416-AC-2 | For all sign combinations, reduced, unreduced, coprime and large parts, and the inline minimum and adjacent boundaries, the returned parts match an independent mathematical oracle, are coprime, have a positive denominator and preserve the input fraction. The unreserved constructor returns the same canonical values. | Test |
| FR-416-AC-3 | Actual allocated bytes and block counts equal those admitted by the supplied reservation across gcd, sign normalization and short and multi-digit quotient paths. Refusing each request in turn stops further requests, returns `Reserve(Denied)` without partial success, releases temporary storage and preserves operands and the reservation's retained cause. An exact byte provision succeeds. | Test |
| FR-416-AC-4 | Allocator errors retain `IntegerReserveError::Allocation { requested }` within `RationalReserveError::Reserve`; zero-denominator and reservation-denial errors remain distinct typed variants. | Test |
| FR-416-AC-5 | Public documentation states caller input-size, prepaid finite-work and original cancellation responsibilities, the absence of allocation-free cancellation callbacks, and external retention of denial causes. The constructor uses reserved owner arithmetic for every allocation and does not change existing unreserved routes. | Inspection |

## Dependencies

- [FR-396](./FR-396-reservation-charged-integer-entries.md) owns the shared reservation, typed allocation errors and reserved Integer operations.
