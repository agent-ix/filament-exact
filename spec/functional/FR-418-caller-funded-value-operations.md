---
id: FR-418
title: "Caller-funded value operations"
type: FR
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-410
    type: depends_on
  - target: ix://agent-ix/filament-exact/FR-262
    type: references
  - target: ix://agent-ix/filament-exact/FR-391
    type: references
---
# FR-418: Caller-funded value operations

## Description

The kernel SHALL expose caller-funded canonical value-key comparison and exact value-type membership and retained-type equality through the existing operation owners, retaining their legacy results and relation when every request is admitted.

## Inputs

Borrowed values and declared types, and one mutable caller callback admitting mechanical work and storage requests. The callback owns the work entitlement, its consumed prefix, effective ceilings and cancellation handle.

## Outputs

The canonical `Option<Ordering>` or membership `bool`, or the original typed caller refusal, a native capacity failure, or an allocator failure.

## Behavior

1. Before traversing a pending child, comparing borrowed input components or performing a bounded arithmetic step, the kernel SHALL request mechanical work from the supplied callback.
2. Before each native storage request, the kernel SHALL check its count and layout and request the actual block bytes from the supplied callback.
3. If the callback refuses a request, then the kernel SHALL return that original typed refusal without further admission requests or execution of the denied operation.
4. The kernel SHALL use the caller's callback throughout nested map sorting, retained type equality and numeric or structural leaves without creating an allowance, resetting a consumed prefix or reconciling a private counter.
5. The legacy entrypoints SHALL execute the same operation implementation with permitting admission.
6. The kernel SHALL distinguish impossible count/layout capacity from allocator failure after successful policy admission.
7. The funded operations SHALL use bounded native call-stack depth for nested values and types.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-418-AC-1 | All-permit funded key comparison matches legacy results for nested maps with reordered entries, numeric leaves, unlike variants, ordinary Float values without keys, and Float map keys with signed-zero bit identity. Funded membership matches legacy first-failure results for valid and invalid map types, bounds, keys and values. Funded retained-type equality matches `ValueType::eq` for equal and unequal nested types, numeric endpoints, bounds and structural identities. | Test |
| FR-418-AC-2 | Refusing each admitted event in turn returns the exact caller sentinel, makes no later request, and stops before the refused child traversal, leaf comparison or storage growth. Late and pre-existing cancellation are returned through that same callback without conversion to allocator errors. | Test |
| FR-418-AC-3 | A callback using a previously consumed WorkScope and a narrowed ceiling charges that original prefix, retains successful admissions after failure and creates no fresh entitlement. | Test |
| FR-418-AC-4 | Synthetic unrepresentable count/layout requests return Capacity before policy or allocator execution; an allocator refusal after policy admission returns Allocation with the actual requested bytes. Failed operations release temporary storage and preserve borrowed inputs. | Test |
| FR-418-AC-5 | Deep nested map values and retained types compare and admit on a small worker stack, with every temporary block routed through the supplied callback. | Test |

## Dependencies

[FR-410](./FR-410-map-values.md) owns map semantics. [FR-262](./FR-262-deep-values-and-types-in-the-kernel.md) owns depth-independent value operations. [FR-391](./FR-391-fallible-effective-identity-copy.md) owns the existing typed policy, capacity and allocation error envelope reused by this interface.
