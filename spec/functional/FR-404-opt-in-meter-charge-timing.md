---
id: FR-404
title: "Measure complete meter charge paths with opt-in caller-clock timing"
type: FR
---
# FR-404: Measure complete meter charge paths with opt-in caller-clock timing

## Description

`quire-exact` can expose an opt-in, allocation-free timing sidecar for work performed by a `Meter` charge. The default build and a meter with profiling disabled retain their existing behavior and do not call a profiling clock. Profiling uses a caller-supplied `no_std` clock and attributes each complete charge interval to the caller-selected scope.

The meter reports elapsed ticks, completed charge count, and clock or counter anomalies separately for entry, shim, and native-outside-shim scopes. A charge is observed once, including its accounting, funding, capture, admission, and refusal work. A charge in native code outside a measured shim makes the four-bucket profile incomplete; elapsed sums are not presented as complete without verified route coverage.

## Acceptance Criteria

### FR-404-AC-1: Opt-in and default-path behavior

With the optional `meter-profile` feature disabled, `Meter` has no profiling clock calls or timing work. With the feature enabled but profiling inactive, the same condition holds. Enabling profiling requires a caller-supplied `no_std` clock, allocates nothing, and records only fixed-size timing state. The clock callback runs only at the boundaries of a charge, outside any accounting or funding lock. Existing charge results, budget state, cancellation behavior, admission order, and charge records remain unchanged.

### FR-404-AC-2: Complete charge-route attribution

With profiling active, each complete meter charge reached through `Meter::charge`, `Meter::charge_plan`, native integer schedules, and direct internal charge paths contributes exactly once to the active scope, including incomplete/refused charges. The implementation and test record establish coverage of the supported direct, funded, plan-funded, pair-planned, and fast-charge routes. If any supported route bypasses the observer, the profile reports incomplete coverage rather than presenting a complete elapsed total.

### FR-404-AC-3: Scope totals and anomalies

The caller can select entry, shim, or native-outside-shim scope without changing meter accounting. The result reports elapsed ticks, charge count, and completeness/anomaly state for each scope. A native-outside-shim charge marks the four-bucket profile incomplete. Clock regression or elapsed/count accumulation overflow is reported as an anomaly and does not produce a complete profile. Taking and clearing a profile interval does not change meter counters or charge behavior.

## Dependencies

- [TC-952](../test-cases/TC-952-opt-in-meter-charge-timing.md) verifies this requirement.
- FSL's four-component accounting and matched-run perturbation evidence are owned by QSL-1943 and IR-1714; this requirement measures only the time inside exact meter charge boundaries.
