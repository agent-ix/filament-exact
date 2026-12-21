---
id: TC-919
title: "Bounded integer execution preserves the mathematical kernel contract"
type: TC
relationships:
  - target: ix://agent-ix/filament-exact/FR-371
    type: verifies
  - target: ix://agent-ix/filament-exact/FR-384
    type: verifies
---
# TC-919: Bounded integer execution preserves the mathematical kernel contract

## Description

Verify the surviving criteria of [FR-371](../functional/FR-371-bounded-integer-representation-refinement.md), [FR-384](../functional/FR-384-admitted-native-integer-refinement.md) under the bounded-execution contract.

## Test Procedure

- FR-371-AC-1. Primitive construction, canonical parsing, from_big and Add/Subtract/Multiply/Negate preserve the exact value for fixed boundaries and reproducibly sampled inputs. Fixed cases include i128 MIN/MAX, -1, 0, 1, i64 MIN squared, MAX+1, MIN-1, negated MIN and large cancellation into the native range. MIN has magnitude bit length 128; its negation is positive 2^127 through genuine arbitrary-precision continuation. Compare fitting operations with independent checked i128 arithmetic; compare non-fitting results with independently authored decimal literals. Reject malformed/noncanonical spellings as before. No result wraps, saturates or becomes a representation-overflow refusal.
- FR-371-AC-2. Equal mathematical values constructed by primitive, parse, from_big and arithmetic routes remain equal, identically ordered, identically hashed with the same hasher and identically formatted before and after BigInt access and cloning. A borrowed as_big reports the exact value throughout concurrent read-only accesses; all accesses to one retained materialization observe the same object. Clone/drop do not invalidate surviving permitted borrows or introduce a cache-state value.
- FR-371-AC-3. Public bounded arithmetic agrees with independent exact arithmetic on native, native-overflow and arbitrary-size cases. Fitting actual operand/result bounds complete; insufficient workspace, value limits, cancellation and domain refusal preserve their typed causes. A representation transition cannot alter mathematical semantics.
- FR-371-AC-4. Primitive inputs and results fitting i128 use the native arithmetic path without BigInt construction/materialization. Allocation observation confirms no allocation on the native primitive path; inline magnitude controls include zero, 32-bit limb crossings and i128 min/max.
- FR-371-AC-5. The Integer representation retains exact values, Send/Sync and the no_std plus alloc build with local unsafe prohibition. Internal primitive arithmetic and NonZeroInteger divisor signatures retain their mathematical behavior. Public evaluation takes Bounds and StorageBudget. Public bounded exponentiation takes Bounds and StorageBudget as specified in FR-418. Existing IEEE exact values are preserved, and the lazy materialization cache has one retained immutable winner with released losers.
- FR-371-AC-6. Consumer proof healthy and mutant cases retain their original input/domain bounds, oracle, unwind and solver settings, completion cover and substantive counterexamples; compiler errors, timeouts and missing cases are not proof evidence. Kernel-version changes require fresh measurements.
- FR-371-AC-7. Private mechanism checks distinguish Small64 and Small128 construction, normalization and clone routes according to AD-003 without exposing a public tag API. Source inspection identifies storage matching before native-value extraction for Small64 Add/Subtract/Multiply/Negate, widening before ordinary arithmetic, Small128 result construction and no BigInt continuation inside those arms. Check all other inline pair classes, failed numeric-width guards, genuine i128 overflow and Large cancellation; a small Small128 result remains Small128 on chaining. Confirm both inline MIN magnitude streams and cache lifecycles. Public refinement tests remain independent mathematical oracles under AC-1 through AC-5; class checks alone establish neither exactness nor a Kani verdict.
- FR-384-AC-1. Admission accepts each valid Add/Subtract/Negate domain whose complete interval image fits signed i128 and Multiply interval pairs whose four endpoints lie in signed 32 bits. Out-of-signed32 Multiply endpoints produce the typed capacity refusal before evaluation. Full-i128 ordering remains supported.
- FR-384-AC-2. A machine-checked refinement against an independently expressed mathematical abstraction of the actual BigInt semantics covers every admitted native payload/operation under the operator-specific capacity policy and its abstraction to mathematical Integer/BigInt, including all signed32 multiplication pairs with widened signed64 results and full admitted signed-i128 Add/Subtract/Negate/ordering capacities. Admission proof covers all valid in-capacity interval pairs and rejects out-of-signed32 Multiply endpoints independently of actual payload and semantic result bounds. Independent BigInt differential tests exercise extrema, cancellation, products and negation plus reproducibly sampled accepted domains; deliberate arithmetic and admission-bound mutants falsify the relevant property. Evidence states exactly which obligation each method establishes.
- FR-384-AC-3. Native arithmetic, Boolean and comparison consumers agree with general exact values, typed domain refusals and applicable operand/result bounds on their common admitted domains. Exact fit and one-over cases and direct cancellation preserve typed outcomes.
- FR-384-AC-4. Source inspection and ordinary generated-client execution demonstrate native carriers persist through a multi-operation expression without successful-path BigInt/cache/general Integer construction. Input/output conversions are identified separately. Default and test-support checks, required no_std target and existing borrowed as_big regression checks pass without local unsafe or verification-only implementation.
- FR-384-AC-5. Genuine CG TC-027 healthy, TC-027 bound mutant, TC-025 arithmetic mutant, IR-917 clause implication and IR-948 V2 contract profiles execute the reviewed production admitted API over their original inputs, domains and assertions. Healthy cases verify with their final completion covers at 16 GiB; each required substantive mutant falsifies with original-domain native playback. The IR-948 impossible-precondition control must complete as CoverUnsatisfied at the same ceiling, not resource exhaustion or a vacuous Verified. Unwind3, Cadical and existing 600-second ceilings remain unchanged where specified. Compiler failure, unknown, timeout, MemoryExhausted, missing mutant or missing teardown is inconclusive. Larger diagnostic budgets establish no 16 GiB fit.

## Expected Results

The independent semantic controls in the procedure return the specified exact decisions, values or refusals. Where a case exercises size or storage admission, an admitted exact fit completes and the corresponding denied case returns its applicable typed stop, with no partial completed value and temporary reservations released.

## Status

Current evidence is identified by the executable trace bindings for the criteria above. The former cumulative accounting and notification assertions are retired.
