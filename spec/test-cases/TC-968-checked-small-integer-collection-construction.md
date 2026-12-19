---
id: TC-968
title: "Checked small-integer collection construction"
type: TC
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-418
    type: verifies
---
# TC-968: Checked small-integer collection construction

> **Bounded execution revision:** FR-359, FR-418 and FR-421 supersede ordered accounting and cumulative-limit obligations in this document. Assertions or procedures that require work pricing, charge events or counts, predicted workspace as a semantic value-limit, or cancellation encoded as an accounting denial are retired. The remaining semantic, storage and type obligations remain active under the new typed-stop and admission contracts.

## Description

Verify FR-418-AC-14 against the specialized small-integer constructor and the ordinary bounded collection path.

## Test Procedure

1. For Sequence, Set, Bag and OrderedSet with Integer elements and bound [0,3], compare empty, singleton, exact-fit, one-over and duplicate inputs. Compare typed outcomes, completed order and multiplicity.
2. For input [2,1,2], expect Sequence [2,1,2], OrderedSet [2,1], Set [1,2] and Bag [1,2,2].
3. With Int[-2,2], supply [0,3]. Expect a typed construction refusal at Element(1). A noninteger declared type refuses Element(0).
4. Check exact retained occurrence, one-over occurrence, exact admitted source storage and denial before sort workspace. Compare both constructor paths and release the completed result to check reclamation.
5. Use [1,1,2,3] with maximum three. Unique collections admit three distinct members. Sequence and Bag refuse four occurrences.
6. The pure sequence agreement harness selects every active length of arbitrary arrays of full-width i64 values, retains both owners, and checks each corresponding input position. Its bounded storage setup is separate from the former accounting assertions.

## Expected Results

Both entry paths converge on the same grouping algorithm and return the same canonical value or applicable typed stop. Source capacity and distinct result occurrences are independently admitted. The sequence proof retains the mathematical prefix relation.
