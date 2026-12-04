---
id: FR-419
title: "One step-order rule for caller-funded native actions"
type: FR
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-418
    type: depends_on
---
# FR-419: One step-order rule for caller-funded native actions

## Description

Every kernel owner that performs native actions under a caller's funding SHALL admit each step before performing it, in the order below. The rule states which caller events a step has and how they relate; it does not fix one event sequence for all owners. [FR-418](./FR-418-caller-funded-value-operations.md) instances it for `ValueFundingRequest`.

## Inputs

One step of one operation: an allocation step, or a copy, write or traversal step. The caller's funding capability.

## Outputs

The operation's result, or the caller's first denial returned as the original error.

## Behavior

1. A step SHALL be one native action sequence for one operation: an allocation step, or a copy or write step.
2. Work: the owner SHALL request admission of each real traversal, iteration or copy step before it runs. The owner SHALL NOT prepay unread future entries. A copy's Work precedes the write of the copy, before or after its allocation. The owner SHALL request the Work of a move the allocator performs before the Capacity request of that allocation; that move is not a separate copy step. In `ValueFundingRequest` Work is `Work`.
3. Retain: the actual newly initialized length (bytes, limbs or slots), including initialization inside spare capacity, SHALL be admitted before the allocation that serves it. Moved or replaced initialized data SHALL NOT be admitted again. Length SHALL NOT be inferred from capacity. In `ValueFundingRequest` Retain is `InitializeInteger` and `InitializePayload`.
4. Capacity: the owner SHALL request the full next physical block as a separate caller admission event after Retain. The owner SHALL return a denial in its own form (the original caller error for a funding callback), distinct from an allocator failure. The owner SHALL return count and layout impossibility before any admission event of the step. A release SHALL NOT refund. In `ValueFundingRequest` Capacity is `Reserve`.
5. Batch: a batched growth SHALL be preceded by one Retain for exactly the entries the step will certainly initialize, with no admission event in between. Otherwise the owner SHALL grow per entry, so each entry's Retain precedes the growth that serves it. An owner SHALL NOT prepay entries a later event could deny. No exemption applies: a reservation sized by a count pass SHALL NOT precede the Retain it serves, so its Capacity request waits for the first write and follows that write's Retain. Spare capacity beyond the first exact allocation is permitted.
6. Perform: the owner SHALL allocate and write only after the step's Work, Retain and Capacity events are admitted. A step that initializes no new length, such as a moved value, has Capacity with no Retain.
7. First denial: the first denial or cancellation SHALL be returned as the original error. A denied event SHALL consume nothing. No later action, allocation, write or partial product SHALL follow, and the consumed prefix SHALL be exact.
8. Units: Work, Retain and Capacity amounts are separate and SHALL NOT be converted or summed by this rule.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-419-AC-1 | For a test owner, with every event permitted the replay helper records the event trace; denying each event index in turn returns the original error, records no later event, and leaves a trace equal to the all-permit prefix. | Test |
| FR-419-AC-2 | With limits derived from the measured all-permit total, zero and N-1 grants are denied with the original error, and N and N+1 grants succeed with the all-permit outcome. | Test |
| FR-419-AC-3 | A classifier-based check over a trace that carries native allocation and write markers accepts an owner whose events run Retain then Capacity then allocation then Work then write, the same owner with its Work before the Retain or before the allocation, and an owner whose moved value has Capacity and allocation with no Retain. | Test |
| FR-419-AC-4 | An owner step with an impossible count or layout returns Capacity before its first Work, Retain or Capacity event. | Test |
| FR-419-AC-5 | The replay helper is generic over the caller's event type, is available only behind a feature that does not imply `test-support`, and adds no charging trait, tariff or receipt. | Inspection |
| FR-419-AC-6 | The step-order check rejects an owner that allocates before Capacity, writes before Retain or Work, requests Capacity before Retain with any Work between them, or writes after an allocation that had no Retain unless a step end or an allocation with a Retain comes between them (the count-pass order with the allocation first). | Test |
| FR-419-AC-7 | A step-end marker in the trace ends the step: Work, Retain or Capacity admitted before it does not count for a later step's write, so a Retain from a step that allocates and never writes, and the Work of a worklist pop, are not carried into a later write. | Test |
| FR-419-AC-8 | The real copy-text, moved-value, push and funded rendering owners pass the step-order check, as do the literal semantic-value append trace and an IR-shaped trace. | Test |

## Dependencies

[FR-418](./FR-418-caller-funded-value-operations.md) owns the funding request vocabulary this rule orders. [FR-391](./FR-391-fallible-effective-identity-copy.md) owns the typed error envelope.
