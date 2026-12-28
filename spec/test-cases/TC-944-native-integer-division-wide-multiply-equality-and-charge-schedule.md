---
id: TC-944
title: "Native division, i64 multiply, equality and charge schedule against the Integer path"
type: TC
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-397
    type: verifies
---
# TC-944: Native division, i64 multiply, equality and charge schedule against the Integer path

## Description

Verify the surviving criteria of [FR-397](../functional/FR-397-native-integer-division-wide-multiply-equality-and-charge-schedule.md) under the bounded-execution contract.

## Test Procedure

- FR-397-AC-1. For each of the three division laws and both members, and modulo, native results, zero-divisor undefined causes and domain refusals agree with Integer divide/modulo over every sign combination, zero, i128::MIN/MAX, -1 and width boundaries, on the common admitted domain.
- FR-397-AC-2. Wide native i64 multiply agrees with general exact integer multiplication at (3037000499,3037000499), (-3037000499,3037000499), (i64::MIN,1), (i64::MIN,-1), (3037000500,3037000500), zero and one, subject to its declared carrier admission.
- FR-397-AC-3. Native integer equality agrees with planned equality for equal, unequal, signed and mixed-width operands. Boolean evaluation agrees with complete And, Or, Implies and Not truth tables.
- FR-397-AC-5. Native Boolean equality over all four pairs agrees with planned equality under fitting scalar occurrences and refuses zero occurrences.
- FR-397-AC-8. Run Verus on the actual widening and retention functions. Require the universal exact-product theorem and its composition with the production signed-i64 retention helper; verify that the emitted definition shares the production body. Check the native evaluator's typed rejection of a signed-extremum product outside the i64 range before caller admission. The unsigned-widening control must fail at the production product postcondition.
- FR-397-AC-9. Run the Verus proof of the production interval-decision helper shared by both evaluators for arbitrary signed-i64 operand pairs and independently chosen ordered i128 result endpoints. With both actual evaluators, check exact endpoint acceptance, lower- and upper-side interval refusals carrying the original ordered i128 endpoints, and a representative negative product. Exercise i64 capacity rejection before caller admission, magnitude limit, denied refusal storage and cancellation with the production owners.

## Expected Results

The independent semantic controls in the procedure return the specified exact decisions, values or refusals. Where a case exercises size or storage admission, an admitted exact fit completes and the corresponding denied case returns its applicable typed stop, with no partial completed value and temporary reservations released.

## Status

Current evidence is identified by the executable trace bindings for the criteria above. The former cumulative accounting and notification assertions are retired.
