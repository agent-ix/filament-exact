# IR-1697 native float qualification

ADR-005 X3 calls for measurements of the actual native instruction with
the selected width, operand domain and rounding law. The nearest-even
pairs below are the nine uncovered pairs in the X3 register.

| Width | Instructions | Required native evidence |
| --- | --- | --- |
| Binary32 | Divide, square root, fused multiply-add | Complete, disjoint coverage of decoded classes and exponent gaps, with an independently discriminating mutation per instruction |
| Binary64 | Add, subtract, multiply, divide, square root, fused multiply-add | Complete, disjoint coverage of decoded classes and exponent gaps, with an independently discriminating mutation per instruction |

The production Exact float carrier evaluates an integer-backed bit kernel.
Its results include the defined NaN payload, exception flags, rounding
provenance and typed stops. Rust primitives expose result bits, and NaN
payload selection is platform-dependent. A host comparison can check
deterministic result bits and NaN class, while Exact's owner establishes
the payload and flag behavior. A full native row needs an actual adapter
that preserves those observations and an applicable proof for that adapter.

For any installed proof, record the exact source and command, operand and
result ABI, domain, rounding, tool and dependency versions, artifact
identity, reached covers, intended mutation and any concrete playback.
Each trial has one 300-second deadline and one 16,000,000,000-byte
process-tree ceiling through compilation, verification, replay and cleanup.
[ADR-005 qualification register](https://github.com/agent-ix/filament-specification/blob/a40aadd025b6cd14fcf8d9b0776fa9d22f91a3fe/spec/decisions/ADR-005-kani-generation-ownership.md#10-qualification-scale-and-experiments)

## Existing evidence

The retained Codegen kernel-2 results record 600-second misses for all
nine pairs. The separate guarded Verus diagnostic verifies binary64 add
and multiply over finite operands with non-NaN modeled results, and rejects
the wrong right operand at `1.0` and `2.0`. The four local assumptions apply
only to that guarded diagnostic. Production admission and exceptional cases
still need evidence.
[Codegen scalar table](https://github.com/agent-ix/filament-contract-codegen/blob/5d33b893/docs/qualification/ir1530-general-route-scalar-table.json)
[Codegen guarded Verus diagnostic](https://github.com/agent-ix/filament-contract-codegen/blob/f6ee3007a9b3cfb61b7b0f6dc35e4a1fa104ae80/docs/qualification/ir1773-verus-binary64.md)

The binary32 division quarantine uses `0x800000A9 / 0x9C873333`.
The independent nearest-even quotient is `0x1BA00000`. The historical
model-only check found a different CBMC result on that singleton domain.
The expected failure of the model is recorded separately from proof of
the Exact bit kernel.
[Exact IR-1446 review](../../spec/reviews/ir-1446-pr159-code-review.md)

## Current host and Exact controls

Central `4724` ran on Titan as `r45619` at Exact
`95259977a5f721c75b174c7248a59ef32e361c6f`. The focused native-float
module passed 21 tests with two pre-existing scripted controls ignored.
It exercised all nine nearest-even pairs, discriminated each changed
operand or two-round FMA result, matched the complete production Exact
outcome to the general owner, and compared deterministic Rust results
with those owner bits. The repaired legacy controls checked exact fits,
typed one-below denials and the archived TC-953 receipts. These are
bounded host observations over the selected vectors.

## Current binary32 division quarantine

Central `4743` ran on Terra as `r3950` at Exact
`95259977a5f721c75b174c7248a59ef32e361c6f`. The selector was
`native_float_kani_proofs::tool_fault_division_model_subnormal_f32`
with Kani 0.68.0, CBMC 6.11.0, CaDiCaL and the default unwind. The run
used the 300-second enclosing deadline and the 16,000,000,000-byte
ix-build cap. Compilation took 23.30 seconds and verification took
0.107635 seconds, with a recorded scope peak of 490,446,848 bytes.

The wrong-quotient cover was satisfied. The intended nearest-even quotient
assertion failed and the NaN-on-division check succeeded. This confirms the
model discrepancy at the singleton pair above. The diagnostic calls Rust
division directly and leaves the Exact kernel's proof status separate.

| Input | SHA-256 |
| --- | --- |
| `src/native_float/kani_proofs.rs` | `6868d88a8e82c036fb3d3b1a64add1c62ff151f187f17166ad99356f0cb6e8b3` |
| `Cargo.lock` | `b8f7bc7c94bbd48f3ad00f896fe68384dae45c13203f3ba49c4e9b01be4646a5` |

## Current guarded binary64 controls

Luna verified guarded add and multiply on Codegen
`18c78a93cd77c91aa3ba17c8a85dba18caa80e45`. For each operator the
single-operand and two-operand mutations failed the intended postcondition,
and a call with a symbolic nonfinite operand failed the intended guard.
The eight receipts use the capped Verus recipe and retain each run's exact
verdict and timing. The observed scope peak is unavailable for one adverse
case. Qualification remains limited to the diagnostic assumptions.
[Capped Verus receipts](https://github.com/agent-ix/filament-contract-codegen/blob/89e1938c8cf719b7b95c1ea516c27e48f9d91c41/docs/qualification/ir1773-verus-binary64.md#ir-1697-guard-and-mutation-controls)

## Production disposition of the nine pairs

Central `4728` passed on Terra `r3947` at Codegen
`8dc870d49d2bf96aa2395f9aab283487e9f1e702`. The existing scalar generator
test admitted a checked nearest-even source occurrence for every pair,
verified the exact operation identity and typed capability, and observed
the refusal before harness generation. This measures current admission
behavior. It records no solver cost for those refused occurrences.

| Full nearest-even pair | Current Codegen capability | Native proof disposition |
| --- | --- | --- |
| Binary32 divide | `float.div.not_kani_tractable` | Neither tool qualifies the full row. The Kani quarantine also reproduces a wrong quotient. |
| Binary32 square root | `float.sqrt.not_kani_tractable` | Neither tool qualifies the full row. The existing integer-bracket proof subject is the Exact kernel. |
| Binary32 fused multiply-add | `float.fma.not_kani_tractable` | Neither tool qualifies the full row. The retained symbolic FMA model faults exclude using that model as the sole oracle. |
| Binary64 add | `float.add.not_kani_tractable` | Build the guarded Verus diagnostic bridge. Neither tool qualifies the full row. |
| Binary64 subtract | `float.sub.not_kani_tractable` | Neither tool qualifies the full row. The guarded Verus source does not cover subtraction. |
| Binary64 multiply | `float.mul.not_kani_tractable` | Build the guarded Verus diagnostic bridge. Neither tool qualifies the full row. |
| Binary64 divide | `float.div.not_kani_tractable` | Neither tool qualifies the full row. The existing integer-bracket proof subject is the Exact kernel. |
| Binary64 square root | `float.sqrt.not_kani_tractable` | Neither tool qualifies the full row. The existing integer-bracket proof subject is the Exact kernel. |
| Binary64 fused multiply-add | `float.fma.not_kani_tractable` | Neither tool qualifies the full row. The existing Exact harness and two-round host control have different proof subjects. |

All full rows still need the shared production binding, complete class and
exponent-gap coverage, and preservation of the owner's exceptional
observations. Keep the exact dated observations separate from that
qualification decision.
[Codegen admission test](https://github.com/agent-ix/filament-contract-codegen/blob/8dc870d49d2bf96aa2395f9aab283487e9f1e702/tests/it/float_scalar_harness.rs)
