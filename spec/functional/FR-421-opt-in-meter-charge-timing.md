---
id: FR-421
title: "Cancellation within size-dependent kernel operations"
type: FR
relationships:
  - target: ix://agent-ix/filament-exact/FR-359
    type: depends_on
---
# FR-421: Cancellation within size-dependent kernel operations

## Description

Kernel operations SHALL poll their shared cancellation handle at a coarse stride within loops whose length depends on admitted value size.

## Behavior

1. Cancellation from any handle clone SHALL be observed within a bounded stride in long loops, including nested loops, copy routines and comparison routines. Inline scalar arithmetic does not poll.
2. The kernel SHALL propagate the observed request or deadline cause directly as a cancelled stop. It shall not translate cancellation into a value-limit refusal, semantic failure or verdict.
3. Cancellation SHALL release temporary workspace and shall not retain a partial result.
4. The kernel SHALL have no cumulative work budget, per-limb work requests or timing around charge events. Poll timing evidence is diagnostic.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-421-AC-1 | A cancellation injected during traversal of a sufficiently large value stops integer limb arithmetic, multiplication, GCD and division, power sizing and construction, decimal scaling, text normalization and copying, collection formation and sorting, and equality traversal. | Test |
| FR-421-AC-2 | Request and deadline cancellation retain the observed cause and leave no partial result or owner storage reservation. | Test |
| FR-421-AC-3 | The loop inventory establishes a bounded polling stride in each family, and the maximum observed gap at explicit supplied fixture limits is recorded. The harness accepts the externally supplied limits for QSL-4941's production-default rerun. | Inspection and measurement |

## Dependencies

FR-359 owns the cancellation handle. Production-default fixture values and the rerun at those values are tracked in QSL-4941. TC-969 verifies the reusable fixture-limit harness.
