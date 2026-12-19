---
id: FR-383
title: "Shared cancellation handle access"
type: FR
relationships: []
---
# FR-383: Shared cancellation handle access

## Behavior

`Bounds` SHALL expose its borrowed cancellation handle. A clone of the handle shall observe the same first recorded cause. Operations poll this handle under FR-421.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-383-AC-1 | A cancellation from a clone of the handle is observed through the bounds. | Test |
