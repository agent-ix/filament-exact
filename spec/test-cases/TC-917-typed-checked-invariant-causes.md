---
id: TC-917
title: "Typed checked-invariant causes identify their failing condition"
type: TC
relationships:
  - target: ix://agent-ix/filament-exact/FR-369
    type: verifies
---
# TC-917: Typed checked-invariant causes identify their failing condition

## Description

Verify the surviving criteria of [FR-369](../functional/FR-369-typed-checked-invariant-causes.md) under the bounded-execution contract.

## Test Procedure

- FR-369-AC-1. The public `Refusal::CheckedInvariant` has a required `CheckedInvariantCause` payload whose closed variant set and four typed `IllTypedCause` payloads equal the thirty-one table rows; `CheckedInvariantCause` implements the stated traits, and the old unit constructor does not compile.
- FR-369-AC-2. Every kernel producer in collection, value, division and equality returns exactly its table cause; two population values return `PopulationPair`, a population paired with another kind returns `ValueKindMismatch`, and unlike collection kinds return `CollectionKindMismatch`. Two composites of different declarations return `false` and a composite paired with a non-composite returns `ValueKindMismatch` (FR-376-AC-1, FR-376-AC-6).
- FR-369-AC-5. For every typed checked-invariant cause, `Refusal::code()` and `Refusal::cause()` return `None`, and `Eq` distinguishes otherwise equal refusals whose causes differ. Ordinary kernel refusal codes and causes are unchanged.

## Expected Results

The independent semantic controls in the procedure return the specified exact decisions, values or refusals. Where a case exercises size or storage admission, an admitted exact fit completes and the corresponding denied case returns its applicable typed stop, with no partial completed value and temporary reservations released.

## Status

Current evidence is identified by the executable trace bindings for the criteria above. The former cumulative accounting and notification assertions are retired.
