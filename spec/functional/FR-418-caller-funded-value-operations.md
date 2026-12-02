---
id: FR-418
title: "Caller-funded value operations"
type: FR
org: agent-ix
relationships:
  - target: ix://agent-ix/filament-exact/FR-410
    type: depends_on
  - target: ix://agent-ix/filament-exact/FR-262
    type: references
  - target: ix://agent-ix/filament-exact/FR-391
    type: references
  - target: ix://agent-ix/filament-exact/FR-415
    type: references
  - target: ix://agent-ix/filament-exact/FR-417
    type: references
---
# FR-418: Caller-funded value operations

## Description

The kernel SHALL expose caller-funded canonical value-key comparison, exact value-type membership and retained-type equality, borrowed identity comparison and reference copying, scalar domain and strict decimal-grid membership, fresh Decimal construction, clock-place construction, and the native scalar operation boundaries below through their existing operation owners. When every request is admitted, these routes SHALL retain the legacy result, relation, provenance and ordered semantic charges.

## Inputs

Borrowed values, identities, declared types and scalar operands; owned components moved into a constructor; the original scalar Meter where the operation already requires it; and one mutable caller capability admitting mechanical work and storage requests. The caller owns its work entitlement, consumed prefix, effective ceilings and cancellation handle. Physical block admission is distinct from logical initialized-length admission.

## Outputs

The operation's existing result, semantic refusal or scalar Outcome, or the original typed caller refusal, a native capacity failure, or an allocator failure. Funding does not translate an existing semantic outcome into a host storage failure.

## Behavior

1. Before traversing a pending child, comparing borrowed input components or performing a bounded arithmetic step, the kernel SHALL request mechanical work from the supplied callback.
2. Before each native storage request, the kernel SHALL check its count and layout and request the actual block bytes from the supplied callback.
3. If the callback refuses a request, then the kernel SHALL return that original typed refusal without further admission requests or execution of the denied operation.
4. The kernel SHALL use the caller's callback throughout nested map sorting, retained type equality and numeric or structural leaves without creating an allowance, resetting a consumed prefix or reconciling a private counter.
5. The legacy entrypoints SHALL execute the same operation implementation with permitting admission.
6. The kernel SHALL distinguish impossible count/layout capacity from allocator failure after successful policy admission.
7. The funded operations SHALL use bounded native call-stack depth for nested values and types.
8. Borrowed ObjectReference, EffectiveId, NodeKey and VariantId comparison, byte comparison, UnitId equality and UnionMember equality SHALL invoke their actual native comparison owners. Reference copying SHALL preserve all three original identities, sharing existing NodeKey storage while admitting every separately owned block and copy before execution.
9. IntegerInterval and RationalDomain membership SHALL share the existing lower/upper and numerator/denominator checks in their original short-circuit order. Strict Rational-to-Decimal membership SHALL accept exactly the rational values admitted by exact placement at the declared grid and domain, independently of the type's production rounding mode. The caller retains the higher-layer carried-quantity unit/carrier rule.
10. Fresh Decimal construction SHALL retain the original authored coefficient/scale and the original normalized coefficient/scale, admitting normalization copies, arithmetic and temporary/output blocks before execution. Existing Decimal-copy APIs do not satisfy fresh construction admission.
11. Funded native integer/rational/decimal arithmetic, numeric ordering, text comparison, IEEE arithmetic/comparison/width or exact conversion, and quantity-result admission SHALL use the original supplied Meter and operation owner. They SHALL admit actual native mechanical steps and temporary/output/refusal storage without a replacement scalar meter, guessed bulk fee or private dependency patch. Existing semantic charge points, charge order, flags, undefined outcomes and first refusal SHALL remain unchanged when funding permits every action. Allocation-free branches SHALL not invent storage requests. Boolean retention remains the existing allocation-free Meter operation.
12. Funded clock-place construction SHALL use the existing canonical validator and text-copy owner, admitting each actual validation traversal/comparison and copy before execution. Canonicality failure SHALL retain its existing construction cause and precede text storage, unless the caller stops an earlier validation action. Existing storage-only constructor behavior SHALL remain available.
13. Reservation's optional `initialize_payload(initialized_bytes)` notification SHALL default to permitting with no work or debit and SHALL forward through borrowed reservations. The text owners SHALL notify the actual newly initialized UTF-8 length before each whole input/output copy or normalized scalar append, including appends that fit spare capacity. They SHALL NOT notify the old prefix again during growth or the payload again when it moves into Text; a retained None that aliases the payload SHALL NOT create a second buffer event. A notification denial SHALL use the existing typed reservation denial and preserve the caller's first concrete stop. Physical reservation SHALL NOT itself debit logical retained length. Moved or shared input ownership remains the caller's responsibility; the kernel SHALL NOT invent an adoption receipt, retained allowance or retrospective reconciliation.
14. Text SHALL expose its actual optional separately owned retained buffer as a borrowed `Option<&str>`, without allocation or profile/pointer/content inference. The view SHALL distinguish legacy nonnormalizing admission's owned copy from reserved admission's payload alias. Existing retained-sequence access and infallible Clone contracts SHALL remain unchanged.
15. Normalization-dependent Text and native scalar routes SHALL admit the Unicode normalization owner's internal decomposition, canonical ordering, recomposition, buffering and flushing work and native storage before action, using the original caller scope and typed stop. This obligation remains open where the dependency lacks that capability; output String admission alone SHALL NOT be described as transitive normalization funding.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-418-AC-1 | All-permit funded key comparison matches legacy results for nested maps with reordered entries, numeric leaves, unlike variants, ordinary Float values without keys, and Float map keys with signed-zero bit identity. Funded membership matches legacy first-failure results for valid and invalid map types, bounds, keys and values. Funded retained-type equality matches `ValueType::eq` for equal and unequal nested types, numeric endpoints, bounds and structural identities. | Test |
| FR-418-AC-2 | Refusing each admitted event in turn returns the exact caller sentinel, makes no later request, and stops before the refused child traversal, leaf comparison or storage growth. Late and pre-existing cancellation are returned through that same callback without conversion to allocator errors. | Test |
| FR-418-AC-3 | A callback using a previously consumed WorkScope and a narrowed ceiling charges that original prefix, retains successful admissions after failure and creates no fresh entitlement. | Test |
| FR-418-AC-4 | Synthetic unrepresentable count/layout requests return Capacity before policy or allocator execution; an allocator refusal after policy admission returns Allocation with the actual requested bytes. Failed operations release temporary storage and preserve borrowed inputs. | Test |
| FR-418-AC-5 | Deep nested map values and retained types compare and admit on a small worker stack, with every temporary block routed through the supplied callback. | Test |
| FR-418-AC-6 | Independently constructed equal and unequal borrowed ObjectReference, EffectiveId, NodeKey and VariantId values return their native expected order; bytes preserve prefix order; UnitId and UnionMember equality preserve their native field order and short circuit. Funded ObjectReference copies preserve the original triple and shared NodeKey storage while every native block has prior admission. | Test |
| FR-418-AC-7 | Funded interval and rational-domain membership preserve independent boundary/interior/outside answers and first-failure order. Strict Rational-to-Decimal membership covers terminating, nonterminating, negative, zero, out-of-scale and domain-boundary inputs and gives the same answer for every production rounding mode. Denying any reached action returns the original caller failure without executing it. | Test |
| FR-418-AC-8 | Fresh funded Decimal construction preserves authored and normalized pairs for zero, trailing-zero, non-trailing-zero, negative and multi-limb coefficients. Every normalization step and native block is admitted before action; denial leaves the consumed caller prefix intact and performs no later request. Existing fresh construction uses the same normalization owner. | Test |
| FR-418-AC-9 | Funded native scalar operation routes preserve independent expected values, flags, semantic Outcome and ordered Meter charges for affected integer/rational/decimal, ordering/text, IEEE and quantity-result branches, including undefined/refused/incomplete cases. Per-event denial and original pre-existing/late cancellation stop before the actual native step or allocation, retain original E and preserve the original Meter prefix. | Test |
| FR-418-AC-10 | Funded clock-place construction accepts/rejects the existing canonical cases with the original cause, denies validation work before scanning and storage before copy, and emits no storage request for a canonicality failure. All-permit legacy and funded routes share the validator/copy implementation and preserve text/universe. | Test |
| FR-418-AC-11 | Actual initialized-length events occur before native initialization, including text appends within existing capacity, and remain distinct from physical capacity requests. A caller can retain one129-bit Integer payload as24 logical bytes while permitting its20-byte native copy without charging44 logical bytes; moved/shared inputs are not adopted again by a physical callback. The actual borrowed retained-storage view returns Some for legacy nonnormalizing owned copies and None for reserved payload aliases, including identical visible text/profile cases. | Test |
| FR-418-AC-12 | An official ordinary-normalization owning capability admits private combining-run growth/movement, stable canonical sorting and its scratch, recomposition and pending flush before action, retaining the original caller scope and typed first cancellation/refusal. Its native count/layout and allocator failures remain distinguishable. Integration uses that capability without inserting Stream-Safe joiners, excluding inputs, copying another normalizer, private patching or opaque prepayment. | Test |

## Remaining normalization capability

FR-418-AC-12 remains required on QSL-4034 after the independently qualified identity, numeric, Clock and scoped Text ownership repairs. It is not a claim of delivered transitive normalization funding. Exact pins Unicode17 tables in unicode-normalization0.1.25. The capability audit also inspected published latest0.1.26 (VCS16c9597b73ec5b6b8ed55f4249a5ac854892544c) and official master5a09b240cd3b2553ad4a794107d6f8d9228f4683: neither offers a caller work/allocation/error seam. The private decomposition TinyVec grows and stable-sorts combining runs before Exact's output callback; recomposition has another private growing buffer. No bound on those native blocks/sort scratch or elapsed work was proved by that API audit. Updating to0.1.26 does not supply the missing capability or establish compatibility with the pinned Unicode profile.

The selected remaining path is an official ordinary-normalization owning capability covering work, buffers, stable-sort scratch, cancellation and typed first-error admission. No currently published capability delivers it. This is an open dependency obligation, not a delivered owner change or an impossibility proof. [Published0.1.25 source](https://github.com/unicode-rs/unicode-normalization/blob/5a69b3bafb625caccdec7871a42bed0d9a6604d1/src/decompose.rs) and [official master](https://github.com/unicode-rs/unicode-normalization/blob/5a09b240cd3b2553ad4a794107d6f8d9228f4683/src/decompose.rs) have private TinyVec growth and stable sorting; [Rust1.100 stable sort](https://github.com/rust-lang/rust/blob/0ef1bc386059596dada8fb65b50425aab2ea637a/library/alloc/src/slice.rs) can allocate its own infallible Vec scratch. No sufficient all-admitted-input bound was established.

[UAX15rev57 section13](https://www.unicode.org/reports/tr15/tr15-57.html#Stream_Safe_Text_Format) D3 bounds the NFKD nonstarter run of Stream-Safe text to30; D4 inserts CGJ and can change canonical equivalence. Longer sequences remain legal normalization inputs. That constant is not an all-input prepayment proof, and Stream-Safe processing is not an authorized input restriction or substitute normalization. Existing String reservations, initialize_payload notifications and retained_storage views remain accurately scoped capabilities. No public upstream tracker action, vendoring, private dependency patch or second normalizer is part of this repair.

## Dependencies

[FR-410](./FR-410-map-values.md) owns map semantics. [FR-262](./FR-262-deep-values-and-types-in-the-kernel.md) owns depth-independent value operations. [FR-391](./FR-391-fallible-effective-identity-copy.md) owns the existing typed policy, capacity and allocation error envelope reused by this interface.
