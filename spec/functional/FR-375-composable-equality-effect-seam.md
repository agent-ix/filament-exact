---
id: FR-375
title: "Evaluate the exact equality relation in bounded workspace"
type: FR
relationships:
  - target: "ix://agent-ix/filament-exact/AD-002"
    type: "references"
---
# FR-375: Evaluate the exact equality relation in bounded workspace

## Description

Given two admitted operands, the kernel SHALL return their exact Boolean equality relation or a typed stop. The runtime's checked evaluation and end-to-end controls are allocated to [RT FR-277](ix://agent-ix/filament-contract-runtime/FR-277).

## Behavior

1. Admit operand occurrences, retained payload and type graph traversal storage before comparing their relation. Use iterative pending-pair storage admitted before growth.
2. Determine equality using the type-owned relation. Continue through applicable pairs after an unequal leaf so that later checked-invariant failures remain observable.
3. Observe cancellation during traversal and comparison. On refusal or cancellation release temporary leases and return no completed relation.
4. The public relation carries only the Boolean decision. The former planned count, effect schedule and cumulative reservation are retired.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-375-AC-7 | No cross-crate Kani contract, stub, or assumed postcondition is treated as checked unless a focused tool control demonstrates both a passing and a deliberately failing dependency-contract case through the actual dependency boundary. Until that evidence exists, the proof status remains unsupported at that boundary. | Inspection |
| FR-375-AC-9 | On equal and first-head-unequal bounded operands, planned_equality returns the exact Boolean relation from one traversal. | Test |
| FR-375-AC-10 | ⛔ RETIRED (QSL-4936). The planned pair count and charge-prefix schedule have been removed. | Withdrawn |

## Dependencies

- The architecture decision is [AD-002](../assurance/AD-002-composable-equality-proof-seam.md).
- [RT FR-277](ix://agent-ix/filament-contract-runtime/FR-277) owns the real checked-evaluator controls formerly FR-375-AC-1 through AC-5 and AC-8. FR-277-AC-7 carries FR-375-AC-6 verbatim in the RT Kani lane (owner titan:kani:plan, PLANNED). This kernel leaf claims no proof.
- [TC-923](../test-cases/TC-923-composable-equality-effect-seam.md) points to RT TC-203 for end-to-end controls; kernel controls for AC-9/10 are implemented under [TC-932](../test-cases/TC-932-kernel-equality-plan-and-admitted-pairs.md).
- Source grounding: `src/equality.rs` (`EqualityPlan`, `plan_equality`, `planned_equality`, `planned_equality_stop`, private `plan_pairs`); `src/accounting.rs` (`Meter`, `ChargePoint`, `LimitKind`).
- The RT-to-kernel tool boundary remains open until a focused dependency-contract control proves it; a same-crate proof or toy contract is insufficient.

## Status

IMPLEMENTED: kernel AC-9 and AC-10 have direct tagged tests. FR-277-AC-7 is PLANNED at RT owner titan:kani:plan.
