---
id: TC-971
title: "Rust native integer enclosure proof protocol"
type: TC
relationships:
  - target: ix://agent-ix/filament-exact/FR-422
    type: verifies
---

# TC-971: Rust native integer enclosure proof protocol

## Description

Run the native integer mathematical enclosure protocol from the Rust
executable and compare its solver invocations, control results and evidence
receipts with FR-422.

## Test Procedure

Use a fake solver for deterministic argument, output, timeout and failure
controls, then the pinned real solver for the mathematical proof cases. Run in
the canonical 16 GiB, zero-swap proof scope and compare each emitted case
directory and `report.json` with the existing Python runner's evidence
contract. Do not infer or claim native bridge or Kani qualification from this
test.

## Vectors

| Vector | Mutation | Expected disposition |
| --- | --- | --- |
| RP-01 | Run the two healthy theorem files and all controls from a fresh output directory | The healthy enclosure and Int-to-Real embedding are `unsat`; nonvacuity, nine sign cases, three extremes and three mutants are `sat`; contradictory membership and sign are `unsat`; each SAT model passes its exact case validator (FR-422-AC-2, FR-422-AC-3) |
| RP-02 | Supply a nonfresh output directory, timeout 0 or greater than 600, malformed healthy theorem, or solver command without the expected `-in` argument | The runner refuses or fails before reporting protocol success and records the input or theorem failure (FR-422-AC-1, FR-422-AC-2) |
| RP-03 | Make the solver return unknown, a wrong verdict, malformed model, nonzero exit, stderr, or timeout in one selected case | The process exits nonzero and preserves the existing query/argv/stdout/stderr evidence. A timeout writes the existing TIMEOUT `result.json` shape; other failures invent no result/report schema; no failure produces a successful `report.json` (FR-422-AC-4) |
| RP-04 | Complete a valid full protocol | Every case directory has `query.smt2`, `argv.json`, `stdout.txt`, `stderr.txt` and `result.json`; `report.json` retains the existing schema and leaves native qualification and Kani C2 verification false (FR-422-AC-4, FR-422-AC-5) |

## Expected Results

The Rust runner retains the Python protocol's invocation and evidence
contract. All healthy theorems and positive controls return their declared
solver verdicts, all mutants and contradictions exercise their required
controls, and every SAT model is checked independently. A tool or protocol
failure remains visible and cannot become success. A mathematical protocol
pass does not discharge FR-384's production bridge, composition or Kani
obligations.
