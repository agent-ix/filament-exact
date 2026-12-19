---
id: TC-968
title: "Checked small-integer collection construction"
type: TC
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-418
    type: verifies
---
# TC-968: Checked small-integer collection construction

> **Bounded execution revision:** FR-359, FR-418 and FR-421 supersede ordered accounting and cumulative-limit obligations in this document. Assertions or procedures that require work pricing, charge events or counts, predicted workspace as a semantic value-limit, or cancellation encoded as an accounting denial are retired. The remaining semantic, storage and type obligations remain active under the new typed-stop and admission contracts.

## Description

Verify [FR-418-AC-14](../functional/FR-418-caller-funded-value-operations.md)
against `from_admitted_small_ints` and the ordinary `form_collection` path.
The specialized constructor receives already evaluated `i64` values; it must
still validate each against the declared integer type before semantic Meter
charges. Its collection value uses the ordinary `ValueArc` and deferred-drop
owner.

## Test Procedure

1. For Sequence, Set, Bag and OrderedSet with `Integer` elements and bound
   `[0, 3]`, compare the specialized constructor with `form_collection` on
   empty, singleton, exactly-at-bound, one-over-bound, and duplicate inputs.
   Compare completed values, collection kind and bound, element order,
   multiplicity, outcome/refusal, and Meter admission count. With
   `test-support`, compare the full admitted charge records in order,
   including amount and first incomplete charge.
2. Assert the exact canonical result for `[2, 1, 2]`: Sequence retains
   `[2, 1, 2]`; OrderedSet retains `[2, 1]`; Set stores `[1, 2]`; Bag stores
   `[1, 2, 2]`.
3. With `Int[-2, 2]`, supply `[0, 3]`. Assert a `TypeMismatch` at
   `Element(1)` and zero Meter admissions. Also check a non-integer declared
   element type refuses the first nonempty input at `Element(0)`.
4. For each collection kind, run duplicate input across increasing
   `work_units`, `value_occurrences` and `result_units` limits. Exercise the
   first membership walk/test for the non-sequence kinds; additionally, for
   Set input `[3, 1, 2]`, retain two distinct members before the final
   candidate and stop at the walk then test of its second comparison. Also
   exercise the bound charge, result retention, and a fully admitted control.
   Compare the returned first `Incomplete` and admitted charge prefix with
   `form_collection`.
5. For Set and OrderedSet, use `[1, 1, 2, 3]` with maximum three and assert
   the cardinality check counts three distinct members. For Sequence and Bag,
   use the same input and assert it counts four occurrences and refuses above
   the maximum.
6. Separately prove the input used for Kani operation agreement. Run
   `cargo kani --harness collection::sequence_proofs::sequence_2 --exact --unwind 3 --solver cadical`.
   Repeat for `sequence_4` with unwind 5 and `sequence_8` with unwind 9.
   Each harness selects an arbitrary array of full-width `i64` values and
   every active length from zero through the capacity. Construct the public
   Sequence with an unrestricted Integer type, bound from zero through the
   capacity and a fresh maximum Meter. Keep both owners alive and compare
   each value against the same prefix. This claim excludes cleanup, refusal
   paths and other collection kinds.

## Expected Results

1. For every tested input and kind, the constructor and ordinary path return
   the same canonical value or typed outcome and produce the same Meter
   admission sequence.
2. The four kinds retain the stated order and multiplicity for `[2, 1, 2]`.
3. A wrong declared type or out-of-interval integer returns the first exact
   `ConstructionRefusal` before any Meter charge.
4. Every limited Meter stops at the same first charge with the same typed
   `Incomplete` and admitted prefix as ordinary construction.
5. Unique collections bound distinct members; Sequence and Bag bound
   occurrences.
6. Kani verifies completion and the same kind, element type, cardinality
   bound, occurrence count, length and integer at each position for both
   values. Empty, full and repeated-element covers all succeed. The helper
   is available only under `cfg(kani)` for agreement proofs.
