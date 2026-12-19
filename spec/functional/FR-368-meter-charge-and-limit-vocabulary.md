---
id: FR-368
title: "Kernel value limit vocabulary"
type: FR
relationships: []
---
# FR-368: Kernel value limit vocabulary

## Behavior

The public `LimitKind::ALL` SHALL enumerate the eight value limit kinds once in the field order of `Bounds`: integer bits, decimal digits, scale expansion, text input bytes, text scalars, normalized scalars, unit edges and value occurrences. The closed spelling reader is specified in FR-388. `LiveOccurrences` remains a separate session limit under FR-412.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-368-AC-1 | The eight value-limit kinds appear exactly once and have the documented names. | Test |
