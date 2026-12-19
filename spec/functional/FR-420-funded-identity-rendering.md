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

Bounded NodeKey and EffectiveId rendering SHALL preserve canonical spelling with a live output and worklist owner. `NodeKey::to_identity_text`, `NodeKey::to_debug_text` and `EffectiveId::to_debug_text` return an admitted `IdentityText` or typed `Stop`. Host Debug reports bounded-size structural metadata; the canonical text is obtained through the bounded renderer.

## Behavior

1. Existing identity renderers preserve punctuation, escaping, owner order and wrappers.
2. Bounded rendering uses one iterative traversal, polls cancellation and reserves each replacement block before growth.
3. Former caller-policy admission notifications and event-sequence requirements are retired.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-420-AC-1 | ⛔ RETIRED (QSL-4936). The parallel callback-funded rendering route is removed. | Withdrawn |
| FR-420-AC-2 | ⛔ RETIRED (QSL-4936). Callback event refusal is removed. | Withdrawn |
| FR-420-AC-3 | ⛔ RETIRED (QSL-4936). Cumulative grant and notification prefix are removed. | Withdrawn |
| FR-420-AC-4 | ⛔ RETIRED (QSL-4936). The former callback renderer is removed; typed storage failure is owned by FR-418. | Withdrawn |
| FR-420-AC-5 | The bounded renderer preserves the canonical spelling of the structural identity, retains live output bytes, succeeds at the exact live peak, returns a workspace denial one byte below it and observes cancellation without retaining partial output. Deep identities render using iterative storage. | Test |

## Dependencies

[FR-413](./FR-413-node-key-text-and-json-wire-form.md) owns the NodeKey identity.
