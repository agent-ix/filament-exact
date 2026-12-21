---
id: FR-419
title: "Storage and cancellation order"
type: FR
relationships:
  - target: ix://agent-ix/filament-exact/FR-418
    type: depends_on
---
# FR-419: Storage and cancellation order

## Description

The kernel admits storage before native growth and preserves cancellation and allocation causes.

## Behavior

Before growth, reserve its checked additional storage. An allocator failure returns a physical failure and releases the reservation. Poll cancellation during actual traversal, copying and initialization, at the stride specified by FR-421. Moving an owned payload transfers its reservation without counting the payload twice.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-419-AC-1 | Reservation precedes growth, denial and failure release temporary reservations, and movement preserves the ownership of retained bytes. | Test |

## Dependencies

FR-418 defines live leases and FR-421 polling.
