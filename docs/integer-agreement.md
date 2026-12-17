# Integer evaluator agreement

The public decisions in FR-418-AC-2 and FR-418-AC-9 are the reference for
the native integer entries. Run a selector with
`cargo kani -Z stubbing --harness kani_integer_bridge::inline_compare --exact --unwind 5 --solver cadical`,
substituting the selector name below. Keep unwinding assertions and covers on.

These proofs concern completed results and semantic refusals under permitting
accounting. They exclude charge amounts, order, funding failures, storage
limits and exhaustion. Public charge construction and admission may be
replaced by permitting operations. Native meters have maximal limits.
The public result and the native result must agree even when the result
exceeds the operand width. A bound is either absent or an arbitrary ordered
pair of inclusive i128 endpoints. Each rejected target must reproduce both
original endpoints. An unexpected result kind fails the assertion.

`inline_compare` calls the real `Integer::compare_funded` on two arbitrary
i128 values. Each input independently uses either an inline i128 or, when
representable, an inline i64. The result equals signed i128 comparison.
In the public selectors `inline_order` unwraps both inline values before
using this postcondition. A non-inline argument fails the proof.
Unexpected limb fallback and large copies panic. The comparison proof
itself has no replacements.

| Selector | Public decision | Native decision |
| --- | --- | --- |
| add, subtract, negate | evaluate_integer_arithmetic | evaluate_native_integer_non_division after singleton-plan admission |
| ordering | order_numbers on integers with each of the four operators | evaluate_native_integer_ordering |

Inputs are arbitrary signed i64 values widened to i128. Arithmetic covers
unbounded completion, bounded completion and refusal. Ordering covers
less, equal and greater inputs. The inline comparison premise is wider
than these selectors. It does not widen their admitted operands.

## Multiplication and division

The two evaluators call one primitive per side. Each proof replaces that
primitive with a single-threaded function. Its first call stores arbitrary
output and the actual operands. Its second call checks the same operands
and reuses the output. Missing calls, extra calls or a changed operand fail
the proof. Zero division must have no calls.

* `multiply` compares `evaluate_integer_arithmetic` with
  `evaluate_native_integer_multiply_i64`. The shared
  `widened_i64_product` multiplies two i64 values in i128. Even the largest
  absolute product, 2^126, fits. The replacement admits any i128 without
  assumptions. If it fits i64, compare both outcomes and refusal payloads.
  Otherwise check native `CapacityExceeded` for multiplication. The latter
  case is outside the machine row and requires the general evaluator.
* `quotient` and `remainder` compare `divide` with
  `evaluate_native_integer_division` for all three profiles. `modulus`
  compares `modulo` with `evaluate_native_integer_modulo` under its fixed
  Euclidean law. The i64 dividend and nonzero i64 divisor exclude the i128 overflow
  pair. The replacement for `__fsl_truncating_pair` uses only facts in
  `native_integer/verus_proofs.rs::lemma_truncating`. The remainder has
  smaller magnitude than the divisor. A nonzero remainder has the dividend's
  sign and leaves room to adjust the quotient in either direction.
  The public and native profile corrections execute independently. Checks
  include `Undefined::DivisionByZero`, the selected division member,
  `DivisionOutOfDomain` versus `ModuloOutOfDomain`, and both endpoints.

The covers describe reachability in the abstract primitive model. They
do not establish a concrete arithmetic witness for each abstract output.
