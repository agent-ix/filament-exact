---
id: FR-368
title: "Kernel value limit vocabulary"
type: FR
relationships: []
---
# FR-368: Kernel value limit vocabulary

## Description

The kernel exposes a closed vocabulary of semantic value-limit dimensions.

## Behavior

The public `LimitKind::ALL` SHALL enumerate the eight value limit kinds once in the field order of `Bounds`: integer bits, decimal digits, scale expansion, text input bytes, text scalars, normalized scalars, unit edges and value occurrences. The closed spelling reader is specified in FR-388. `LiveOccurrences` remains a separate session limit under FR-412.

The text input bytes limit SHALL also bound the raw octet length of native String and Bytes values. Native String checks its UTF-8 scalar count as well. Native Bytes admits arbitrary octets and does not decode or normalize Unicode.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-368-AC-1 | The eight value-limit kinds appear exactly once and have the documented names. | Test |

## Dependencies

FR-359 defines semantic bounds and FR-412 defines the separate session limit.
