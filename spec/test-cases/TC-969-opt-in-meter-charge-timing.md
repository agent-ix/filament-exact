---
id: TC-969
title: "Opt-in meter charge timing"
type: TC
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-421
    type: verifies
---
# TC-969: Opt-in meter charge timing

## Description

Verify FR-421's optional caller-clock observer around complete meter charge routes. Timing is diagnostic only; the existing charge transition remains the oracle.

## Test Procedure

1. Build the default feature set and inspect the charge path: it does not contain a profiling clock call or timing-state branch. Build with `meter-profile`; keep the crate `no_std` and check that a meter with profiling inactive still makes zero clock calls.
2. Use a deterministic fake clock to profile one successful common charge, one general charge, one native integer schedule charge, one equality plan charge, and one budget refusal. Assert the exact elapsed ticks and charge counts for entry and shim scopes. Change the scope between entry and shim and prove each charge is counted once in the selected scope. A charge marked native-outside-shim must be reported in its own totals and make the four-bucket profile incomplete.
3. Compare profiled and ordinary meters for limits, consumed counters, admissions, charge record order, cancellation state and complete refusal values on the same successful and denied inputs. The profile result itself must not alter meter state.
4. Exercise a declining funding callback, the funded plan and one-pair paths, cancellation, and accumulator overflow. Compare accounting state and returned errors to the unprofiled transition. Feed readings `100, 110, 1, 11` across two charges and require an incomplete profile with a clock regression.
5. Run only the targeted TC-969 tests through `ix-build` with `meter-profile` alone and with `meter-profile,test-support`, then run the targeted existing accounting tests that check charge order and refusal behavior.

## Expected Results

Default and inactive profiling paths read no profiling clock. Active profiling records each complete charge interval once, assigns it to its selected scope, and reports route or arithmetic anomalies explicitly. Profiled and ordinary runs have identical accounting results, admissions, charge order, cancellation behavior and refusals.
