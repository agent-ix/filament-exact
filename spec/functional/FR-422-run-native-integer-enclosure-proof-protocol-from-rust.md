---
id: FR-422
title: "Run the native integer enclosure proof protocol from Rust"
type: FR
relationships:
  - target: ix://agent-ix/filament-exact/FR-384
    type: references
  - target: ix://agent-ix/filament-exact/AD-003
    type: references
---

# FR-422: Run the native integer enclosure proof protocol from Rust

## Description

The repository SHALL run its two native-integer mathematical enclosure SMT
proofs and their protocol controls from a Rust executable. The runner SHALL
preserve the existing evidence directory and JSON receipt contract of
`scripts/native_integer_enclosure.py` and SHALL state that mathematical SMT
success alone does not qualify the native Rust bridges, their composition or
FR-384's Kani obligation.

## Inputs

- The exact solver executable path, passed as `--solver`.
- A new output directory, passed as `--output-dir`.
- An optional whole-protocol timeout in seconds, default 600 and never greater
  than 600.
- The repository's `proofs/native_integer/interval_enclosure.smt2`,
  `proofs/native_integer/integer_real_embedding.smt2` and
  `proofs/native_integer/composition.json`.

## Outputs

- The same per-case evidence tree and JSON document fields as the existing
  Python runner.
- A `report.json` that reports whether the mathematical protocol passed,
  keeps native enclosure qualification false, and keeps Kani C2 verification
  false.
- A nonzero process exit when the solver times out, errors, returns malformed
  output, violates an expected result, or fails a control, using only the
  failure evidence records the existing runner already writes.

## Behavior

The Rust runner SHALL accept the same command-line contract as the existing
runner: required `--solver` and `--output-dir`, and optional `--timeout` in
`(0, 600]` seconds with default 600. The output directory SHALL be newly
created; the runner SHALL refuse an existing path. The runner SHALL invoke
the solver as the selected executable with `-in`, and the complete protocol SHALL remain
bounded by the requested timeout and run only in the canonical 16 GiB,
zero-swap proof scope.

The runner SHALL validate that `interval_enclosure.smt2` remains exactly the
unbounded `QF_NRA` theorem with six declared Real variables, the six declared
premises, the four-corner enclosure negation and `check-sat`. It SHALL run the
unbounded Int-to-Real embedding query without adding native-width assumptions
to either theorem. SAT controls alone use the full signed32 integer
population.

The protocol SHALL retain these cases and expected verdicts: the healthy real
enclosure and Int-to-Real embedding (`unsat`); base nonvacuity, all nine
interval sign combinations, the three signed32 extreme witnesses, the
weakened-corner mutant, the arithmetic mutant and the missing-membership
mutant (`sat`); contradictory membership and contradictory sign case
(`unsat`). Every SAT model SHALL bind exactly the six declared variables,
contain signed32 integral values, satisfy its original premises where
required, and pass the independent exact arithmetic check for its case.
Timeout, unknown, malformed output or model, missing case, tool error or a
control with the wrong result SHALL never count as protocol success.

For each case in a successful protocol, the runner SHALL write `query.smt2`,
`argv.json`, `stdout.txt`, `stderr.txt` and `result.json` under the same case
directory and with the same field names and meanings as the current runner.
When the solver times out, the runner SHALL write the existing timeout
`result.json` shape (`name`, `status: "TIMEOUT"`, `acceptance: false`) and
retain captured output. For other failures, the runner SHALL preserve the
existing query, argv, stdout and stderr files and nonzero exit behavior without
inventing a new `result.json` or failure-report schema. When the protocol
completes successfully, the runner SHALL write `report.json` with the existing top-level fields,
including `method`, `mathematical_protocol_passed`, `native_enclosure_qualified`,
`native_qualification_requires`, `kani_C2_verified`, `elapsed_seconds` and
`results`. The runner SHALL always set `native_enclosure_qualified` and
`kani_C2_verified` to false; it SHALL never update those flags from solver
results, bridge receipts or composition. An SMT receipt SHALL not be presented
as a Kani PASS.

The Rust implementation replaces the Python runner as the maintained entry
point. It SHALL not invoke Python, shell out to a wrapper script, or change the
mathematical theorem, the case names, evidence paths, receipt schema, solver
contract or qualification boundary.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-422-AC-1 | The Rust executable accepts the existing solver/output/timeout arguments, rejects an existing output directory and a timeout outside `(0, 600]`, invokes the selected solver with `-in`, and does not invoke Python or a shell wrapper. | Test (TC-971) |
| FR-422-AC-2 | The runner checks the exact unbounded `QF_NRA` theorem schema and runs the unbounded Int-to-Real embedding without signed32 assumptions; only SAT controls constrain values to signed32. | Test (TC-971) |
| FR-422-AC-3 | The two healthy theorems return `unsat`; nonvacuity, nine sign cases, three extreme cases and three mutants return `sat`; the two contradiction controls return `unsat`; every SAT model passes the case-specific exact arithmetic validation. | Test (TC-971) |
| FR-422-AC-4 | In a successful run, every case writes the same five evidence files and preserves the current case result fields; the successful run writes the same `report.json` schema. A timeout writes the existing TIMEOUT `result.json` shape. Other solver, malformed output/model, missing case, or control failures preserve captured per-case query/argv/stdout/stderr evidence and the nonzero exit behavior without a new receipt schema or successful `report.json`. | Test (TC-971) |
| FR-422-AC-5 | `report.json` keeps `native_enclosure_qualified` and `kani_C2_verified` false and states that Rust bridge receipts plus reviewed composition are separately required; an SMT-only success is never described as native or Kani verification. | Test (TC-971) |

## Dependencies

- [FR-384](./FR-384-admitted-native-integer-refinement.md) owns the native
  integer refinement and Kani obligations that the SMT protocol does not
  discharge.
- [AD-003](../assurance/AD-003-bounded-integer-representation.md) records the
  bounded-integer proof boundary and composition decision.
- `proofs/native_integer/composition.json` records the separate production
  bridge obligations and the interpretation of these mathematical proofs.
