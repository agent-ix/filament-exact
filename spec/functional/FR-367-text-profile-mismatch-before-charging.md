---
id: FR-367
title: "Text comparison rejects distinct profiles before charging"
type: FR
relationships: []
---
# FR-367: Text comparison rejects distinct profiles before charging

## Description

When `compare_text` receives admitted text values with distinct profiles, the kernel SHALL return `Err(IllTyped { cause: DistinctTextProfiles })` before comparison or storage admission.

## Behavior

The profile check precedes comparison and budget enforcement even when the text sequences are identical or every comparison limit is zero. The fault is an `IllTyped` result beside `Outcome`, not an evaluator outcome. Both source operands are independently admitted under their own applicable limits before this comparison is selected.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-367-AC-1 | Admit UTF-8 a once with Nfc and once with BinaryUtf8. With all eight comparison bounds zero, compare_text(Equal,left,right) returns Err(IllTyped { cause: DistinctTextProfiles }) before comparison. | Test |

## Status

PR #9 adds executable Trace bindings for AC-1. Run `quire matrix` for the current criterion-to-test mapping.

## Dependencies

- [TC-915](../test-cases/TC-915-text-profile-mismatch-before-charging.md) is the verification home. Verification uses only the public `filament_exact` API; no downstream evaluator or copied tests are required.
