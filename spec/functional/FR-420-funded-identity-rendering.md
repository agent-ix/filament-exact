---
id: FR-420
title: "Original NodeKey and EffectiveId rendering"
type: FR
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-418
    type: depends_on
  - target: ix://agent-ix/filament-exact/FR-419
    type: depends_on
  - target: ix://agent-ix/filament-exact/FR-413
    type: references
---
# FR-420: Original NodeKey and EffectiveId rendering

## Description

NodeKey Display and Debug and EffectiveId Debug SHALL preserve canonical rendering. The former callback-funded rendering interface and event-order contract are retired. Callers use the ordinary formatting traits for already-owned identities.

## Behavior

1. Existing identity renderers preserve punctuation, escaping, owner order and wrappers.
2. Ordinary rendering uses one traversal and supports deep identities without recursion on the host stack.
3. Former caller-policy admission notifications and event-sequence requirements are retired.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-420-AC-1 | ⛔ RETIRED (QSL-4936). The parallel callback-funded rendering route is removed. | Withdrawn |
| FR-420-AC-2 | ⛔ RETIRED (QSL-4936). Callback event refusal is removed. | Withdrawn |
| FR-420-AC-3 | ⛔ RETIRED (QSL-4936). Cumulative grant and notification prefix are removed. | Withdrawn |
| FR-420-AC-4 | ⛔ RETIRED (QSL-4936). Bounded storage failure taxonomy is owned by FR-418; this former parallel renderer is removed. | Withdrawn |
| FR-420-AC-5 | Ordinary rendering preserves canonical spelling and deep keys render on a small stack. | Test |

## Dependencies

[FR-413](./FR-413-node-key-text-and-json-wire-form.md) owns the NodeKey identity.
