---
id: FR-383
title: "Shared cancellation handle access"
type: FR
relationships: []
---
# FR-383: Shared cancellation handle access

## Description

A caller can share cancellation with all bounded kernel operations.

## Behavior

`Bounds` SHALL expose its borrowed cancellation handle. A clone of the handle shall observe the same first recorded cause. Operations poll this handle under FR-421.

A caller MAY derive a scoped deadline view of its handle using a monotonic expiry test. Each poll of the view SHALL observe the caller's cancellation and any deadline of that view or its enclosing scopes. The caller's recorded cancellation takes precedence over an unobserved local expiry. Expiry ends the scoped operation with the existing deadline cancellation cause and does not cancel the caller or a sibling view. Clones of a view share its first observed cause.

After a poll is denied, the caller MAY read whether the first denial came from that view's own expiry test. When both an enclosing expiry and that view's expiry are observable in the same poll, the enclosing expiry takes precedence. A later caller cancellation does not change the recorded origin.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-383-AC-1 | A cancellation from a clone of the handle is observed through the bounds. | Test |
| FR-383-AC-2 | A scoped deadline is observed through its bounds and clones. An enclosing deadline can end a nested scope earlier than the nested scope's own deadline. Expiry leaves the caller and siblings live. | Test |
| FR-383-AC-3 | An already recorded caller cancellation takes precedence over an unobserved scoped expiry. A caller cancellation after a scope observes its deadline leaves that first cause and origin in the view. A view's first denial distinguishes its own expiry from a caller or enclosing deadline while reporting the same deadline cause. | Test |

## Dependencies

FR-359 owns Bounds and FR-421 specifies polling.
