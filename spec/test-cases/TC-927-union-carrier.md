---
id: TC-927
title: "Check the kernel union carrier"
type: TC
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-379
    type: verifies
---
# TC-927: Check the kernel union carrier

## Description

Verify the surviving criteria of [FR-379](../functional/FR-379-carry-a-union-member-and-its-positional-payload-as-a-kernel-value.md) under the bounded-execution contract.

## Test Procedure

- FR-379-AC-1. A nullary member has an occurrence count of 1 and a two-position member over two integers has 3. The value reports its declaration, `VariantId`, identifier and payload in position order. `ValueType::Composite` of its declaration admits it, `Composite` of another declaration and `Integer` do not.
- FR-379-AC-2. `union` refuses an arity of 0 against 1 supplied and 2 against 1 supplied with `Value` `WrongArity`, and a `Boolean` at an `Integer` position with `Position(0)` `TypeMismatch`.
- FR-379-AC-3. evaluate_union stops on the first undefined argument and evaluates no later argument. A completed Boolean at an Integer position refuses DeferredResultNotAdmitted. A completed evaluation retains arguments in source order; an over-bound retained occurrence total stops without a union value.
- FR-379-AC-4. Unions of one declaration and member with equal payloads are equal. Differing payload positions or members yield false.
- FR-379-AC-5. A union against a union of another declaration, an enum member and a composite refuses `ValueKindMismatch` in `plan_equality` and gives `None` from `compare_keys`. One member with payload lengths 1 and 2 refuses `ValueKindMismatch` and gives `None`.
- FR-379-AC-6. Members `Alpha` and `Zulu` of one declaration order by identifier regardless of their payloads; one member orders by the payload positions in order. Declaration order does not reach the within-declaration order. The member `Alpha` of another union declaration is a different `VariantId`: `ValueType::Composite` of the first declaration refuses it, and `compare_keys` between the two unions gives `None` rather than ordering or equating them by their matching identifier.
- FR-379-AC-7. `Set`, `Bag`, `OrderedSet` and `Sequence` over four unions, from a supply order and its reverse, hold the stated elements. A union with an IEEE payload has no `compare_keys` key, forms through `form_grouped` for a `Set` with distinct payloads in totalOrder membership-key order from either supply order (QSpec FR-144-AC-6, FR-144-AC-25, FR-149-AC-26), `form` merges an identical pair to one member, and a `Sequence` keeps every occurrence.
- FR-379-AC-8. Clone, equality, key comparison, `Debug` and drop of a union nested ten thousand levels complete on a 512 KiB stack, a mixed union, composite and collection nest does the same, storage grows linearly with depth, and a shared child counts each occurrence.
- FR-379-AC-9. A present `Option` of declared type `Composite(K)` over a union of declaration `K` is admitted, two such `Option` values with equal unions are equal and with different members are not, and they compare by the key of the union.

## Expected Results

The independent semantic controls in the procedure return the specified exact decisions, values or refusals. Where a case exercises size or storage admission, an admitted exact fit completes and the corresponding denied case returns its applicable typed stop, with no partial completed value and temporary reservations released.

## Status

Current evidence is identified by the executable trace bindings for the criteria above. The former cumulative accounting and notification assertions are retired.
