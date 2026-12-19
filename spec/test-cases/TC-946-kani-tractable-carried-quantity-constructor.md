---
id: TC-946
title: "The carried-quantity constructor matches the owner route and verifies without allocation"
type: TC
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-398
    type: verifies
---
# TC-946: The carried-quantity constructor matches the owner route and verifies without allocation

## Description

Verify the surviving criteria of [FR-398](../functional/FR-398-kani-tractable-carried-quantity-constructor.md) under the bounded-execution contract.

## Test Procedure

- FR-398-AC-1. For `Int[i64::MIN, i64::MAX]`, bindings `i64::MIN`, `i64::MIN + 1`, `-1`, `0`, `1`, `i64::MAX - 1` and `i64::MAX` yield magnitude `n/1`, equal to the owner route. For `Int[-5, 100]`, `-5` and `100` are admitted and `-6` and `101` are `OutsideCarrierDomain` with no quantity.
- FR-398-AC-2. For a `Decimal[lo, hi; smin, smax; mode]` carrier, `(c, s)` yields the exact canonical value `c / 10^s`: `(10, 1)` is `1/1`, `(-5, 1)` is `-1/2`, `(0, 7)` is `0/1` (its normalized scale is 0, so it is admitted even when `smax` is below 7), and `(5000, 2)` in `Decimal[0,100; 0,2]` is admitted as `50/1` although its raw coefficient is outside `[0, 100]`. Membership is judged on the normalized pair: `(10, 3)` in `Decimal[0,100; 0,2]` is admitted as `1/100`; `(1, 3)`, `(10001, 2)` and `(9999, 2)` there are `OutsideCarrierDomain`. In `Decimal[0,100; 2,3]`, which lifts to `smin`, `(1, 0)` is admitted as `1/1` and `(2, 0)` is `OutsideCarrierDomain` (lifted coefficient 200). In `Decimal[-1000,1000; 0,2]`, `lo` and `hi` are admitted and `lo - 1` and `hi + 1` are `OutsideCarrierDomain`. In `Decimal[0,100; 60,70]` and `Decimal[0,100; 128,130]`, whose lifts exceed the native width (the second wraps to zero modulo 2^128), `(1, 0)` is `OutsideCarrierDomain` by sign, `(-1, 0)` is `OutsideCarrierDomain` in `Decimal[-100,0; 60,70]`, and `(0, 0)` is admitted as `0/1` in the first. The binding `(1, 4294967296)` in `Decimal[-1000,1000; 0,2]` and `(1, -1)` in `Decimal[0, 549755813888; 0, 4294967295]` are `OutsideCarrierDomain`.
- FR-398-AC-3. For a `Rational[n1, n2; d1, d2]` carrier, a canonical `(n, d)` inside both ranges yields `n/d` in that order (`(1, 2)` is `1/2`, not `2/1`). `(2, 4)`, `(1, -2)`, `(-1, -2)` and `(0, 2)` are `NonCanonical`, `(1, 0)` and `(0, 0)` are `ZeroDenominator`. In `Rational[2, 5; 3, 7]` each bound is violated alone by a canonical pair: numerator below `n1` by `(1, 4)`, above `n2` by `(6, 7)`, denominator below `d1` by `(3, 2)`, above `d2` by `(2, 9)`; and the four corners `(2, 3)`, `(2, 7)`, `(5, 3)` and `(5, 7)` are admitted.
- FR-398-AC-4. A `Decimal` binding whose canonical numerator or denominator exceeds the native width is `NotRepresentable`: in a carrier that admits it, `(1, 38)` is admitted as `1/10^38`, `(1, 39)` and `(1, 4294967295)` are `NotRepresentable`, and `(2^39, 39)`, whose canonical form is `1/5^39`, is admitted. The decision is by the canonical fraction, not by a fixed scale limit.
- FR-398-AC-5. A binding of one carrier presented with a type of another is `CarrierMismatch`, for each of the six ordered pairs: an `Int` binding against a `Decimal` type and a `Rational` type; a `Decimal` binding against an `Int` type and a `Rational` type; a `Rational` binding against an `Int` type and a `Decimal` type. For the precedence of item 6: a `Decimal` binding `(1, 0)` against `Int[0, 2^127]` is `CarrierMismatch`, not `TypeNotRepresentable`; `Rational[1,5; 2,4]` `(6, 10)` (not canonical, and outside the ranges by its raw and its reduced pair) is `NonCanonical`; `Decimal[0,1; 0,2]` `(1, 39)` (outside the domain and not representable) is `OutsideCarrierDomain`.
- FR-398-AC-6. A type with a bound outside the native width (`Int[0, 2^127]` and `Int[0, 2^128 + 1]`, a `Decimal` with `hi = 2^127` or `2^128 + 1`, a `Rational` with `d2 = 2^127` or `2^128 + 1`) is refused for every binding with `TypeNotRepresentable` (not `OutsideCarrierDomain`), including a binding that the owner's membership admits and a binding that would otherwise be `ZeroDenominator` or `NonCanonical`.
- FR-398-AC-8. Over the boundary set of TC-946, the constructor and the oracle of item 8 agree on admission, magnitude and unit, and the read-out `Quantity` equals the owner's under `Eq`. Bindings of another carrier than the type's are checked only against their literal `CarrierMismatch` and are outside this comparison. Among the rest, the only disagreements are the three intended differences of item 8, each of which the case lists exhaustively and checks against its named refusal.
- FR-398-AC-9. The type system offers no way to build the carrier from a `BoundedQuantityType`, a bare `UnitId` or a `Rational`; each such program fails to compile with `E0308`.
- FR-398-AC-10. For each of `Int`, `Decimal` and `Rational`, a Kani proof with no unwind bound verifies, over all symbolic bindings and all symbolic native-width type bounds, that the constructor equals the independent reference, with a success-reachable cover. A proof over one concrete type, one that does not complete, exhausts memory or lacks the cover is not credited.

## Expected Results

The independent semantic controls in the procedure return the specified exact decisions, values or refusals. Where a case exercises size or storage admission, an admitted exact fit completes and the corresponding denied case returns its applicable typed stop, with no partial completed value and temporary reservations released.

## Status

Current evidence is identified by the executable trace bindings for the criteria above. The former cumulative accounting and notification assertions are retired.
