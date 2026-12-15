# Native literal construction with original caller funding

Design-only proposal for QSL-4472 at Exact
`74d376ba26f727fa426ff806137d65d032f6d416`. Production implementation waits
for independent design disposition. FR-417 AC-5/6, FR-418 AC-13 and FR-385
AC-8/9 define the added contract; existing criteria remain in force.

## Public interface

Candidate additive signatures, using existing exported types:

```rust
pub fn text_from_str_with_funding<E>(
    text: &str,
    text_type: &TextType,
    before: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
) -> Result<Outcome<Text>, ValueFundingError<E>>;

impl JsonObject {
    // Available under the existing json-object feature.
    pub fn from_json_text_with_funding<E>(
        text: &str,
        before: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
    ) -> Result<Result<Self, JsonObjectError>, ValueFundingError<E>>;
}
```

The outer error retains `Policy(E)`, checked `Capacity { requested }` or
`Allocation { requested }`. JSON semantic failure is inner `InvalidJson`;
new funded allocation failures use the outer envelope. The legacy JSON entry
maps that envelope's native allocation/capacity failure to its existing
`JsonObjectError::Allocation`, retaining its public signature. Text retains
its existing semantic `Outcome`/length refusal. Neither new API synthesizes a
Meter-based incomplete outcome. Neither exposes a partially constructed value.
No public fields, wire forms, expression variants or method paths are removed.

## Semantic Meter and mechanical funding

Native construction prepares a concrete value, before evaluation. FSL's
approved `BarePackage::project_value_function_in_world` route borrows an
`InputPreparation` holding the original `NativeJoinBudget` and `Cancel`; it
has no original scalar Meter to lend. A fresh unlimited Meter would establish
a separate context. The new entries therefore use the original mechanical
policy without scalar evaluation charges. Existing `admit_text` and
`admit_text_reserved` continue borrowing their original Meter with identical
charge order, refusals and consumed semantic prefix. FR-417 now explicitly
distinguishes these two contracts instead of implicitly bypassing its old
Meter obligation.

The adapter forwards work, initialized lengths and physical reservations to
that same `InputPreparation`, preserving its first `InputPreparationStop` as
generic E. It must not use diagnostic `Meter`, `DiagnosticStop`, a retained
custody bridge, synthetic entitlement or later reconciliation. Entry and final
`Work { units: 0 }` invoke the original cancellation check. The final callback
precedes publication, including empty inputs. Allocation/layout errors remain
Exact-owned, semantic failures remain value-constructor-owned, and original
budget/cancellation failures remain caller-owned. FSL owns its eventual public
error mapping; it must preserve these distinctions without unsupported-value
narrowing. No FSL implementation is included in this design commit.

## One Text construction owner

Factor the existing `prepare_selected_funded` path's scalar-accounting policy
from its payload/profile/normalization/length/retention algorithm. Meter-taking
entries supply the existing Meter accounting; native construction supplies
the mechanical-only construction policy. No second normalizer or independent
semantic implementation is introduced. Reuse `native_text::normalize_funded`
and the actual shared copy/length/refusal owners. This is not FR-399's planned
admitted-parts constructor or the fixed-capacity NativeText proof carrier.

The new typed-str route copies Runtime payload under original funding, then
moves it into Text. Preserve all six profile meanings and current length-check
order: binary byte bound, decoded-scalar bound, or normalized retained-scalar
bound as appropriate. Preserve authored payload alongside normalized retained
text. Non-normalizing results may alias their owned payload; actual
`retained_storage()` determines whether a separate buffer exists. Do not
charge moved payload twice. All normalization work, ordering scratch and
output appends, including those fitting spare capacity, require prior
mechanical admission. The already-landed private normalization implementation
is reused and qualified here; this proposal does not close unrelated
normalization followup by assertion or impose Stream-Safe restrictions.
Length-refusal target/type copies and any boxed refusal payload also use the
same funded owner; returning a semantic refusal does not authorize an opaque
unfunded clone or allocation.

## One JSON construction owner

The current sole public constructor uses `serde_json::Deserializer` and an
Exact visitor, then `canonical_text`. Serde's private scratch Vec grows during
escape decoding before the visitor can fund it; its sealed Read interface
provides no original-policy hook. Merely funding Exact's final String or AST
cannot meet the contract.

The selected implementation replaces that SINGLE production parse owner with
an Exact-owned fundable parser/canonicalizer shared by old and new entries.
Remove the opaque legacy construction parse path. No vendoring, private serde
patch, second production parser, fallback or external parser prerequisite is
selected. Existing serde construction behavior is a test oracle only. Other
unrelated serde consumers remain unchanged.

Use explicit parsing frames and owned child slots so nested input and denial
cleanup do not require recursive parsing/drop. Admit before each input visit,
escape/surrogate step, numeric scan/fold, comparison, frame/child insertion,
decoded-string initialization, ordering movement and output append. Check
count/layout before policy and allocation; reserve actual full native capacity
before growth and notify only newly initialized lengths. Duplicate decoded
names remain invalid. Use a funded sorting owner with explicit scratch, not
an infallible allocating standard sort. Canonical member order remains UTF-16
code-unit order; strings retain existing escape spelling and numbers retain
existing binary64 conversion and ECMAScript rendering decisions.

Numeric conversion is a particular compatibility risk: the pinned constructor
uses serde_json 1.0.154 without `float_roundtrip`. Do not silently substitute
Rust str parsing or a mathematically different rounding policy. Implement the
same observed conversion decisions in the single new owner and compare edge,
overflow, long significand/exponent, negative-zero and halfway cases against
the old constructor. Fixed-width rendering kernels may remain shared only
where their bounded work/storage is accounted before action; input-dependent
opaque parsing/rendering loops do not become funded by an estimated bulk fee.

The helper canonicalizes valid noncanonical JSON. Strict canonical wire
admission still compares against the canonical result and refuses noncanonical
input; this is not permission to repair accepted wire. Preserve current helper
depth decisions rather than adding an input exclusion. FR-385 AC-3 separately
requires a 100000-array canonical wire case; implementation must inspect its
actual admission route and qualify the applicable criterion, not silently
equate that obligation with the old helper's serde recursion limit or claim
an unrelated depth repair. Any demonstrated conflict is returned with its
exact reader/locus before changing the rule.

## Qualification and stop ordering

Tests compare old and all-permit new semantic values, type/provenance/payload,
retained sequence, canonical bytes and full refusals. Text covers empty,
ASCII, non-ASCII, supplementary, composed/decomposed and compatibility text,
all six profiles, exact/outside bounds and legal long combining runs. JSON
covers every kind, canonical/noncanonical valid input, malformed/trailing
input, escape-equivalent duplicate keys at nested depths, invalid surrogates,
UTF-16 versus code-point ordering, finite/range/rounding/negative-zero numbers
and existing depth boundaries. Wire noncanonical rejection remains covered.

Record the actual event stream. Deny each reached event in turn, including
scratch growth, first nested child, copy/initialization and final cancellation;
assert original E, exact first denied action, no later request/action and no
value publication. Use preconsumed/narrowed original budgets, exact cumulative
and one-short work/storage, allocation oracle and injected allocator failure.
Capacity, allocation, semantic failure and policy error must remain distinct.
Early invalid input has no later output retention. Original borrowed input
remains intact and all temporaries are released. Legacy Meter-taking Text
tests compare full ordered charges/outcomes so the accounting split cannot
quietly alter scalar evaluation.

Focused tests target these new criteria and directly affected constructor,
Text admission and canonical JSON readers. Later implementation adds exact
trace/implements tags in a separate commit and runs one final-head workspace
all-target compile. No aggregate, broad no_std exercise or dependency pin
move is part of this design-only head.
