---
id: FR-414
title: "The kernel carries the undefined reason malformed-number as Undefined::MalformedNumber"
type: FR
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-specification/FR-478
    type: references
---
# FR-414: The kernel carries the undefined reason malformed-number as Undefined::MalformedNumber

> **Bounded execution revision:** FR-359, FR-418 and FR-421 supersede ordered accounting and cumulative-limit obligations in this document. Assertions or procedures that require work pricing, charge events or counts, predicted workspace as a semantic value-limit, or cancellation encoded as an accounting denial are retired. The remaining semantic, storage and type obligations remain active under the new typed-stop and admission contracts.

## Description

The `filament-exact` kernel SHALL provide `Undefined::MalformedNumber { scalar_index }`, the exact carrier of the FSpec undefined reason `malformed-number`. It carries the zero-based scalar index in the spelling scanned by a text-to-number conversion whose operand fails the production of its target (FSpec FR-478).

## Use case

A claim converts a text field with `convert<Int[0, 99]>(t)`. The field holds `abc`. The evaluator returns `Undefined::MalformedNumber { scalar_index: 0 }` at the `convert` node.

## Inputs

- The scanner's reached scalar index as a `u64`.

## Outputs

- `Undefined::MalformedNumber { scalar_index }` carried by the existing semantic stop.

## Behavior

1. **Spelling.** `MalformedNumber` SHALL be a public `Undefined` variant with one required `u64` field, `scalar_index`. The index participates in equality and hashing.
2. **Mapping.** The existing native result leaf SHALL carry the scalar index and refuse a malformed-number variant missing it. FSL maps the typed stop to the reason `malformed-number` with index detail under FR-478. The variant is shared across the twelve conversions and carries no operand text.
3. **Where it is produced.** An evaluator produces it at a `filament.op.text.*` or `filament.op.string.*` conversion node, after the operand charges and any normalization charges and before any target-step charge, with no value (FSpec FR-478 "Accounting"). A text that is a number but lies outside `T` is a refusal, never `MalformedNumber`.
4. **Kind of outcome.** `MalformedNumber` is an undefined outcome. It is never a refusal, an incomplete record or a `CheckedInvariantCause`, and it carries no caller cause (FR-090).

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-414-AC-1 | The typed undefined stop carries its scalar index and has no completed value. A clone preserves the index. The existing native result leaf round-trips the stop and refuses a leaf missing the index. | Test (TC-962) |
| FR-414-AC-2 | The public variant requires a single `u64` scalar index and its doc comment describes the text-to-number condition and scanner coordinate. | Inspection (TC-962) |
| FR-414-AC-3 | Every malformed text-to-number conversion uses the same `Undefined` variant. | Inspection (TC-962) |

## Status

Specified, not yet implemented on main.

## Dependencies

- FSpec `ix://agent-ix/filament-specification/FR-478` "Number grammar" and "Value and outcomes" define when a text is not a number and give the undefined reason `malformed-number`; the native-diagnostics catalog lists the reason.
- [FR-090](./FR-090-kernel-outcome-carries-no-caller-cause.md) keeps kernel outcomes free of caller causes.
- The falsifying controls are [TC-962](../test-cases/TC-962-undefined-malformed-number.md).
