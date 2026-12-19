---
id: TC-969
title: "Bounded cancellation polling"
type: TC
relationships:
  - target: ix://agent-ix/filament-exact/FR-421
    type: verifies
---
# TC-969: Bounded cancellation polling

## Description

Verify bounded-stride cancellation and fixture measurement per FR-421.

## Test Procedure

For each size-dependent loop family, construct inputs at the configured limit and request cancellation after the operation enters its loop. Assert the observed cause, no partial retained result, and released temporary storage. Repeat for deadline cancellation. Inspect the nested loop and copy paths for bounded polling and record the longest measured poll gap at the supplied fixture limits. Production-default measurement is pending QSL-4941; the fixture harness accepts externally supplied limits.

## Expected Results

The specified loop families stop during traversal, preserve the cause and release their temporary workspace. The maximum fixture poll gap and supplied limits are recorded. QSL-4941 owns the rerun using production defaults.
