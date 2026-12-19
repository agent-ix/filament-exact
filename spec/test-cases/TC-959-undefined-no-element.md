---
id: TC-959
title: "Undefined::NoElement carries the FSpec reason no-element"
type: TC
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-411
    type: verifies
---
# TC-959: Undefined::NoElement carries the FSpec reason no-element

## Description

Verify the surviving criteria of [FR-411](../functional/FR-411-undefined-no-element.md) under the bounded-execution contract.

## Test Procedure

- FR-411-AC-1. Undefined::NoElement is a public unit variant distinct from DivisionByZero, IeeeNotFinite, EmptyReduction, NoneValue and SumOutOfDomain. Its clone equals it and Outcome::Stopped(Stop::Semantic(SemanticStop::Undefined(NoElement))) has no completed value.

## Expected Results

The independent semantic controls in the procedure return the specified exact decisions, values or refusals. Where a case exercises size or storage admission, an admitted exact fit completes and the corresponding denied case returns its applicable typed stop, with no partial completed value and temporary reservations released.

## Status

Current evidence is identified by the executable trace bindings for the criteria above. The former cumulative accounting and notification assertions are retired.
