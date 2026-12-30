---
id: TC-968
title: "Checked small-integer collection construction"
type: TC
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-418
    type: verifies
---
# TC-968: Checked small-integer collection construction

## Description

Verify the surviving criteria of [FR-418](../functional/FR-418-caller-funded-value-operations.md) under the bounded-execution contract.

## Test Procedure

- FR-418-AC-1. Bounded structural key comparison, membership and retained-type comparison preserve independent semantic answers for maps, nested types, scalar carriers and canonical keys.
- FR-418-AC-2. A live storage denial identifies the class, bound and needed bytes, and performs no denied allocation; cancellation returns its observed cause without publishing a partial result.
- FR-418-AC-4. Unrepresentable count/layout requests and native allocation failures have distinct typed physical causes, retain no partial result and release temporary storage.
- FR-418-AC-5. Deep nested maps, values and type descriptors compare and admit using iterative bounded workspace.
- FR-418-AC-6. Independently constructed identity, canonical byte, unit, integer and rational keys preserve their mathematical and structural comparison relations.
- FR-418-AC-7. Funded numeric interval membership preserves boundary, interior, outside and first-refusal answers independently of production rounding.
- FR-418-AC-8. Fresh Decimal construction preserves authored and normalized pairs for zero, signed, trailing-zero and multi-limb coefficients, through the shared bounded owner.
- FR-418-AC-9. Native and general scalar routes agree on mathematical results, semantic refusals and value-size refusals for common admitted carriers. Bounded construction preserves independent domain, rounding, loss and retention outcomes; physical refusal may vary with actual storage needs.
- FR-418-AC-10. Clock-place validation preserves its typed canonicality causes and checks cancellation during validation and storage before copying.
- FR-418-AC-12. Normalization bounds combining-run and sorting workspace, remains responsive to cancellation, and distinguishes capacity from allocation failure.
- FR-418-AC-13. Text and JSON construction preserve typed input causes, check value-size limits and checked capacity before growth, and release temporary owned storage on failure or cancellation.
- FR-418-AC-14. Checked small-integer collection formation agrees with ordinary grouping, kind-specific order and multiplicity, declared type and cardinality, and the applicable bounded outcome.
- FR-418-AC-15. A storage lease admits exact fit, denies one byte over, releases on drop, supports rollback and transfers retained ownership without double-counting.
- FR-418-AC-16. Workspace denial, allocator failure and capacity failure return distinct physical causes without leaking reservations or retaining partial results.
- FR-418-AC-17. Integer and rational actual-result checks succeed at the limit and fail over it, independently of bounded raw workspace.
- FR-418-AC-18. Power sizing admits exact fit, rejects one over, and rejects grossly over-bound exponents before sizing or allocating a power. Handle trivial bases and wide exponents according to the operation rule.
- FR-418-AC-19. Exact denominator, rational division by ten and decimal conversion admit exact scale and refuse one over before expansion.
- FR-418-AC-20. Collections admit sources and indices before growth with exact-fit and over-limit controls; duplicate-heavy sources count only distinct results.
- FR-418-AC-21. Text input, scalar, normalization and scratch boundaries admit exact fit and refuse over-limit growth; oversized decomposition refuses instead of truncating.
- FR-418-AC-22. Equality admits the live bytes held by aggregate and type graph traversal, including retained payloads and pending pairs, with exact-fit and over-limit controls. Direct scalar comparison uses value bounds without reserving traversal bytes.

## Expected Results

The independent semantic controls in the procedure return the specified exact decisions, values or refusals. Where a case exercises size or storage admission, an admitted exact fit completes and the corresponding denied case returns its applicable typed stop, with no partial completed value and temporary reservations released.

## Status

Current evidence is identified by the executable trace bindings for the criteria above. The former cumulative accounting and notification assertions are retired.
