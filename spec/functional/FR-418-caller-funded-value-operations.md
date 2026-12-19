---
id: FR-418
title: "Live storage reservations and operation-specific workspace admission"
type: FR
relationships:
  - target: ix://agent-ix/filament-exact/FR-359
    type: depends_on
---
# FR-418: Live storage reservations and operation-specific workspace admission

## Description

The kernel SHALL admit size-dependent allocation and traversal from checked operand, input, result and workspace dimensions. A separate live-storage owner SHALL track temporary, builder, pending and retained storage in bytes.

## Behavior

1. Storage owners SHALL admit bytes before growth, reclaim a reservation on drop, and transfer reservations to owners of retained storage. Resizing shall reserve additional bytes before growth and release bytes on shrink. Failure and cancellation shall reclaim temporary reservations.
2. A storage-limit denial SHALL identify the storage class, byte bound and needed bytes. An allocation refusal after admission SHALL preserve its distinct physical cause. A denial shall not publish a partially constructed result.
3. Integer and rational arithmetic SHALL admit workspace derived from the admitted operand bits. Products need at most twice the greater operand width, and rational sums at most twice that width plus one for raw parts. The reduced mathematical result SHALL be checked independently.
4. Exponentiation SHALL handle exponent zero and bases zero and plus or minus one before general power sizing, preserving specified exponent validity. For a nontrivial base of bit width b and exponent e, check the lower and upper bracket e(b−1)+1 and e·b in checked arithmetic. When the interval straddles the bound, exact sizing itself SHALL use admitted bounded workspace and stop if needed size is beyond the maximum. It shall not construct an over-bound power to learn its size.
5. Decimal conversions and loss-denominator helpers SHALL check scale and alignment distance before expanding powers of ten. Decimal scratch size SHALL be derived from admitted coefficient bits, digits and scale.
6. Collection formation SHALL admit source length and index/sort workspace before construction. A set or map SHALL count result members when distinct, and key grouping shall not scan an ever-growing prefix quadratically.
7. Text operations SHALL enforce per-operand input-byte and scalar maxima during decoding, bound combined normalization scratch separately, check normalized length before retention, and return capacity failure for fixed storage exceeded during decomposition.
8. Equality SHALL admit payload bytes, type graph nodes and pending comparison pairs before traversal or growth. Its traversal SHALL be iterative and bounded by that admission, independently of the Boolean result's size.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-418-AC-1 | A storage lease admits exact fit, denies one byte over, releases on drop, supports rollback and transfers retained ownership without double-counting. | Test |
| FR-418-AC-2 | Workspace denial, allocator failure and capacity failure return distinct physical causes without leaking reservations or retaining partial results. | Test |
| FR-418-AC-3 | Integer and rational actual-result checks succeed at the limit and fail over it, independently of bounded raw workspace. | Test |
| FR-418-AC-4 | Power sizing admits exact fit, rejects one over, and rejects grossly over-bound exponents before sizing or allocating a power. Handle trivial bases and wide exponents according to the operation rule. | Test |
| FR-418-AC-5 | Exact denominator, rational division by ten and decimal conversion admit exact scale and refuse one over before expansion. | Test |
| FR-418-AC-6 | Collections admit sources and indices before growth with exact-fit and over-limit controls; duplicate-heavy sources count only distinct results. | Test |
| FR-418-AC-7 | Text input, scalar, normalization and scratch boundaries admit exact fit and refuse over-limit growth; oversized decomposition refuses instead of truncating. | Test |
| FR-418-AC-8 | Equality limits payload bytes, graph nodes and pending pairs with exact-fit and over-limit controls even when both operands occupy one value occurrence. | Test |
