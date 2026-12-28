---
id: FR-397
title: "Native integer division, i64-wide multiply, Integer and Boolean equality and charge schedule entries charge identically to the Integer path"
type: FR
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-384
    type: references
  - target: ix://agent-ix/filament-exact/FR-362
    type: references
  - target: ix://agent-ix/filament-spec-language/FR-562
    type: references
---
# FR-397: Native integer division, i64-wide multiply, Integer and Boolean equality and charge schedule entries charge identically to the Integer path

> **Bounded execution revision:** FR-359, FR-418 and FR-421 supersede ordered accounting and cumulative-limit obligations in this document. Assertions or procedures that require work pricing, charge events or counts, predicted workspace as a semantic value-limit, or cancellation encoded as an accounting denial are retired. The remaining semantic, storage and type obligations remain active under the new typed-stop and admission contracts.

## Description

When a generated-code consumer evaluates an operation on native operands (FR-384) that its checked bounds prove fits a machine word, the exact kernel SHALL expose a native entry for division, modulus, an i64-wide multiply, Integer equality and Boolean equality, and a charge-only entry, so that the consumer can skip the arbitrary-precision call and still produce the value, the refusal and the Meter charge sequence of the existing `Integer` path. FSL FR-562 (AC-2, AC-3, AC-4) is the consuming requirement. This requirement adds no new charge point, amount or refusal type.

## Inputs

- `NativeInteger` operands, an optional native result interval (absent is the mathematical domain), a `DivisionProfile` and `DivisionMember` for `div`/`rem`, and a `&mut Meter`.

## Outputs

- `evaluate_native_integer_division`, `evaluate_native_integer_modulo` and `evaluate_native_integer_equality`, each returning `Outcome` of `NativeInteger` or `bool`.
- `evaluate_native_boolean_equality`, returning `Outcome` of `bool`.
- `evaluate_native_integer_multiply_i64`, returning `Result<Outcome<NativeInteger>, NativeIntegerAdmissionError>`.
- `charge_native_integer_schedule` over `NativeIntegerSchedule`, returning `Outcome<()>`.

## Behavior

1. **Division and modulus.** `evaluate_native_integer_division` and `evaluate_native_integer_modulo` return, for the same values, the value, `Undefined(DivisionByZero)` and `DivisionOutOfDomain` / `ModuloOutOfDomain` refusals of `divide` and `modulo`, under the truncating, floor and Euclidean laws, and charge the four `integer-division.*` or `integer-modulus.*` points in the same order and amounts, a zero divisor stopping after the operands charge. The one quotient outside the i128 carrier, `i128::MIN` divided by `-1`, is not in any native domain: with a result interval it is refused as out of that interval, without one it is refused as the native capacity breach, after the same charges as `divide` makes up to and including `*.domain`. The kernel `divide` completes with 2^127 there, so a consumer must fall back to the `Integer` path for it: no checked bound can prove this case fits.
2. **i64-wide multiply.** `evaluate_native_integer_multiply_i64` accepts operands that are signed 64-bit whose exact product is signed 64-bit, so every pair within `[-3037000499, 3037000499]` is accepted and `3037000500` squared is not. An operand outside signed 64-bit, or a product outside it, is a typed `NativeIntegerAdmissionError` returned before any charge; no product wraps or saturates. Accepted products, the optional result-interval refusal and the charges equal the `Multiply` of `evaluate_integer_arithmetic`. The signed32 `Multiply` plan of FR-384 is unchanged.
3. **Equality and Boolean.** `evaluate_native_integer_equality` returns whether the two payloads are equal and charges the `equality.plan-form`, `equality.plan`, `equality.pair` and `equality.result-retain` points `planned_equality` charges for two `Integer` values, for operands of any width. The Boolean connectives over native `bool` operands are `evaluate_boolean` and `retain_boolean`, which charge only `boolean.result-retain` and are unchanged.
4. **Charge-only entry.** `charge_native_integer_schedule` charges, and computes nothing, the success-path schedule of the named native arithmetic, i64 multiply, division, modulus, ordering or equality operation, and returns `Undefined(DivisionByZero)` after the operands charge for a zero divisor. The evaluators and this entry call the same charge functions, and the `Integer` division and equality paths call those functions too, so the amounts and order cannot differ. It is success-path only: a consumer uses it after its bounds prove that the result and any result domain are satisfied.

5. **Boolean equality.** `evaluate_native_boolean_equality` over two native `bool` operands returns whether they are equal and charges the `equality.plan-form`, `equality.plan`, `equality.pair` and `equality.result-retain` points `planned_equality` charges for two `Boolean` values, with the same four charges, in the same order and with the same units as `evaluate_native_integer_equality`, and not the `boolean.result-retain` point of `retain_boolean`.

6. **Native equality schedule.** `evaluate_native_boolean_equality` and `evaluate_native_integer_equality` make their four charges as all-`u64` requests, and return the value, outcome, charge events and counters of `planned_equality` over two operands of their type.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-397-AC-1 | For each of the three division laws and both members, and modulo, native results, zero-divisor undefined causes and domain refusals agree with Integer divide/modulo over every sign combination, zero, i128::MIN/MAX, -1 and width boundaries, on the common admitted domain. | Test (TC-944) |
| FR-397-AC-2 | Wide native i64 multiply agrees with general exact integer multiplication at (3037000499,3037000499), (-3037000499,3037000499), (i64::MIN,1), (i64::MIN,-1), (3037000500,3037000500), zero and one, subject to its declared carrier admission. | Test (TC-944) |
| FR-397-AC-3 | Native integer equality agrees with planned equality for equal, unequal, signed and mixed-width operands. Boolean evaluation agrees with complete And, Or, Implies and Not truth tables. | Test (TC-944) |
| FR-397-AC-4 | ⛔ RETIRED (QSL-4936) — former numbered accounting points, charge-only interface or cumulative counters. | Withdrawn |
| FR-397-AC-5 | Native Boolean equality over all four pairs agrees with planned equality under fitting scalar occurrences and refuses zero occurrences. | Test (TC-944) |
| FR-397-AC-6 | ⛔ RETIRED (QSL-4936) — former numbered accounting points, charge-only interface or cumulative counters. | Withdrawn |
| FR-397-AC-7 | ⛔ RETIRED (QSL-4936) — former numbered accounting points, charge-only interface or cumulative counters. | Withdrawn |
| FR-397-AC-8 | Verus proves that the production wide multiplication primitive returns the mathematical product embedded in i128 for every pair of signed i64 inputs, and proves that composition with the production retention helper returns that exact product iff it fits the inclusive signed-i64 range. The verifier input is the production module, and its emitted definition has the same body. A focused production evaluator test checks typed rejection of a signed-extremum product outside the i64 range before caller admission. An unsigned-widening mutant fails the production product postcondition. | Test (TC-944) |
| FR-397-AC-9 | For every pair of signed i64 inputs whose mathematical product fits i64, with independently chosen ordered i128 result endpoints, both production evaluators return that product when the caller's limits and storage admit evaluation and the interval includes it. On either side of the interval they return the original two endpoints in `IntegerOutOfDomain` when materialization is admitted. Verus proves the production interval-decision helper shared by both evaluators for every signed-i64 pair and ordered i128 endpoint pair. Focused production tests check evaluator integration and distinguish typed capacity errors, result-size stops, denied refusal storage and cancellation. | Test (TC-944) |

## Notes

That the schedule performs no arbitrary-precision arithmetic is by construction (the requests of AC-6 and the `u64` plan charge of AC-7) and is not otherwise observable on the host; the Kani proof of the consuming harness is the check on it.

## Status

Implemented.

## Dependencies

- [FR-384](./FR-384-admitted-native-integer-refinement.md) owns the native carrier, admission and the signed32 `Multiply` plan.
- FSL FR-562 owns the consuming fast-path rule.
- The `filament-contract-codegen` Kani-tractable healthy-clause harness (IR-1022) consumes `evaluate_native_boolean_equality`.
