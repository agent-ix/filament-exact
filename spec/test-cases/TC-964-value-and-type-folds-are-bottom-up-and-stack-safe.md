---
id: TC-964
title: "Value and value-type folds preserve child context and handle deep inputs"
type: TC
relationships:
  - target: ix://agent-ix/filament-exact/FR-262
    type: verifies
---
# TC-964: Value and value-type folds preserve child context and handle deep inputs

## Description

Verify that `ValueType::fold` and `Value::fold` use iterative bottom-up
traversal, expose immediate child results in the defined order, visit each
occurrence once, return the root result, and complete for deep values on a
small stack.

Scope: FR-262-AC-4.

## Test Procedure

1. Fold a `ValueType` tree containing nested `Option` and `Collection` types
   and a `Map` whose key is a leaf type and whose value is nested. In the
   callback, record the current variant and ordered child-result slice.
2. Fold `Value` fixtures for: an absent and a present `Option`; a
   `Composite` with present and absent slots; a `Union` with multiple
   payload positions; a `Collection` with multiple retained elements; and a
   `Map` with multiple entries whose keys and values are distinguishable.
   Reuse one `Arc`-backed child in two positions of a composite or collection.
3. Build a 100,000-deep `ValueType` by nesting `Option`s around `Boolean`
   and a matching 100,000-deep `Value` by nesting present `Option` payloads.
   Run both folds on threads with 512 KiB stacks. The callback returns one
   plus the sum of its child results and does not recurse.

The public callbacks have the forms
`ValueType::fold<T>(&self, FnMut(&ValueType, &[T]) -> T)` and
`Value::fold<T>(&self, FnMut(&Value, &[T]) -> T)`. The current-node argument
provides the variant and its metadata; child-result positions correspond to
the child order below. `ValueType` visits an option payload, collection
element or map value type as its only child; a map's leaf key type stays
metadata. `Value` visits a present option payload; present composite slots
in declaration order; union payloads in declared position order; collection
elements in retained order; and each retained map entry's key then value.
Absent option payloads and absent composite slots are omitted. Scalar
variants have no fold children. Type metadata carried inside a `Value`,
including option payload types and map key types, is not traversed by
`Value::fold`.

Tag the tests `#[trace("TC-964", "FR-262-AC-4")]`.

## Expected Results

- Step 1 calls each callback after its child callbacks. The option and
  collection child summaries appear in their single child positions. For a
  map type, only its value-type summary appears; the key remains visible on
  the map node and does not appear as a child result. Each fold returns the
  summary for its root type.
- Step 2 gives the absent option and absent composite slot no child result.
  Present option, composite, union, collection and map summaries use the
  exact listed order. Map results alternate key then value for each entry.
  The shared child is visited once for each of its two occurrences, and the
  root result is the root callback's result.
- Step 3 completes without stack overflow on either 512 KiB thread. Each
  callback runs once per node occurrence, and each root result is 100,001.
