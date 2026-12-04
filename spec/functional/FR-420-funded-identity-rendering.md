---
id: FR-420
title: "Caller-funded original NodeKey and EffectiveId rendering"
type: FR
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-418
    type: depends_on
  - target: ix://agent-ix/filament-exact/FR-419
    type: depends_on
  - target: ix://agent-ix/filament-exact/FR-413
    type: references
---
# FR-420: Caller-funded original NodeKey and EffectiveId rendering

## Description

The kernel SHALL expose `NodeKey` Display, `NodeKey` Debug and `EffectiveId` Debug rendering under the caller's funding. The rendering SHALL run the original rendering core, admitting its private traversal, worklist and output storage before each native action in the order of [FR-419](./FR-419-funded-step-order.md).

## Inputs

A borrowed `NodeKey` or `EffectiveId`, and one mutable caller capability that admits `ValueFundingRequest` events.

## Outputs

The rendered `String`, or the original typed caller refusal, a native capacity failure, or an allocator failure.

## Behavior

1. When every request is admitted, the rendered bytes SHALL equal ordinary Display or Debug exactly, including punctuation, owner order, escaping and wrappers.
2. The ordinary Display and Debug implementations SHALL run the same core with no admission, so no second renderer, reconstructed identity or new counter exists.
3. The kernel SHALL request Work before each pending-worklist pop. Before each worklist push it SHALL request Work, then the actual newly initialized length, then, when the block grows, the full next block. Before each output write it SHALL request the actual newly initialized length, then, when the output block grows, the work of copying its prefix and the full next block, then the work of the copy itself, after the allocation and before the write.
4. If the caller refuses a request, then the kernel SHALL return that original error before the denied action, with no later request and no partial product.
5. A native allocation failure after admission SHALL return `Allocation` with the requested bytes, distinct from `Capacity` and from a caller refusal.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-420-AC-1 | With every request admitted, funded NodeKey Display and Debug and EffectiveId Debug bytes equal the ordinary forms for shallow and nested paths (including text needing Debug escaping) and multi-owner identities. | Test |
| FR-420-AC-2 | Denying each recorded event returns the same original error, makes no later request, and yields no output. | Test |
| FR-420-AC-3 | Zero and measured N-1/N/N+1 grants, and cancellation at several prefixes through the caller's ledger, leave the consumed prefix exact. No grant is derived from input size. | Test |
| FR-420-AC-4 | A genuine native allocation failure returns `Allocation` with the requested bytes, distinct from `Capacity` and from a caller refusal of the block request, which returns the caller's original error before the allocation. Denial before a worklist growth prevents that growth. | Test |
| FR-420-AC-5 | Ordinary rendering is unchanged and shares the core with the funded route. Deeply nested keys render on a small stack. | Test |

## Dependencies

[FR-418](./FR-418-caller-funded-value-operations.md) owns the funding request vocabulary, [FR-419](./FR-419-funded-step-order.md) the step order and [FR-413](./FR-413-node-key-text-and-json-wire-form.md) the NodeKey identity.
