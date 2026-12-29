---
id: FR-419
title: "Storage ownership"
type: FR
relationships:
  - target: ix://agent-ix/filament-exact/FR-418
    type: depends_on
---
# FR-419: Storage and cancellation order

## Description

Collection builders, suspended sessions, retained checker data and optional caches enforce byte limits at their owning boundaries.

## Behavior

Each owner accounts for its additional live bytes before accepting growth. An allocator failure returns a physical failure. Moving an owned payload transfers its reservation without counting the payload twice. Arithmetic scratch and scalar operations do not use an owner byte budget.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-419-AC-1 | Each named owner enforces its byte boundary, releases bytes on failure and preserves ownership on movement. | Test |

## Dependencies

FR-418 defines live leases.
