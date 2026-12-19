---
id: FR-359
title: "Kernel value admissions and typed stops"
type: FR
relationships: []
---
# FR-359: Kernel value admissions and typed stops

## Description

The kernel SHALL accept immutable shared bounds and SHALL report operation failures with one typed stop. Each semantic operand and result shall fit its applicable value limits. Size admission shall not count cumulative work or retained values.

## Behavior

1. `Bounds` SHALL hold eight immutable maxima and a shared cancellation handle: `integer_bits`, `decimal_digits`, `scale_expansion`, `text_input_bytes`, `text_scalars`, `normalized_scalars`, `unit_edges`, and `value_occurrences`. Zero is a real maximum. Callers supply their policy; copying or borrowing bounds shall neither spend nor replenish a counter.
2. A semantic operand exceeding a limit SHALL be refused before its operation uses it. A semantic result exceeding a limit SHALL be refused before publication. When an admitted workspace can produce a fitting result, a conservative upper estimate exceeding the value limit alone shall not refuse the operation. A decisive lower estimate may refuse before computation.
3. `Stop` SHALL distinguish `ValueLimit`, `Cancelled`, `Semantic`, and `Physical`. Value-limit data shall identify the limit, bound and needed amount, which is exact, at least, or unrepresentable in the named unit. Semantic failures preserve the typed undefined and refusal causes. Physical causes distinguish native allocation failure, representation capacity and logical storage admission denial.
4. Operations SHALL apply raw-input and operand preconditions, decisive cheap result lower-bound checks, and workspace admission before computation. Each operation SHALL document the order of simultaneously decidable failures. Cancellation shall be polled at entry and within size-dependent work. Actual result checks happen after computation and before publication.
5. An uncomputed result shall not take precedence over workspace, allocation or observed cancellation. A cancelled operation shall preserve its observed cause, return no partial result and release its temporary storage.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-359-AC-1 | For each of the eight limits the exact bound is admitted and the next amount returns a value-limit stop carrying the correct limit, bound and needed amount. | Test |
| FR-359-AC-2 | Shared bounds and repeated admissions do not change a bound or consume a cumulative allowance. | Test |
| FR-359-AC-3 | Admitted near-bound operands that subtract to a fitting result succeed; an over-bound operand fails even with a tiny result. | Test |
| FR-359-AC-4 | Exact, lower-bound and unrepresentable sizes retain their distinction; the four stop categories and nested causes remain distinct through the operation boundary. | Test |
| FR-359-AC-5 | Simultaneously decidable failures follow the operation's documented order. | Test |
| FR-359-AC-6 | Public exports contain no work-pricing, admission-count, ordered-charge, or cumulative-accounting interfaces. | Inspection |

## Dependencies

The caller supplies bounds; FR-368 defines the closed value-limit vocabulary, FR-418 live storage, and FR-421 cancellation.
