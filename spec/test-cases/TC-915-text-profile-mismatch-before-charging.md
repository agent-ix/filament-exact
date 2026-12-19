---
id: TC-915
title: "Distinct text profiles refuse before any charge"
type: TC
relationships:
  - target: ix://agent-ix/filament-exact/FR-367
    type: verifies
---
# TC-915: Distinct text profiles refuse before any charge

## Description

Verify the surviving criteria of [FR-367](../functional/FR-367-text-profile-mismatch-before-charging.md) under the bounded-execution contract.

## Test Procedure

- FR-367-AC-1. Admit UTF-8 a once with Nfc and once with BinaryUtf8. With all eight comparison bounds zero, compare_text(Equal,left,right) returns Err(IllTyped { cause: DistinctTextProfiles }) before comparison.

## Expected Results

The independent semantic controls in the procedure return the specified exact decisions, values or refusals. Where a case exercises size or storage admission, an admitted exact fit completes and the corresponding denied case returns its applicable typed stop, with no partial completed value and temporary reservations released.

## Status

Current evidence is identified by the executable trace bindings for the criteria above. The former cumulative accounting and notification assertions are retired.
