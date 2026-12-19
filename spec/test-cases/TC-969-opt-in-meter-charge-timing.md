---
id: TC-969
title: "Bounded cancellation polling"
type: TC
relationships:
  - target: ix://agent-ix/filament-exact/FR-421
    type: verifies
---
# TC-969: Bounded cancellation polling

## Test Procedure

For each size-dependent loop family, construct inputs at the configured limit and request cancellation after the operation enters its loop. Assert the observed cause, no partial retained result, and released temporary storage. Repeat for deadline cancellation. Inspect the nested loop and copy paths for bounded polling and record the longest measured poll gap at defaults.
