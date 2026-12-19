---
id: FR-412
title: "Session live-occurrence limit kind"
type: FR
relationships: []
---
# FR-412: Session live-occurrence limit kind

## Description

Live occurrence admission belongs to the session, independently of kernel value limits.

## Behavior

The kernel SHALL provide `LimitKind::LiveOccurrences` with spelling `live_occurrences`, distinct from each of the eight value limit kinds. The session owns the current live count and admits a frame before pushing it. The variant stays outside the value-limit enumeration and value-limit setting reader.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-412-AC-1 | The session limit kind is distinct, carries the documented spelling, and is excluded from the eight value-limit kinds and their reader. | Test |

## Dependencies

FR-368 defines the value-limit vocabulary.
