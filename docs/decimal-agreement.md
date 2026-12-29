# Fixed-scale Decimal agreement

For FR-418-AC-2 and FR-418-AC-9 the owner is the arbitrary-precision
`evaluate_decimal` path. Ordering enters through `order_numbers`. The hidden
`cfg(kani)` module `filament_exact::kani_decimal` exposes the same coefficient
decisions to downstream proofs. Use `coefficient` to read an inline Integer
as an i128. Large storage returns None.

| Entry or step | Selector | Domain | Unwind |
| --- | --- | --- | --- |
| add | add_decision | Two signed 64-bit coefficients widened to i128 | 2 |
| subtract | subtract_decision | Same | 2 |
| negate | negate_decision | Any signed 64-bit coefficient widened to i128 | 2 |
| compare | compare_decision | Two signed 64-bit coefficients at equal scales | 3 |
| in_range | range_decision | Any i128 coefficient and ordered inclusive i64 bounds | 5 |
| Unshifted retention of an already placed coefficient | retention_decision | Any i128 coefficient, unchanged u32 scale, no loss | 5 |

Run one selector at a time, for example
`cargo kani --harness decimal::kani_decimal::add_decision --exact --unwind 2 --solver cadical`.
Keep unwinding assertions enabled. Require every cover to be reachable.

Fixed membership uses the coefficient directly only when the intermediate
scale and both target scales agree. Removing trailing zeros and lifting back
to that scale preserves the coefficient. For a scale interval, a shorter
representation can fit when the retained coefficient exceeds a bound.
Equal retained scales likewise give both ordering operands the same positive
denominator. Other scales still use the aligned comparison.

## Fixed-scale equality proof boundary

The Decimal leaf compares normalized scales and then compares retained coefficients at a common scale. The Verus layer relates successful construction and equality to the canonical coefficient. The public equality route uses the same leaf and preserves the returned decision and typed stops.

## Scale-zero public dispatch

Run the dispatch selectors with `-Z stubbing` and unwind 2, for example
`cargo kani -Z stubbing --harness decimal::kani_decimal::add_dispatch --exact --unwind 2 --solver cadical`.
These are branch witnesses. Only the decision proofs above quantify over
the entire coefficient domain.

| Selector | Public call | Required outcomes |
| --- | --- | --- |
| add_dispatch | evaluate_decimal on 2 + 3 | 5 retained or DecimalOutOfDomain |
| subtract_dispatch | evaluate_decimal on 2 − 3 | −1 retained or DecimalOutOfDomain |
| negate_dispatch | evaluate_decimal on −(2) | −2 retained or DecimalOutOfDomain |
| compare_dispatch | order_numbers on 2 or 4 less than 3 | true and false |

At scale zero the normalized and authored pairs are identical. The arithmetic
fixtures use those pairs and an exact target with lower bound −10. The upper
bound is either the expected result or one less. These scale-zero calls
exercise placement. Each checks the retained pair and absence of loss
on success, and all target fields on refusal.
The arithmetic harnesses fail if they reach scale reduction, rounding,
power, floor division, interval membership, limb allocation or a
heap-backed integer copy. Each replacement panics on entry, so reaching
one is a failed assertion.
The ordering harness likewise fails on entry to the aligned comparator,
so the same-scale witness must select the coefficient comparison.

The dispatch witnesses exercise value admission, placement and typed refusal through the public entry points.

## Scale-two public dispatch

Run each selector separately with unwinding assertions and a 180-second
limit. For example, use
`cargo kani -Z stubbing --harness decimal::kani_decimal::money::add --exact --unwind 3 --solver cadical`.

| Selector under `decimal::kani_decimal::money` | Domain or example | Unwind | Covers |
| --- | --- | --- | --- |
| normalize_two | All integer results from −2⁶⁴ through 2⁶⁴−1 at scale 2 | 4 | 6 |
| add | 1.50 + 1.50 = 3.00 | 3 | 2 |
| subtract | 1.50 − 3.50 = −2.00 | 3 | 2 |
| negate | −(2.00) = −2.00 | 3 | 2 |
| compare | 2.00 or 3.00 less than 2.50 | 2 | 2 |

The input fixtures supply the retained and normalized pairs directly.
Each arithmetic witness calls `evaluate_decimal` with both target scales
fixed at 2. An upper bound at the expected coefficient admits the answer.
One unit lower gives `DecimalOutOfDomain`. The checks cover both stored
pairs, absence of loss on completion, and every target field on refusal.
Ordering through `order_numbers` must compare the retained coefficients
even though the normalized scales differ.

The scale-zero prohibition on floor division would reject a correct
nonzero money result. After retaining the authored pair, Exact builds a
normalized copy by dividing by ten while the remainder is zero and the
scale is positive. Thus 3.00 retains (300, 2) alongside (3, 0). The money
witnesses run real division. Scale reduction during placement, rounding,
power expansion, interval membership and large-integer fallbacks still
fail on entry. The same charging assumptions apply as at scale zero.

`normalize_two` checks the production constructor against Euclidean
division on the full range of results of signed 64-bit addition,
subtraction and negation. Its covers include both endpoints, zero,
a negative multiple of 100, and normalized scales 1 and 2. This proves
the two stored pairs on that domain. The public dispatch examples only
establish the listed paths. No other target scale is covered here.
