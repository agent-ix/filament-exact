---
id: TC-940
title: "Fallible structural identity copy with checked sizing"
type: TC
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-391
    type: verifies
---
# TC-940: Fallible structural identity copy with checked sizing

## Description

Verify [FR-391](../functional/FR-391-fallible-effective-identity-copy.md) through public `Value::checked_copy` and `TextPayload::from_utf8`. Use caller-authored values.

## Test Procedure

1. Construct scalar, aggregate and text values; copy them through public `Value::checked_copy`, compare exact values, and verify the source remains unchanged.
2. Call `TextPayload::from_utf8` with valid UTF-8 and malformed bytes under bounded input. Confirm valid text is preserved and malformed input returns its typed input refusal.
3. Inject public allocation refusal and verify `Stop::Physical(Allocation { requested_bytes })`, no partial value and unchanged source. Exercise checked count/layout boundary helpers separately without allocating impossible sizes.

## Expected Results

1. Public checked copies preserve the value and do not mutate the source.
2. UTF-8 validation preserves exact input causes.
3. Public allocation refusal uses `Stop::Physical(Allocation { requested_bytes })`; checked sizing distinguishes capacity failure before allocation.
