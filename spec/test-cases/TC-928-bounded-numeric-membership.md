---
id: TC-928
title: "Bounded Integer and Rational membership preserves size and cancellation"
type: TC
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-380
    type: verifies
---
# TC-928: Bounded Integer and Rational membership preserves size and cancellation

## Description

Verify the surviving criteria of [FR-380](../functional/FR-380-bounded-cancellable-numeric-membership.md) under the bounded-execution contract.

## Test Procedure

- FR-380-AC-1. With an authenticated B, Integer and reduced Rational membership agree with the inclusive existing rule at both endpoints, one outside each endpoint and a denominator boundary, without mutating operands.
- FR-380-AC-2. Exact-B value and every exact-B endpoint are accepted for comparison; one-over-B in each of the three Integer or six Rational operand positions returns typed unsupported size naming that position and measured bits before any comparison. A value-only guard mutant fails an endpoint case.
- FR-380-AC-3. Observed production comparison steps do not exceed 2L for Integer or 4L for Rational, with fixed-width per-step work and constant auxiliary storage on the allocation-free path; source inspection confirms magnitude checks and borrowed limb iteration do not hide input-sized work/allocation.
- FR-380-AC-4. A pre-cancelled original handle prevents input-sized work. Deterministically cancelling during a longest admitted comparison returns that cause before the next step/result; a fresh-handle mutant fails.

## Expected Results

The independent semantic controls in the procedure return the specified exact decisions, values or refusals. Where a case exercises size or storage admission, an admitted exact fit completes and the corresponding denied case returns its applicable typed stop, with no partial completed value and temporary reservations released.

## Status

Current evidence is identified by the executable trace bindings for the criteria above. The former cumulative accounting and notification assertions are retired.
