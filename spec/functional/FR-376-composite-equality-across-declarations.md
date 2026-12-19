---
id: FR-376
title: "Composite values of different declarations are unequal, not a checked-invariant fault"
type: FR
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-369
    type: references
  - target: ix://agent-ix/filament-exact/FR-375
    type: references
  - target: ix://agent-ix/filament-spec-language/FR-359
    type: references
---
# FR-376: Composite values of different declarations are unequal, not a checked-invariant fault

## Description

When the kernel equality plan pairs two composite values whose declaration keys differ, the `filament-exact` kernel SHALL decide that pair as not equal, with no checked-invariant refusal.

A caller may hold a value whose most-specific declaration is a descendant of the declaration a slot names. Two operands of one static type then carry different declarations, and that case is ordinary, not a malformed program. The kernel carries no declaration graph. It decides the pair from the two declaration keys alone. FSL FR-359 (item 4) states the language-level rule and names this requirement as the kernel's part.

## Inputs

- Two admitted values reaching `planned_equality` or the membership comparison `member_equal`, directly or as the payload, field, element or tuple position of another value.

## Outputs

- The Boolean relation or typed stop of FR-375.

## Behavior

1. **Different declarations are unequal.** For a pair `(Composite, Composite)` whose declaration keys are not byte-equal, the pair's result is `false`. The traversal does not descend into the slots of either value. The relation is false when any applicable pair is false. Continue applicable traversal so later semantic refusals remain observable.
2. **The decision is by declaration key, not by shape.** Two composites of different declarations are unequal whatever their slot count and slot contents, including identical slots. The declaration check precedes any slot, text-leaf or reference comparison, so a slot of one declaration is never compared with a slot of another, and a reference pair inside the skipped slots cannot report `foreign_reference`.
3. **Same declaration.** Two composites with the same declaration key and the same slot count are equal exactly when every slot pair is equal, as today.
4. **Faults that remain.** Two composites with the same declaration key and different slot counts are malformed and refuse `CheckedInvariant { cause: ValueKindMismatch }`. A composite paired with a non-composite value, and every other pairing of unlike value variants, refuses `ValueKindMismatch` (FR-369, FR-370-AC-3). Two population values refuse `PopulationPair` (FR-089). Two collections of different kinds refuse `CollectionKindMismatch`.
5. **Inside another value.** The rule applies at every depth: an `Option` payload, a record slot, a collection element and a tuple position that pair two composites of different declarations give `false` for that pair and use the enclosing relation's traversal rules. A union member payload follows the same rule: two unions of one declaration and one member pair their payload positions in order, and a position that pairs two composites of different declarations gives `false` for that pair, visiting no slot. Two unions of one declaration with different members are unequal; two of one member with different payload lengths refuse `ValueKindMismatch`. Two unions of different declarations also refuse `ValueKindMismatch`, not `false`: a union declaration has no descendant, and FSL FR-319-AC-3 makes comparing members of two union declarations a type error, so such a pair never meets in a checked program ([FR-379](./FR-379-carry-a-union-member-and-its-positional-payload-as-a-kernel-value.md)). The `Option` or collection shape itself is compared first, so a `none` against a present payload and two collections of different lengths are decided without reaching the payloads.
6. **Negation.** The caller's `!=` is the Boolean negation of this relation. The kernel exposes no separate inequality.
7. **No ancestry in the kernel.** The kernel treats no declaration as the ancestor of another and never compares a descendant with an ancestor by their shared slots. Whether a value conforms to a slot's declared type is the caller's check (FR-378).

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-376-AC-1 | `planned_equality` on two composites whose declaration keys differ return `false`, and no `Refusal`. The result is the same in either operand order, for operands with equal slots, with different slots and with different slot counts, and for a pair of empty-slot composites. | Test |
| FR-376-AC-2 | For composites with different declaration identities, planned_equality returns false with no slot descent under sufficient admitted workspace. | Test |
| FR-376-AC-3 | A composite pair of different declarations whose slots hold `Reference` values of different universes returns `false` and does not report `foreign_reference`, because the slots are not visited. As a control, two composites of one declaration whose slots hold `Reference` values of those two universes still report `foreign_reference`. | Test |
| FR-376-AC-4 | Two composites with equal declaration keys and equal slots give `true`. Equal declaration keys with a differing slot give `false`. | Test |
| FR-376-AC-5 | A pair of different declarations that sits as the payload of two present `Option`s, in a one-slot record, as the element of two one-element `Sequence`, `Set` and `Bag`, gives `false`, and no refusal. | Test |
| FR-376-AC-6 | A composite against an `Integer`, `Option`, `Collection` or `Reference`, in either order, still refuses `ValueKindMismatch`. Two composites of one declaration key and different slot counts still refuse `ValueKindMismatch`. Two populations still refuse `PopulationPair`. Neither refusal returns a completed Boolean. | Test |
| FR-376-AC-7 | `member_equal` of a composite candidate against a member of a different declaration returns `false`. | Test |
| FR-376-AC-8 | `form` over an `OrderedSet` type whose element type is a declaration P, with occurrences of one composite of declaration C then one of P, completes with the two members in that supply order, charging one membership comparison; the occurrences P then C give P then C; C, P, C give C then P. None refuses `ValueKindMismatch`. An `OrderedSet` is not sorted by the canonical key, so it needs this requirement and not FR-377. | Test |
| FR-376-AC-9 | A union position holding composites of different declarations gives false in both operand orders and skips their reference slots. A two-position payload continues examining its applicable second position after a mismatch in the first. The rule also applies in Options. Same declarations compare slots. A union against an Integer, differing payload heights for the same member, and different union declarations refuse ValueKindMismatch. | Test |

## Status

Implemented.

## Dependencies

- Text that changes with this requirement: the `ValueKindMismatch` row in [FR-369](./FR-369-typed-checked-invariant-causes.md) and FR-369-AC-2, step 4 of [TC-917](../test-cases/TC-917-typed-checked-invariant-causes.md), the module and `plan_pairs` doc comments of `src/equality.rs` ("operands that are not of one type, which a checked program never produces"), and the RT checked-construction control in [FR-277-AC-4](ix://agent-ix/filament-contract-runtime/FR-277), which concerns operands of different static types. The FR-369 sentence that the equality catch-all checks the two-population case before `ValueKindMismatch` stays true.
- The key order for the same pairs is [FR-377](./FR-377-composite-canonical-key-across-declarations.md); the caller-admitted paths that store such values are [FR-378](./FR-378-caller-admitted-values-in-collections-options-and-composites.md).
- The falsifying controls are [TC-924](../test-cases/TC-924-composite-equality-across-declarations.md).
- The language-level statement is FSL FR-359 (item 4 and cross-repo requirement 2).
