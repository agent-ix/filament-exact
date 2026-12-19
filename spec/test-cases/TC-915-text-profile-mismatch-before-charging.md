---
id: TC-915
title: "Distinct text profiles refuse before any charge"
type: TC
relationships:
  - target: ix://agent-ix/filament-exact/FR-367
    type: verifies
---
# TC-915: Distinct text profiles refuse before any charge

> **Bounded execution revision:** FR-359, FR-418 and FR-421 supersede ordered accounting and cumulative-limit obligations in this document. Assertions or procedures that require work pricing, charge events or counts, predicted workspace as a semantic value-limit, or cancellation encoded as an accounting denial are retired. The remaining semantic, storage and type obligations remain active under the new typed-stop and admission contracts.

## Description

Verify [FR-367](../functional/FR-367-text-profile-mismatch-before-charging.md) through the public owner API.

## Test Procedure

Admit "a" independently as Nfc and BinaryUtf8. Snapshot a fresh comparison meter with all limits zero, then call public compare_text with Equal. Inspect the exact IllTyped cause, all eleven consumed counters, admissions and test-support log state.

## Expected Results

The result is DistinctTextProfiles before any charge or incomplete outcome; the meter equals its fresh snapshot.

## Status

PR #9 adds executable Trace bindings for FR-367-AC-1. Run `quire matrix` for the current criterion-to-test mapping.
