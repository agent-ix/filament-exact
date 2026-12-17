# Set and Bag constructor agreement

The Kani-only helpers `CollectionValue::kani_integer_set` and
`CollectionValue::kani_integer_bag` take an arbitrary pair of signed 64-bit
integers and an active length from zero through two. They build a value for
operation proofs after admission. They do not meter construction.

Each harness calls `from_admitted_small_ints` with a generous real meter,
integer elements and cardinality 0 through 2 (FR-418-AC-14). It requires
completion and compares kind, element type, bound, occurrence count and every
active element with the insertion builder. It also checks canonical order
and counts an arbitrary probe in the input and output. Set retains one copy
of each distinct member. Bag retains all occurrences. The public constructor
requests the canonical length from Vec. The harness checks that the reported
capacity equals that length in the Kani allocation model. Other allocators
may provide more space. Only the proof builder requests two
slots regardless of occupancy, so it cannot be used to prove retained bytes.

Run each selector separately with unwinding assertions enabled.

```sh
cargo kani --harness collection::unordered_proofs::set_2 --exact --unwind 3 --solver cadical
cargo kani --harness collection::unordered_proofs::bag_2 --exact --unwind 3 --solver cadical
```

Require all three covers (empty, reversed pair and duplicate pair).
Larger capacities, meter exhaustion and destruction are outside these
obligations. Downstream proofs must keep both values alive during comparison
and decline this route above capacity two.
