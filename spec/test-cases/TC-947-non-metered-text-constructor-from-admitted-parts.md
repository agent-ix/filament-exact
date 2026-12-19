---
id: TC-947
title: "Non-metered Text constructor from admitted parts"
type: TC
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-399
    type: verifies
---
# TC-947: Non-metered Text constructor from admitted parts

## Description

Verify the surviving criteria of [FR-399](../functional/FR-399-non-metered-text-constructor-from-admitted-parts.md) under the bounded-execution contract.

## Test Procedure

- FR-399-AC-6. The host-callable proof-path fixed-capacity constructor agrees with the independent host normalization and admission reference for every string and retained candidate in the CG FR-052-AC-2 enumeration and the FR-400 input-boundary family. Capacity overflow is read separately.
- FR-399-AC-7. When the carrier of [FR-404](./FR-404-kani-tractable-native-text-carrier.md) exists, the proof-path counterpart of the constructor is checked by the methods of FR-401-AC-3 and FR-401-AC-4: zero allocations under a per-thread counting allocator over the AC-6 inputs of the profiles the proof path supports (the four normalizing profiles take the host-only path of FR-404 Behavior 10 and are not measured), and a comment-stripped source scan of its module for the banned constructs and the loop-header form of FR-401-AC-4.

## Expected Results

The independent semantic controls in the procedure return the specified exact decisions, values or refusals. Where a case exercises size or storage admission, an admitted exact fit completes and the corresponding denied case returns its applicable typed stop, with no partial completed value and temporary reservations released.

## Status

Current evidence is identified by the executable trace bindings for the criteria above. The former cumulative accounting and notification assertions are retired.
