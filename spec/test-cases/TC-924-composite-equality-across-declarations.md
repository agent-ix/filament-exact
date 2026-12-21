---
id: TC-924
title: "Check equality of composite values across declarations"
type: TC
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-376
    type: verifies
---
# TC-924: Check equality of composite values across declarations

## Description

Verify the surviving criteria of [FR-376](../functional/FR-376-composite-equality-across-declarations.md) under the bounded-execution contract.

## Test Procedure

- FR-376-AC-1. `planned_equality` on two composites whose declaration keys differ return `false`, and no `Refusal`. The result is the same in either operand order, for operands with equal slots, with different slots and with different slot counts, and for a pair of empty-slot composites.
- FR-376-AC-2. For composites with different declaration identities, planned_equality returns false with no slot descent under sufficient admitted workspace.
- FR-376-AC-3. A composite pair of different declarations whose slots hold `Reference` values of different universes returns `false` and does not report `foreign_reference`, because the slots are not visited. As a control, two composites of one declaration whose slots hold `Reference` values of those two universes still report `foreign_reference`.
- FR-376-AC-4. Two composites with equal declaration keys and equal slots give `true`. Equal declaration keys with a differing slot give `false`.
- FR-376-AC-5. A pair of different declarations that sits as the payload of two present `Option`s, in a one-slot record, as the element of two one-element `Sequence`, `Set` and `Bag`, gives `false`, and no refusal.
- FR-376-AC-6. A composite against an `Integer`, `Option`, `Collection` or `Reference`, in either order, still refuses `ValueKindMismatch`. Two composites of one declaration key and different slot counts still refuse `ValueKindMismatch`. Two populations still refuse `PopulationPair`. Neither refusal returns a completed Boolean.
- FR-376-AC-7. `member_equal` of a composite candidate against a member of a different declaration returns `false`.
- FR-376-AC-8. `form` over an `OrderedSet` type whose element type is a declaration P, with occurrences of one composite of declaration C then one of P, completes with the two members in that supply order, charging one membership comparison; the occurrences P then C give P then C; C, P, C give C then P. None refuses `ValueKindMismatch`. An `OrderedSet` is not sorted by the canonical key, so it needs this requirement and not FR-377.
- FR-376-AC-9. A union position holding composites of different declarations gives false in both operand orders and skips their reference slots. A two-position payload continues examining its applicable second position after a mismatch in the first. The rule also applies in Options. Same declarations compare slots. A union against an Integer, differing payload heights for the same member, and different union declarations refuse ValueKindMismatch.

## Expected Results

The independent semantic controls in the procedure return the specified exact decisions, values or refusals. Where a case exercises size or storage admission, an admitted exact fit completes and the corresponding denied case returns its applicable typed stop, with no partial completed value and temporary reservations released.

## Status

Current evidence is identified by the executable trace bindings for the criteria above. The former cumulative accounting and notification assertions are retired.
