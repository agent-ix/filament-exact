---
id: TC-945
title: "Admit decimal conversion work and storage before growth"
type: TC
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-390
    type: verifies
---
# TC-945: Admit decimal conversion work and storage before growth

## Description

Exercise the bounded public `Integer::to_decimal_text` and the internal conversion allocation fixture on
independently supplied zero, signed inline and multi-limb decimal literals.
Keep the source prepared before the conversion and preserve each caller's
typed denial cause.

## Test Procedure

1. Compare literal bytes with the public bounded renderer. Admit the actual output-byte bound and live storage, then refuse one-short output bytes independently of workspace denial. Internal conversion fixtures independently check scratch and byte counts.
2. Use the internal fault-injection control to record actual scratch/output requests and refuse each allocation in turn. Assert no later request, unchanged source and the typed denial.
3. Refuse the scratch vector's first reservation through the real radix-limb
   append helper and assert its length and capacity remain zero.
4. Cancel after the first admitted conversion scratch. Assert the deadline cause, no completed text and unchanged source. Repeat uncancelled and check literal bytes.

## Expected Results

Literal bytes and legacy decimal refusal semantics are preserved. Every denied
growth is refused before requesting it; cancellation retains its original cause. Tests use semantic scratch-admission events, not fixed poll
numbers, timeouts or allocation thresholds.

## Status

Implemented by bounded decimal rendering and internal allocation controls.
