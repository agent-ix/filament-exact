---
id: FR-262
title: "Deep values and value types clone, compare, hash, format and drop"
type: FR
relationships: []
---
# FR-262: Deep values and value types clone, compare, hash, format and drop

## Description

The `filament-exact` kernel SHALL handle a `Value` and a `ValueType` of any depth without growing the native stack with the depth, in clone, equality, hash, debug format and drop. The caller's evaluation of a deep value keeps the id `FR-262` in the repository that owns it.

## Use case

A caller builds a `ValueType` of 100,000 nested `Option`s. Cloning, comparing, hashing, formatting and dropping it run on a 512 KiB thread.

## Behavior

1. **Iterative traits.** `Clone`, `PartialEq`, `Hash`, `Debug` and `Drop` on `Value` and `ValueType` run on an explicit stack.
2. **Shared payload types.** An `Option` value type's payload type and a `Collection` value type's collection type are shared by reference count, not copied. A value nested N levels deep, each level declared with its own type, holds a number of distinct type nodes linear in N.
3. **Iterative fold fixtures.** The crate-internal `ValueType::fold` and `Value::fold` SHALL perform bottom-up folds without using native recursion proportional to input depth. Each callback receives the current node and the results for its immediate children in the defined order, and returns that node's result. A fold visits each node occurrence once; repeated references to the same shared `Arc` payload are visited once for each occurrence. The callback itself need not be stack-safe.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-262-AC-2 | On a thread with a 512 KiB stack, a `ValueType` of 100,000 nested `Option`s around `Boolean` clones, compares equal to its clone, hashes equal to its clone, formats for debug and drops. A `Value` of the same depth compares equal to its clone, and it and its clone drop. | Test (TC-735) |
| FR-262-AC-3 | A `Value` nested N levels deep, alternating `Option` and `Sequence` levels around an `Integer` with each level declared with the type of its depth, holds at least N - 10 and at most 2N distinct `Option` and `Collection` type nodes, and the same value 2N levels deep holds at most twice the nodes of the N-level value plus 2. On a thread with a 512 KiB stack, such a value 100,000 levels deep and its 100,000-deep type are built, the type admits the value, and the type clones, compares equal to its clone, hashes equal to its clone, formats for debug with balanced brackets and drops, as does the value. | Test (TC-735) |
| FR-262-AC-4 | The crate-internal semantic fixture `ValueType::fold` calls its callback in depth-first postorder once per node occurrence. Its child-result slice contains the `Option` payload type, the `Collection` element type, or the `Map` value type in that order (the map key remains metadata on the current node); other type variants have no fold children. The crate-internal `Value::fold` uses one child for a present `Option` and none for an absent one; present `Composite` slots in declaration order; `Union` payloads in declared position order; `Collection` elements in retained order; and `Map` entries in retained order, each key then value. Absent composite slots and absent option payloads are omitted, as are type metadata such as an option's payload type and a map's key type. For both folds, child-result positions correspond to this order, repeated references to a shared `Arc` are visited once per occurrence, and the returned result is the root callback result. Both folds complete over 100,000-deep `ValueType` and `Value` inputs on a thread with a 512 KiB stack using a non-recursive callback. | Test (TC-964) |

## Status

Implemented.

## Dependencies

- None. The caller's behaviour under the same id lives in `agent-ix/filament-spec-language`.
