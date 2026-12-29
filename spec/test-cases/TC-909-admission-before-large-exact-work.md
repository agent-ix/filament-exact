---
id: TC-909
title: "Bounded exact operations check value dimensions"
type: TC
relationships:
  - target: ix://agent-ix/filament-exact/FR-361
    type: verifies
  - target: ix://agent-ix/filament-exact/FR-418
    type: verifies
---
# TC-909: Bounded exact operations check value dimensions

## Description

Verify the value bounds and explicit storage ownership of FR-361 and FR-418.

## Test Procedure

1. Reserve an exact-fit live byte lease, deny the next byte, split, merge and resize reservations, and assert rollback and release on drop. Distinguish capacity and allocation failures from a storage bound.
2. Select admitted integer operands whose actual difference fits, a product whose decisive lower bound exceeds the value maximum, and rational operations with an exact-fit and one-over reduced denominator.
3. For exponentiation, use a nontrivial base with a straddling bit bracket, an exact-fit and one-over result, and a grossly oversized exponent. Test zero and trivial bases independently.
4. Check decimal alignment and denominator expansion at the exact scale bound and one over. Check actual retained coefficient bits and digits against exact-fit and one-over size limits.
5. Check source and index workspace before collection grouping. Unique sets count distinct retained members. Bags and sequences count multiplicity. Map key grouping preserves typed duplicate positions. Drop retained results and confirm storage is reclaimed.
6. Admit per-operand text bytes, decoded scalars and normalized scalars at the exact limit and refuse one over. Check combining-run workspace and oversized decomposition capacity.
7. Verify equality of nested operands at the exact occurrence bound and one over. Exercise storage admission with a retained payload held by the traversal, a nested type graph and a pending comparison stack. With zero traversal storage, compare inline scalars and borrowed root payloads, check their value limits, and observe cancellation during a long payload traversal. Confirm that an over-bound Decimal coefficient is refused before wide digit conversion of either operand.
8. Check the typed result of operand, semantic and actual-result failures. Assert cancellation propagates its direct cause without partial retention.
9. From a downstream crate, copy borrowed native String, Bytes and numeric values into owned collection and composite inputs. Use independent owners for source, copy and container, and check leases while each owner is live and after drop. Exercise duplicate bag members and a shared nested source after dropping its original handle. Use wider-source/narrower-copy limits for native payloads and direct and nested numeric descriptors, including map keys. Verify storage denial, cancellation and construction refusal release unretained copies and workspace.
10. Build a record nested 100,000 levels deep through the bounded constructors on a small stack. Confirm the stored occurrence measure after admitting deep options and lists. Refuse a parent whose nested leaf exceeds a narrower bound.
11. Round a decimal result, take its parts and read the loss exactly at the bound and one over, including a denominator past the scale-expansion bound.
12. Place an integer target at exact-fit storage and bounds and one under each.

## Expected Results

Each operation admits fitting semantic values. Named storage owners enforce their byte bounds. Denied operations preserve the originating typed cause and release temporary reservations. Mathematical, domain and collection semantics remain independently verifiable.

## Evidence

The focused Rust targets `bounded_kernel` and `bounded_kernel_edges` exercise these acceptance dimensions. Cancellation within loops is additionally verified by TC-969. Production-default poll-gap measurement remains dependent on QSL-4938.
