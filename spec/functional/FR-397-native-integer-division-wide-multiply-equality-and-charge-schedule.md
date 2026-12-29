---
id: FR-397
title: "Native integer division, i64 multiplication, and scalar equality"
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
# FR-397: Native integer division, i64 multiplication, and scalar equality

## Description

When checked operands fit the native carrier, the kernel SHALL provide native division, modulus, signed i64 multiplication, integer equality, and Boolean equality. These entries preserve the values and typed refusals of the general arithmetic route on the common admitted domain.

## Inputs

- The native operands and immutable `Bounds`.
- An optional native result interval for division, modulus, and multiplication. When absent, the domain is mathematical.
- The division profile and exposed member for division.

## Outputs

- `evaluate_native_integer_division` and `evaluate_native_integer_modulo` return an `Outcome<NativeInteger>`.
- `evaluate_native_integer_multiply_i64` returns `Result<Outcome<NativeInteger>, NativeIntegerAdmissionError>`.
- `evaluate_native_integer_equality` and `evaluate_native_boolean_equality` return `Outcome<bool>`.

## Behavior

1. Division and modulus preserve exact results, division by zero, and domain refusals under the applicable division law. The quotient of i128::MIN divided by minus one lies outside the native carrier. A supplied native result interval refuses it as out of range. Without an interval, the native entry returns a capacity breach.
2. Signed i64 multiplication accepts signed i64 operands whose mathematical product fits signed i64. An operand or product outside that carrier returns typed admission failure. The kernel checks the exact product and optional result interval under the supplied value bounds.
3. Native integer and Boolean equality compare their operands under the applicable value bounds and return the same decision as general equality.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-397-AC-1 | For each of the three division laws and both members, and modulo, native results, zero-divisor undefined causes and domain refusals agree with Integer divide/modulo over every sign combination, zero, i128::MIN/MAX, -1 and width boundaries, on the common admitted domain. | Test (TC-944) |
| FR-397-AC-2 | Wide native i64 multiply agrees with general exact integer multiplication at (3037000499,3037000499), (-3037000499,3037000499), (i64::MIN,1), (i64::MIN,-1), (3037000500,3037000500), zero and one, subject to its declared carrier admission. | Test (TC-944) |
| FR-397-AC-3 | Native integer equality agrees with planned equality for equal, unequal, signed and mixed-width operands. Boolean evaluation agrees with complete And, Or, Implies and Not truth tables. | Test (TC-944) |
| FR-397-AC-5 | Native Boolean equality over all four pairs agrees with planned equality under fitting scalar occurrences and refuses zero occurrences. | Test (TC-944) |
| FR-397-AC-8 | Verus proves that the production wide multiplication primitive returns the mathematical product embedded in i128 for every pair of signed i64 inputs, and proves that composition with the production retention helper returns that exact product iff it fits the inclusive signed-i64 range. The verifier input is the production module, and its emitted definition has the same body. A focused production evaluator test checks typed rejection of a signed-extremum product outside the i64 range before caller admission. An unsigned-widening mutant fails the production product postcondition. | Test (TC-944) |
| FR-397-AC-9 | For every pair of signed i64 inputs whose mathematical product fits i64, with independently chosen ordered i128 result endpoints, both production evaluators return that product when the caller's value limits admit evaluation and the interval includes it. On either side of the interval they return the original two endpoints in `IntegerOutOfDomain` when materialization is admitted. Verus proves the production interval-decision helper shared by both evaluators for every signed-i64 pair and ordered i128 endpoint pair. Focused production tests check evaluator integration and distinguish typed capacity errors, result-size stops and interval refusals. | Test (TC-944) |

FR-397-AC-4, FR-397-AC-6, and FR-397-AC-7 are retired.

## Status

Implemented.

## Dependencies

- [FR-384](./FR-384-admitted-native-integer-refinement.md) owns the native carrier, admission and the signed32 `Multiply` plan.
- FSL FR-562 owns the consuming fast-path rule.
- The `filament-contract-codegen` Kani-tractable healthy-clause harness (IR-1022) consumes `evaluate_native_boolean_equality`.
