# Rational evaluator agreement

The reference operations are `order_numbers` on rationals and
`evaluate_rational_arithmetic`. Run each selector separately with
`cargo kani -Z stubbing --harness rational::agreement::ordering --exact --unwind 5 --solver cadical`,
substituting the selector below. Keep covers and unwinding assertions enabled.

| Selector | What must agree |
| --- | --- |
| `ordering` | All four public order comparisons and `native_rational_order` |
| `add`, `subtract`, `multiply` | The public evaluator's arguments to the shared finish and the checked unreduced pair from `native_rational::form`. The original meter and optional domain must reach the finish and its answer must propagate. |
| `divide` | For nonzero c, the evaluator and `rational_divide_parts_i64` give (aq, pc) from a/p and c/q. The denominator has the sign of c. The meter, domain and answer checks are the same as for addition. |
| `divide_zero` | For any 0/q both sides return `Undefined::DivisionByZero` without a product or finish call. |
| `negate` | `rational_negate_parts_i64` gives (−a, p), including when a is the minimum i64. The evaluator passes these parts to the same finish without products and propagates its answer. |
| `finish` | The machine entry forwards both raw integers to the public normalizer once. Its answer determines membership, the completed value or the full refused domain. |

## Inputs and multiplications

Numerators are arbitrary signed i64 values and denominators are positive
i64 values. The proof constructs internal pairs directly to include
unreduced inputs. This is a superset for the algebraic steps. It does
not authorize bypassing public constructors or checking input membership
on raw parts. In particular, equality of the concrete fields would give the
wrong rule answer for 2/4 and 1/2.

The native path records the arguments to each checked i128 product.
The public path must call `widened_i64_product` with the same arguments
in the same order and consumes the recorded results. A missing, extra
or out-of-range call fails. Each result ranges independently over a
superset of the corresponding mathematical products, even if two calls
happen to have identical inputs. The bounds come from
`native_rational::verus_proofs::lemma_product_i64`. Two positive factors
give a positive product. Division also uses `lemma_negative_product` for
a positive factor times a negative one. Each cross-product has magnitude at most
2^126 − 2^63, so even the sum of the magnitudes fits signed i128.
The public comparison uses the [inline comparison proof](integer-agreement.md).

## Normalization and accounting

After charging operands and arithmetic, pass checked raw parts to
`finish_rational_arithmetic_with_funding`. This entry and the public
evaluator call `finish_rational_funded`. It charges the unreduced size,
reduces with `Rational::normalize_funded`, checks the reduced parts and
charges retention on success. A refusal preserves both intervals.
The older native add, subtract and multiply entries still use
`native_fraction::reduce` for their own callers.

The finish accepts a signed raw denominator. The proof ranges over every
nonzero i128 denominator, including negative ones from division. It supplies an arbitrary signed i128 numerator and positive
i128 denominator as the normalizer's reply. It checks every ordered i128
numerator interval and positive denominator interval, or no domain.
This relies on using the same real reduction in both paths. It proves
neither equivalence of different GCD implementations nor tractability of
the GCD inside a generated harness. The selectors permit accounting.
The funded operation tests check the actual event sequence and caller
denials separately.
