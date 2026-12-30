---
id: FR-418
title: "Value bounds and storage ownership"
type: FR
relationships:
  - target: ix://agent-ix/filament-exact/FR-359
    type: depends_on
---
# FR-418: Value bounds and storage ownership

## Description

The kernel SHALL admit size-dependent allocation and traversal from checked operand, input, result and workspace dimensions. Collection builders, suspended sessions, retained checker data and optional caches SHALL account for their owned live storage in bytes. Scalar operations SHALL take immutable Bounds without a storage reservation or per-operation cancellation poll.

## Behavior

1. Storage owners SHALL admit bytes before growth, reclaim a reservation on drop, and transfer reservations to owners of retained storage. Resizing shall reserve additional bytes before growth and release bytes on shrink. Failure and cancellation shall reclaim temporary reservations.
2. A storage-limit denial SHALL identify the storage class, byte bound and needed bytes. An allocation refusal after admission SHALL preserve its distinct physical cause. A denial shall not publish a partially constructed result.
3. Integer and rational arithmetic SHALL derive workspace limits from the admitted operand bits. Products need at most twice the greater operand width, and rational sums at most twice that width plus one for raw parts. The reduced mathematical result SHALL be checked independently.
4. Exponentiation SHALL handle exponent zero and bases zero and plus or minus one before general power sizing, preserving specified exponent validity. For a nontrivial base of bit width b and exponent e, check the lower and upper bracket e(b−1)+1 and e·b in checked arithmetic. When the interval straddles the bound, exact sizing itself SHALL use workspace derived from value bounds and stop if needed size is beyond the maximum. It shall not construct an over-bound power to learn its size.
5. Decimal conversions and loss-denominator helpers SHALL check scale and alignment distance before expanding powers of ten. Decimal scratch size SHALL be derived from admitted coefficient bits, digits and scale. A zero coefficient SHALL never be expanded by a power of ten. A retained coefficient `c × 10^k` SHALL be sized for its bit and digit limits before `10^k` exists. Its size-limit stop SHALL report the exact size, except that a bit limit below `bits(c) + 3k` is refused with that decisive lower bound when `k > 0`. This includes the quotient by a divisor coefficient of magnitude one whose shift `k` exceeds the native carriers' 38 places and is at most the target scale.
6. Collection formation SHALL admit source length and index/sort workspace before construction. A set or map SHALL count result members when distinct, and key grouping shall not scan an ever-growing prefix quadratically.
7. Text operations SHALL enforce per-operand input-byte and scalar maxima during decoding, bound combined normalization scratch separately, check normalized length before retention, and return capacity failure for fixed storage exceeded during decomposition.
8. Equality SHALL check both operands' value bounds. Decimal equality SHALL check both authored coefficient bit widths before measuring decimal digits. Where equality traverses aggregate pairs or type graphs, it SHALL use an iterative traversal. Any large reusable workspace SHALL enforce its actual capacity limit at growth; already-held operands SHALL not be temporarily charged as new storage. Direct scalar comparison SHALL use value bounds without reserving traversal storage.
9. Public size-dependent copy and descriptor construction SHALL preserve applicable value bounds, checked arithmetic and cancellation during size-dependent work. No per-value lease or owner-copy callback is required for each copied operand, payload or descriptor. Canonical identity rendering SHALL bound its requested output and any large reusable traversal workspace. Native scalar read-outs use immutable Bounds when materializing kernel values. A native integer or decimal semantic refusal checks applicable limits before copying its target.
10. `Value::checked_copy` and `ValueType::checked_copy` SHALL return owned values and descriptors for use in kernel constructors. Before copying or sharing a retained input, they SHALL apply the caller's current applicable value limits, including nested values and descriptors. Allocation or capacity failure SHALL return a typed cause without publishing a partial result. Sharing an already retained node preserves its original owner until the last handle drops.
11. Admitting a value into a record, union, option, collection or map SHALL measure each node once. A formed aggregate SHALL retain a bounds-independent measure of its subtree and the largest amount of each limited quantity below it. Admission SHALL compare that measure against the caller's bounds without walking the child again, so admitting a value nested to depth `n` takes work linear in `n` and never recurses. A descriptor link SHALL retain its descriptor measure, formed once when the link is built. A value-size refusal SHALL report the largest violating amount in the subtree as `needed`.
12. `DecimalResult::into_parts` SHALL return the completed decimal and its loss record by move. A loss record SHALL be an owned value whose reads return the exact numerator, the exact denominator, the rounded coefficient and scale, and the rounding mode. Each arithmetic read SHALL take the caller's `Bounds`, return a `Stop` on refusal, and check the size of any power of ten before expanding it.
13. `InexactTarget::integer` SHALL place an owned integer target from a borrowed interval under the caller's `Bounds` and `StorageBudget`, return a `Stop` on refusal, and retain its own live storage lease.
14. `RationalDomain::negated`, `RationalDomain::result_of`, `RationalDomain::contains_domain` and `TextProfile::length` SHALL take the caller's `Bounds` and return a `Stop` on refusal. They SHALL admit each endpoint, part or retained text against the applicable limit before computing and poll cancellation during long traversals. `contains_domain` and `length` allocate nothing. `result_of` SHALL cover add, subtract, multiply and divide, including a negative divisor, a zero-straddling divisor and a zero-straddling dividend. `length` SHALL admit the retained bytes against the text-input limit for a profile without normalization, and each retained scalar against the normalized-scalar limit for a normalizing profile. `Decimal::normalized` SHALL return the retained normalized representation by borrow.
15. `DecimalType::place` SHALL place an exact rational value into the decimal type under the caller's `Bounds` and return a `Stop` on refusal. It SHALL admit the value's numerator and denominator against the integer-bits limit and the type's maximum scale against the scale-expansion limit before placing. It SHALL round at the maximum scale under the type's rounding mode, refuse strict `exact` when a discarded digit is nonzero, and refuse a placed value outside the type as decimal out of domain. It SHALL check the retained result's dimensions, and return the retained decimal at the maximum scale with its loss record.
16. `compare_bytes` SHALL order two borrowed byte strings lexicographically, with a proper prefix first, under the caller's `Bounds` and return a `Stop` on refusal. It SHALL admit each operand's length against the text-input limit before comparing, poll cancellation at a coarse stride during long comparisons, and allocate nothing.
17. `ValueType::try_eq_bounded` SHALL compare two borrowed retained descriptors for exact type identity. It SHALL check applicable limits on both descriptors, including nested links and map keys, under the caller's `Bounds`. It SHALL walk descriptors iteratively, preserving value-size refusals and coarse cancellation during long traversal. Large reusable traversal workspaces SHALL enforce actual capacity at growth. The comparison SHALL retain no descriptor copy and return the original `Stop` on refusal.
18. Bounded rational sum-of-products verification SHALL compare a supplied canonical rational with the exact sum of the supplied products in input order. It SHALL admit the supplied result, each operand, each reduced product and each reduced running sum. It SHALL observe cancellation during size-dependent arithmetic and long traversals.
19. A bounded rational product-prefix step SHALL return the canonical value of `prefix + left × right`. It SHALL admit the prefix and factors before any zero shortcut, check the reduced product before addition and check the new prefix before returning it. It SHALL observe cancellation during size-dependent arithmetic.
20. `Integer::difference_u64(upper, lower)` SHALL return the exact difference when `upper >= lower` and the non-negative result fits in `u64`; otherwise it SHALL return `None`. The operation SHALL not allocate or materialize a `BigInt` image, including when both operands are large integers whose difference fits.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-418-AC-1 | Bounded structural key comparison, membership and retained-type comparison preserve independent semantic answers for maps, nested types, scalar carriers and canonical keys. | Test |
| FR-418-AC-2 | A live storage denial identifies the class, bound and needed bytes, and performs no denied allocation. A bounded operation that observes cancellation returns the observed cause without publishing a partial result. | Test |
| FR-418-AC-4 | Unrepresentable count/layout requests and native allocation failures have distinct typed physical causes, retain no partial result and release temporary storage. | Test |
| FR-418-AC-5 | Deep nested maps, values and type descriptors compare and admit using iterative bounded workspace. | Test |
| FR-418-AC-6 | Independently constructed identity, canonical byte, unit, integer and rational keys preserve their mathematical and structural comparison relations. | Test |
| FR-418-AC-7 | Bounded numeric interval membership preserves boundary, interior, outside and first-refusal answers independently of production rounding. | Test |
| FR-418-AC-8 | Fresh Decimal construction preserves authored and normalized pairs for zero, signed, trailing-zero and multi-limb coefficients, through the shared bounded owner. | Test |
| FR-418-AC-9 | Native and general scalar routes agree on mathematical results, semantic refusals and value-size refusals for common admitted carriers. Physical refusal may differ with actual storage needs. Bounded construction preserves independent domain, rounding, loss and retention outcomes. | Test |
| FR-418-AC-10 | Clock-place validation preserves its typed canonicality causes and checks cancellation during validation and storage before copying. | Test |
| FR-418-AC-11 | ⛔ RETIRED (QSL-4936). The initialized-length notification contract has been removed. | Withdrawn |
| FR-418-AC-12 | Normalization checks storage before combining-run and sorting growth, polls internal traversal, and distinguishes capacity from allocation failure. | Test |
| FR-418-AC-13 | Text and JSON construction preserve typed input causes, check value-size limits and checked capacity before growth, and release any temporary owned storage on failure or cancellation. | Test |
| FR-418-AC-14 | Checked small-integer collection formation agrees with ordinary grouping, kind-specific order and multiplicity, declared type and cardinality, and the applicable bounded outcome. | Test |
| FR-418-AC-15 | A storage lease admits exact fit, denies one byte over, releases on drop, supports rollback and transfers retained ownership without double-counting. | Test |
| FR-418-AC-16 | Workspace denial, allocator failure and capacity failure return distinct physical causes without leaking reservations or retaining partial results. | Test |
| FR-418-AC-17 | Integer and rational actual-result checks succeed at the limit and fail over it, independently of bounded raw workspace. | Test |
| FR-418-AC-18 | Power sizing admits exact fit, rejects one over, and rejects grossly over-bound exponents before sizing or allocating a power. Handle trivial bases and wide exponents according to the operation rule. | Test |
| FR-418-AC-19 | Exact denominator, rational division by ten and decimal conversion admit exact scale and refuse one over before expansion. | Test |
| FR-418-AC-20 | Collections admit sources and indices before growth with exact-fit and over-limit controls; duplicate-heavy sources count only distinct results. | Test |
| FR-418-AC-21 | Text input, scalar, normalization and scratch boundaries admit exact fit and refuse over-limit growth; oversized decomposition refuses instead of truncating. | Test |
| FR-418-AC-22 | Equality checks both operands' applicable value sizes and preserves exact results. Aggregate and type-graph comparison is iterative and checks actual capacity when a large reusable workspace grows; held operands and the root pair are not charged as new per-value storage. Direct scalar comparison uses value bounds. | Test |
| FR-418-AC-23 | A downstream caller copies borrowed values and descriptors under its current bounds into owned constructor inputs. Independently shared source nodes keep their original owner until final drop. Narrower bounds refuse wider admitted scalar and nested input values or descriptors before publication. Value-size refusal, cancellation, capacity or allocation failure, and constructor refusal leave no partial result. | Test |
| FR-418-AC-24 | Admitting records nested 100,000 levels deep completes on a bounded stack and reuses the retained child measure. Deep option and list admission preserves the retained measure. An exceeded leaf bound refuses the parent regardless of depth. | Test |
| FR-418-AC-25 | `DecimalResult::into_parts` returns the value and an owned loss of a rounded result. The loss reads return the exact numerator and denominator, rounded coefficient and scale and mode, round-trip the values `evaluate_decimal` rounded, admit at the exact bound and refuse one over with a `Stop`, a denominator over the scale-expansion bound is refused before the power of ten is materialized, and allocation failures preserve their physical cause. | Test |
| FR-418-AC-26 | `InexactTarget::integer` places an integer target under exact-fit bounds and storage, and refuses with a `Stop` under a one-byte-smaller storage budget or an integer-bits bound the interval exceeds. | Test |
| FR-418-AC-27 | `RationalDomain::negated`, `result_of` (add, subtract, multiply, divide with a negative divisor, a zero-straddling divisor and a zero-straddling dividend) and `contains_domain` admit an exact-fit integer-bits bound and refuse one over with a `Stop`. | Test |
| FR-418-AC-28 | `TextProfile::length` counts per profile, admits the exact text-input byte bound for a profile without normalization and refuses one over, and for a normalizing profile admits the exact normalized-scalar bound and refuses one over, independently of the text-input bound. | Test |
| FR-418-AC-29 | `Decimal::normalized` returns the normalized pair for a trailing-zero decimal. | Test |
| FR-418-AC-30 | `DecimalType::place` places a terminating rational exactly without a loss record, rounds a non-terminating rational under a rounding mode with a loss record, refuses it under strict `exact`, and refuses a placed value outside the type. It admits an exact-fit integer-bits bound and maximum-scale expansion bound and refuses one over each with a `Stop`. | Test |
| FR-418-AC-31 | `compare_bytes` orders a smaller first differing byte, equal strings and a proper prefix as less, equal and less, completes admits operands at the exact text-input byte bound and refuses one byte over with a `Stop`, and returns the observed cause when cancelled. | Test |
| FR-418-AC-32 | For nested options, collections and maps whose levels share descriptor allocations, the retained-byte charge grows linearly with depth. For shared, separately built and more specific child descriptors the charge is never below the live bytes. | Test |
| FR-418-AC-33 | A zero coefficient placed at scale 4294967295 completes without expanding a power of ten. A retention stop on integer bits or decimal digits for a retained coefficient with nonzero lift is raised without materializing it, and reports the exact size where no decisive lower bound refuses first. This includes the quotient by a divisor coefficient of magnitude one whose shift exceeds the native carriers' 38 places and is at most the target scale, such as at scale 4294967295. | Test |
| FR-418-AC-34 | Bounded descriptor equality compares independent nested carried and bounded quantity types by their exact units, domains, endpoints and modes. It compares a deep descriptor on a bounded host stack, rejects a numeric endpoint exceeding the current limits in either operand, and preserves cancellation and workspace refusal without retaining temporary bytes. | Test |
| FR-418-AC-35 | Rational sum-of-products verification accepts an equal supplied result and returns false for an unequal one, including zero, signed and multi-limb terms. An over-limit operand, reduced product or reduced running sum stops verification without publishing a verdict. | Test |
| FR-418-AC-36 | A product-prefix step agrees exactly with ordered multiplication and addition for signed unequal, zero, repeated and multi-limb contributions. An oversized input, product or sum stops the step without publishing a result. | Test |
| FR-418-AC-37 | `Integer::difference_u64` returns exact differences for inline and large positive or negative operands, returns `None` for reversed or too-wide differences, and does not materialize or allocate an intermediate integer. | Test |

The former FR-418-AC-3 cumulative work-scope obligation is retired. Criteria 15–22 cover the bounded-execution revision; the existing surviving criterion identifiers retain their semantic and storage meaning.

## Failure precedence

Cancellation is polled during long size-dependent loops. Independently established scalar bounds are checked in the order of their named dimensions. The following decision order governs each size-dependent family.

| Operation | Decision order |
| --- | --- |
| Integer arithmetic | Operand bits and occurrences, decisive product lower bound, exact result bits, declared target, publication. |
| Rational arithmetic | Operand parts and occurrences, zero divisor, reduced result parts, declared target, publication. |
| Rational sum-of-products verification | Supplied result parts and occurrence, then for each term its operand parts and occurrence, workspace, reduced product parts, and reduced running sum parts, then comparison and publication. |
| Rational product-prefix step | Prefix parts and occurrence, factor parts and occurrence, reduced product parts, reduced prefix parts and publication. |
| Division and modulus | Operand bits and occurrences, zero divisor, exposed member and declared target, result size and publication. |
| Power | Operand bits, trivial base or zero exponent, decisive bit bracket when the bracket straddles the limit, actual result. |
| Decimal arithmetic | Operand coefficient bits/digits, zero divisor, alignment and scale expansion, placement and declared domain, retained-lift lower bounds, exact retained-lift size and actual result dimensions. |
| Decimal placement | Value parts and occurrences, maximum-scale expansion, placement and rounding, declared domain, retained-lift lower bounds, exact retained-lift size and actual result dimensions. |
| Byte comparison | Each operand's length in order, then lexicographic comparison. |
| Text | Input bytes and occurrences on each operand, decoded scalars, declared length when known, normalization workspace and each normalized scalar, retention. |
| Collection and map formation | Source storage, applicable operand/type checks, sorting and grouping workspace, distinct member count or multiplicity, declared cardinality where applicable, retained occurrences and publication. |
| Equality | Operand size checks, direct scalar comparison or iterative comparison with owned traversal storage, Boolean publication. |

Cancellation and physical admission failures can interrupt any reached size-dependent step. A result that cannot yet be computed has no precedence over those failures.

## Dependencies

FR-359 defines semantic bounds and typed stops; FR-419 specifies storage ownership; FR-421 specifies shared cancellation. The owner routes through TC-909 and TC-969.
