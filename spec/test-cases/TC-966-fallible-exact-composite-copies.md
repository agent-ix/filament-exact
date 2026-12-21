---
id: TC-966
title: "Fallible budgeted copies of exact composite values"
type: TC
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-390
    type: verifies
---
# TC-966: Fallible budgeted copies of exact composite values

## Description

Verify [FR-390-AC-10](../functional/FR-390-fallible-integer-copy-and-decimal-output.md)
through bounded public scalar copies and the internal composite native-allocation fault-injection fixture.

## Test Procedure

1. Prepare positive and negative multi-limb integer parts, a reduced Rational,
   a Decimal whose authored and normalized coefficient/scale pairs differ,
   a Quantity containing those values, a declared UnitId and a compound UnitId
   with ordered terms and both inline and multi-limb exponents.
2. Use an all-admitting `IntegerDecimalBudget` recorder to copy each value.
   Compare the Rational's parts, both Decimal representations, Quantity
   magnitude and unit, and UnitId domain and ordered terms with the source.
   Assert every recorded work and storage request occurs before its associated
   operation; compound UnitId storage admits the term array and the shared metadata block;
   each copied Integer retains its own exact limb bytes. Declared NodeKeys
   remain the same admitted identities and do not request identity backing.
3. For each copy, deny each observed work request and storage request in turn.
   Assert `IntegerReserveError::Denied`, no returned value, no request after the
   denial and an unchanged source. Run an all-admitting copy after each refusal
   to show the source remains usable.
4. In the crate-internal native Integer copy seam, admit a multi-limb copy's
   exact `copy_footprint().bytes`, inject `IntegerCopyError::Allocation` at the
   native copy step, and assert the budgeted-copy result is exactly
   `IntegerReserveError::Allocation { requested }` with that same amount. The
   denied native allocation makes no later request and leaves the source
   unchanged; composite callers propagate that typed Integer error unchanged.
5. Check inline-only fields and a declared UnitId make no storage request.
   Keep caller-retained node ownership and shared identity backing outside the native copy reservation record; the newly allocated shared metadata is included. Confirm that reservations do not alter retained-length
   accounting.

## Expected Results

1. Copies preserve every stored representation, term order and node identity.
   Decimal copying does not normalize either representation a second time;
   Quantity and UnitId copying performs no validation or reconstruction.
2. Every work/storage denial returns the typed denial before the refused
   operation, with no partial result and no later request. The source remains
   unchanged and a subsequent admitted copy succeeds.
3. An injected native-copy allocation refusal becomes
   `IntegerReserveError::Allocation { requested }` with the exact admitted
   byte amount; it is not changed to `Denied` by the composite-copy boundary.
4. Storage request sizes are exactly the underlying Integer limb block sizes
   and compound term-array and owner metadata byte sizes; declared NodeKey backing is not copied.
   These physical requests remain distinct from FR-379 retained-length values.
