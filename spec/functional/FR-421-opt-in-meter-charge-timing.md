---
id: FR-421
title: "Measure complete meter charge paths with opt-in caller-clock timing"
type: FR
org: agent-ix
---
# FR-421: Measure complete meter charge paths with opt-in caller-clock timing

## Description

`filament-exact` can expose an opt-in, allocation-free timing sidecar for work performed by a `Meter` charge. The default build and a meter with profiling disabled retain their existing behavior and do not call a profiling clock. Profiling uses a caller-supplied `no_std` clock and attributes each complete charge interval to the caller-selected scope.

The meter reports elapsed ticks, completed charge count, and clock or counter anomalies separately for entry, shim, and native-outside-shim scopes. A charge is observed once, including its accounting, funding, capture, admission, and refusal work. A charge in native code outside a measured shim makes the four-bucket profile incomplete; elapsed sums are not presented as complete without verified route coverage.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-421-AC-1 | With `meter-profile` disabled or inactive, no profiling clock is read. Enabling the feature requires a caller-supplied monotonic, nonpanicking `no_std` clock with a single tick unit, allocates nothing, and stores only fixed-size state. Timing starts at the lowest Meter charge entrypoint after caller request conversion/delegation and includes funded bookkeeping, accounting, capture, admission, and refusal handling. Existing charge results, budget state, cancellation behavior, admission order, and charge records remain unchanged. | Test |
| FR-421-AC-2 | Each completed or refused meter charge through `charge_funded`, `charge_plan_funded`, `charge_plan_one_pair_funded`, and direct `charge_units` contributes exactly once to the selected scope. Active profiling disables both `MeterCell` lending and the `Meter::charge` fast path. The test record covers a declining funding callback, planned and pair-planned charges, cancellation, native schedules, and the fast-path gate. Native-outside-shim charges are reported separately and make the four-bucket result incomplete. | Test |
| FR-421-AC-3 | Entry, shim, and native-outside-shim totals report elapsed ticks and charge counts. A clock reading earlier than the previous interval's final reading, elapsed/count accumulation overflow, or a native-outside-shim charge marks the profile incomplete and reports the anomaly. Taking or clearing an interval leaves meter counters and charge behavior unchanged. | Test |

## Dependencies

- [TC-969](../test-cases/TC-969-opt-in-meter-charge-timing.md) verifies this requirement.
- FSL's four-component accounting and matched-run perturbation evidence are owned by QSL-1943; this requirement measures only the time inside exact meter charge boundaries.
