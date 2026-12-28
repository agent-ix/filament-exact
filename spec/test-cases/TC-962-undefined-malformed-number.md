---
id: TC-962
title: "Undefined::MalformedNumber carries the FSpec reason malformed-number"
type: TC
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-414
    type: verifies
---
# TC-962: Undefined::MalformedNumber carries the FSpec reason malformed-number

## Description

Verify the surviving criteria of [FR-414](../functional/FR-414-undefined-malformed-number.md) under the bounded-execution contract.

## Test Procedure

- FR-414-AC-1. Construct `Undefined::MalformedNumber { scalar_index: 2 }`. Its clone preserves the index and the typed stop has no completed value. Round-trip it through the existing native result leaf, then remove the index and require the reader to refuse the leaf.

## Expected Results

The independent semantic controls in the procedure return the specified exact decisions, values or refusals. Where a case exercises size or storage admission, an admitted exact fit completes and the corresponding denied case returns its applicable typed stop, with no partial completed value and temporary reservations released.

## Status

Current evidence is identified by the executable trace bindings for the criteria above. The former cumulative accounting and notification assertions are retired.
