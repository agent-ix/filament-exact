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
