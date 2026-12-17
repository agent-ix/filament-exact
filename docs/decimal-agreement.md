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

## Public dispatch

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

Accounting is outside the claim. Arithmetic assumes successful operand,
plan and retention charging. The stand-in plan sizes are used only for
rounding charges, and entering rounding fails the proof. Ordering assumes
successful operand and arithmetic charging. Both routes use permitting
funding. No proof here establishes the budget, allocation behavior, funding
callback sequence, or agreement of generated code with these decisions.
