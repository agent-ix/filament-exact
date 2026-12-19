---
id: TC-920
title: "Fallible Decimal membership boundaries and real scratch denial"
type: TC
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-372
    type: verifies
---
# TC-920: Fallible Decimal membership boundaries and real scratch denial

## Description

Verify the surviving criteria of [FR-372](../functional/FR-372-fallible-bounded-decimal-membership.md) under the bounded-execution contract.

## Test Procedure

- FR-372-AC-1. Completed results match the authoritative membership rule for inclusive lower/upper equality, adjacent outsiders, negative and zero values, scale refusal, all rounding spellings and equivalent retained representations; neither representation is changed. The `[0,100]`, scale bounds `2,2`, `(1,0)` fixture completes true at the exact upper bound.
- FR-372-AC-2. Production helper observations on admitted `B,S` fixtures stay within the one-request `4 × L_B`-byte scratch envelope and `2 × (min(S,B)+2) × L_B` limb-step bound, including a longest-pass endpoint fixture and a large shift that terminates when quotient becomes zero. Controls exercise actual inline and Large production paths, including zero, 32-bit limb crossings, i128 MIN/MAX and signed magnitudes beyond i128. Stream traversal requests no allocation and leaves cold inline caches empty; inline streams yield at most four least-significant-first u32 limbs. Both stream mechanisms and all scalar steps contain no input-sized hidden allocation or work. The helper retains its one fallible scratch request.
- FR-372-AC-3. Denying the actual scratch reservation reports its actual native request as typed allocation failure. A separate checked-capacity failure retains its own classification. Removing the allocation denial yields the same membership as a fresh call, with no partial accepted result after either refusal.
- FR-372-AC-4. A pre-cancelled original handle causes no scratch request. Cancellation observed during the longest admitted division/comparison path returns the original cause before another limb step or result; cancellation observed immediately after successful reservation prevents scratch work. Neither failure is classified as nonmembership or work exhaustion.
- FR-372-AC-6. Final implementation qualification establishes the Euclidean/remainder and sign invariants, exact reservation boundary, checked layout conversions, allocation-free inline unsigned-magnitude stream and Large borrowed dependency iterator, absence of cache initialization or BigInt-image construction on those streams, and stated arithmetic polling gap. Its record distinguishes requested storage from allocator overhead and work latency from unbounded allocator elapsed time.

## Expected Results

The independent semantic controls in the procedure return the specified exact decisions, values or refusals. Where a case exercises size or storage admission, an admitted exact fit completes and the corresponding denied case returns its applicable typed stop, with no partial completed value and temporary reservations released.

## Status

Current evidence is identified by the executable trace bindings for the criteria above. The former cumulative accounting and notification assertions are retired.
