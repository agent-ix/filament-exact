---
id: TC-926
title: "Check caller-admitted values in collections, Options and composites"
type: TC
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-378
    type: verifies
---
# TC-926: Check caller-admitted values in collections, Options and composites

## Description

Verify the surviving criteria of [FR-378](../functional/FR-378-caller-admitted-values-in-collections-options-and-composites.md) under the bounded-execution contract.

## Test Procedure

- FR-378-AC-1. `form` and `form_grouped` over an element type `Composite(P)` and one `P` member and one `C` member complete for `Sequence`, `Set`, `Bag` and `OrderedSet`, keep both members unchanged (declaration key and slots), and for `Set` and `OrderedSet` hold two members even with equal shared slots. No collection call tests an occurrence against the element type.
- FR-378-AC-2. Forming a Set of the two caller-admitted descendant composite members preserves both distinct values in canonical key order and counts distinct retained members.
- FR-378-AC-3. `from_admitted(Composite(P), Some(c))` returns an `Option` whose `payload_type()` is `Composite(P)` and whose payload has declaration `C` and its slots unchanged.
- FR-378-AC-4. from_admitted_slots of a declaration whose field is Composite(P) and whose slot holds a C composite keeps the slot unchanged; retained composite equality differs from one with a P composite in that slot.
- FR-378-AC-5. For the same `C` composite at element type `Composite(P)`: `construct_collection` refuses `CollectionElementNotAdmitted`; `form_collection` refuses `Element(index)` `TypeMismatch`; `ValueType::admits` is `false`; `OptionValue::present` refuses `Payload` `TypeMismatch`; `evaluate_record` with that field refuses `DeferredResultNotAdmitted`. A `P` composite is accepted by each.
- FR-378-AC-6. A collection of element type `Composite(C)` is not admitted by `ValueType::admits` at the collection type of element type `Composite(P)`, nor the reverse. A stored collection clones, compares equal to an identical build (`true`), compares unequal to one that differs in a member's declaration (`false`), and drops on the iterative paths of any `Value`.
- FR-378-AC-8. `UnionValue::from_admitted` of a position typed `Composite(P)` and a `C` composite keeps the payload unchanged (declaration `C`, slots unchanged). For that `C` composite `union` refuses `Position(0)` `TypeMismatch` and `evaluate_union` refuses `DeferredResultNotAdmitted`; a `P` composite is accepted by each.

## Expected Results

The independent semantic controls in the procedure return the specified exact decisions, values or refusals. Where a case exercises size or storage admission, an admitted exact fit completes and the corresponding denied case returns its applicable typed stop, with no partial completed value and temporary reservations released.

## Status

Current evidence is identified by the executable trace bindings for the criteria above. The former cumulative accounting and notification assertions are retired.
