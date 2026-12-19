---
id: FR-378
title: "Collections, Options and composites hold values the caller admitted by conformance"
type: FR
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-376
    type: depends_on
  - target: ix://agent-ix/filament-exact/FR-377
    type: depends_on
  - target: ix://agent-ix/filament-exact/FR-369
    type: references
  - target: ix://agent-ix/filament-spec-language/FR-359
    type: references
---
# FR-378: Collections, Options and composites hold values the caller admitted by conformance

> **Bounded execution revision:** FR-359, FR-418 and FR-421 supersede ordered accounting and cumulative-limit obligations in this document. Assertions or procedures that require work pricing, charge events or counts, predicted workspace as a semantic value-limit, or cancellation encoded as an accounting denial are retired. The remaining semantic, storage and type obligations remain active under the new typed-stop and admission contracts.

## Description

Where a caller has admitted a composite element, payload or slot by conformance with knowledge the kernel does not hold (which declaration conforms to which), the `filament-exact` kernel SHALL store that value unchanged when the caller builds a collection with `form` or `form_grouped`, an `Option` with `OptionValue::from_admitted`, or a composite with `from_admitted_slots`.

The kernel has no declaration graph and takes none, so these existing caller-admitted paths are the sanctioned ones and no new constructor is added. The kernel's exact constructors and `ValueType::checked_admits` stay exact. FSL FR-359 (items 5 and 8 and cross-repo requirement 3) states the language-level need.

## Inputs

- A `CollectionType` whose element type is the slot's declared type, and occurrences the caller has already admitted and charged `collection.element` for.
- For an `Option`, the declared payload `ValueType` and a payload the caller has admitted.
- For a composite, a declaration key and slots the caller has admitted.

## Outputs

- A `Value::Collection` whose `collection_type` is the declared type, whose members are the supplied values unchanged, ordered as FR-376 and FR-377 state.
- A `Value::Option` whose payload type is the declared type and whose payload is the supplied value unchanged.
- A composite whose slots are the supplied values unchanged.

## Behavior

1. Collections constructed through `form` and `form_grouped` retain caller-admitted conforming occurrences. Their declared element type remains unchanged, including a descendant declaration stored in an ancestor-typed slot. Admit each payload's semantic dimensions and the source, grouping and retention workspace before publication.
2. `OptionValue::construct_admitted` retains a caller-admitted payload and its declared payload type under the same bounds and live storage. `OptionValue::construct` instead checks exact kernel membership. Both paths check the result occurrences and transfer retained ownership.
3. `from_admitted_slots` and `UnionValue::construct_admitted` retain caller-admitted slots or positions, preserving descendant declaration identities. They admit source slots, nested payload bounds and total occurrences before result allocation. Deferred exact evaluators check kernel membership independently.
4. Exact checked collection and value constructors preserve the originating typed semantic refusal. Caller-admitted paths preserve the supplied values without a repeated schema-conformance decision. Cancellation and physical failure publish no partial value.
5. Canonical key grouping, equality and retained collection cardinality continue using the actual stored declaration identities, not a caller's ancestor declaration.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-378-AC-1 | `form` and `form_grouped` over an element type `Composite(P)` and one `P` member and one `C` member complete for `Sequence`, `Set`, `Bag` and `OrderedSet`, keep both members unchanged (declaration key and slots), and for `Set` and `OrderedSet` hold two members even with equal shared slots. No collection call tests an occurrence against the element type. | Test |
| FR-378-AC-2 | Forming a Set of the two caller-admitted descendant composite members preserves both distinct values in canonical key order and counts distinct retained members. | Test |
| FR-378-AC-3 | `OptionValue::construct_admitted(Composite(P), Some(c), bounds, storage)` returns an `Option` whose `payload_type()` is `Composite(P)` and whose payload has declaration `C` and its slots unchanged. | Test |
| FR-378-AC-4 | from_admitted_slots of a declaration whose field is Composite(P) and whose slot holds a C composite keeps the slot unchanged; retained composite equality differs from one with a P composite in that slot. | Test |
| FR-378-AC-5 | For the same `C` composite at element type `Composite(P)`: `construct_collection` refuses `CollectionElementNotAdmitted`; `form_collection` refuses `Element(index)` `TypeMismatch`; `ValueType::checked_admits` is `false`; `OptionValue::construct` refuses `Payload` `TypeMismatch`; `evaluate_record` with that field refuses `DeferredResultNotAdmitted`. A `P` composite is accepted by each. | Test |
| FR-378-AC-6 | A collection of element type `Composite(C)` is not admitted by `ValueType::checked_admits` at the collection type of element type `Composite(P)`, nor the reverse. A bounded copy of a stored collection preserves its shared admitted owner, compares equal to an identical build (`true`), compares unequal to one that differs in a member's declaration (`false`), and drops on the iterative paths of any `Value`. | Test |
| FR-378-AC-7 | The bounded public admission and caller-admitted construction APIs distinguish their semantic authority and failure outcomes in their documentation. | Inspection |
| FR-378-AC-8 | `UnionValue::construct_admitted` of a position typed `Composite(P)` and a `C` composite keeps the payload unchanged (declaration `C`, slots unchanged). For that `C` composite the internal exact union check refuses `Position(0)` `TypeMismatch` and `evaluate_union` refuses `DeferredResultNotAdmitted`; a `P` composite is accepted by each. | Test |

## Status

Implemented. The slice changed documentation and added tests, and added no constructor.

## Dependencies

- Equality and key order of the held members are [FR-376](./FR-376-composite-equality-across-declarations.md) and [FR-377](./FR-377-composite-canonical-key-across-declarations.md); the closed cause set is [FR-369](./FR-369-typed-checked-invariant-causes.md).
- Text that changes with this requirement: the doc comments on the items in Behavior 8. No existing FR or AC text changes.
- The falsifying controls are [TC-926](../test-cases/TC-926-caller-admitted-values-in-collections-options-and-composites.md).
- FSL FR-359 requirement 3 asked for an environment-taking collection constructor; this requirement shows `form` already provides the caller-admitted path and asks for none.
