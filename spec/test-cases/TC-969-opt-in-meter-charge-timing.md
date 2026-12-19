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

Supply `QSL_KERNEL_FIXTURE_LIMITS` as a comma-separated sequence of eight semantic maximum values in `LimitKind::ALL` order (`integer_bits`, `decimal_digits`, `scale_expansion`, `text_input_bytes`, `text_scalars`, `normalized_scalars`, `unit_edges`, `value_occurrences`) and the workspace byte maximum. Run `ix-build run --class block -- cargo test --lib -j 4 bounded_tests:: -- --test-threads=4 --nocapture`. The two measurement controls report the configured limits, poll counts and largest observed elapsed gap per loop family. With the variable unset, the finite fixture uses 8192,4096,4096,16384,8192,8192,1024,8192,16777216. These are fixture values; QSL-4941 supplies the calibrated defaults.

## Expected Results

The specified loop families stop during traversal, preserve the cause and release their temporary workspace. The maximum fixture poll gap and supplied limits are recorded. QSL-4941 owns the rerun using production defaults.
