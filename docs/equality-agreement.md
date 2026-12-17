# Equality agreement proofs

The equality planner computes the result while it counts occurrence pairs.
For operands of a known type, the agreement crate can call the same integer,
UUID and retained-text comparisons through the hidden `cfg(kani)` module
`filament_exact::kani_equality`. The calls permit funding requests and do
not prove that a caller's budget suffices. The public evaluator still handles
funding and checks types during traversal.

The leaf harnesses draw arbitrary operands. The dispatch harnesses also call
`plan_pairs_funded` on concrete equal and unequal examples of each kind and
check completion, one occurrence pair and the same decision. They retain
both owners and the planner result through the last assertion.

| Entry | Leaf harness | Dispatch harness | Scope |
| --- | --- | --- | --- |
| `integer` | `integer_leaf` | `integer_dispatch` | Signed 64-bit inputs converted to Exact integers |
| `uuid` | `uuid_leaf` | `uuid_dispatch` | All 16 network-order octets |
| `text` | `text_scalar` | `text_dispatch` | One Unicode scalar on each side, after retention in the same profile |

Run each selector by its full name. For example, use
`cargo kani --harness equality::kani_equality::uuid_dispatch --exact --solver cadical --unwind 17`.
Use unwind 17 for both UUID selectors to cover the byte comparison, 3 for
the other dispatch selectors and 6 for the other leaves. Require success
and both covers. These proofs complement the funding checks for FR-418-AC-2
and FR-418-AC-9.

The `field_step` harness checks only the Boolean fold used by the planner.
It cannot establish declaration identity, slot shape, visit count, traversal
or the correctness of the field comparisons. A generator must prove the
applicable traversal and its own generated operations before relying on them.
