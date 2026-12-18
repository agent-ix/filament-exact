# Accounting admission proof gate

`make kani-accounting-gate` runs the ignored tests in
`tests/accounting_v2_kani_gate.rs`. They run real Kani on the v2 admission
wrapper (`src/accounting/v2.rs`: `preflight`, `commit`, cancellation) and on the
result-retention wrapper of the integer power (`src/integer_pow.rs`
`retain_result`). The proofs are independent of value arithmetic: no harness
reaches `Integer` arithmetic, and the value is a fixed `Integer::one()`.

The gate is not part of `make ci`. Run it on the shared host as one kani-class
job, one proof at a time (the test itself runs harnesses sequentially):

```bash
ix-build run --class kani -- make kani-accounting-gate
```

A harness that does not finish within 30 minutes, runs out of memory or fails
to compile fails the gate; none of those is a verdict.

## Solver flags

```
cargo kani -Z function-contracts -Z unstable-options --harness <path> --exact \
  --jobs 1 --solver cadical --output-format regular --cbmc-args --unwindset memcmp.0:91
```

- `#[kani::unwind(13)]` on every harness covers the 11-iteration loops over
  `LimitKind::ALL`.
- `--unwindset memcmp.0:91` bounds the byte comparison CBMC lowers `[u64; 11]`
  equality to (`commit` compares the paid prefix with the token's, 88 bytes).
  It needs `-Z unstable-options`.
- Checks are named with `kani::assert(condition, "name")`: a formatted `assert!`
  message is dropped, so a mutant failure would not identify its check.
- Every harness that narrows a symbolic input with `kani::assume`, or
  whose cases are chosen by symbolic data, lists `kani::cover!` checks. The gate
  pins each harness's cover count in `PROOFS` and requires exactly that many,
  all satisfied; a deleted cover fails it.
- Kani reports a harness SUCCESSFUL even when checks in it are UNREACHABLE, and an unreachable named
  check proves nothing. The gate pins, per harness, how many of the checks
  named in the proof modules are UNREACHABLE (the `kani::assert(false, ..)` arms
  of `let .. else`, and branches the harness's model rules out, such as the
  denial checks of a harness with no denial). A harness that turns vacuous
  makes more named checks unreachable and fails the gate.

## Proved properties and domains

Independent model in the harnesses: a counter is unavailable when its new
value exceeds its bound, with cumulative sums in `u128` (S counters: `max(paid,
amount)`); the first unavailable counter is the first in `ScalarLimits` field
order (the eight S counters, then W, R, P).

| Harness | Property | Domain |
| --- | --- | --- |
| `accounting::v2::proofs::v2_cumulative_sum_overflow_is_denied_without_wrap` | A grant whose W, R or P sum exceeds `u64::MAX` is denied, never wrapped; an available one lands exactly the model counters; a denial changes no counter | all 11 paid counters, W, R, P amounts symbolic; bounds `u64::MAX`; ordinal 5 |
| `accounting::v2::proofs::v2_size_high_water_is_a_maximum` | S counters take the maximum of paid value and requested sizes, never lower, never add | symbolic paid and three size requests (two on one counter); bounds `u64::MAX` |
| `accounting::v2::proofs::v2_cumulative_denial_reports_first_of_work_results_projection` | The denial names the first unavailable of W, R, P with exact bound, consumed and request, and commits nothing. This is where R and P denials are proved | W, R, P bounds and amounts symbolic; paid zero |
| `accounting::v2::proofs::v2_simultaneous_denial_reports_first_counter_in_field_order` | Every pattern of unavailable counters over S field 0, S field 7 and W reports the earliest in field order, atomically | the 8 patterns, concrete bounds 0 or `u64::MAX`, amounts 1 |
| `accounting::v2::proofs::v2_ordinal_overflow_is_invalid_and_changes_nothing` | The grant at slot `u64::MAX - 1` installs `u64::MAX`; a request at `u64::MAX` is invalid and changes nothing | concrete slots; the request's `work` and next-pending ordinal are symbolic |
| `accounting::v2::proofs::v2_denied_slice_keeps_paid_prefix_and_slot` | A denied slice keeps the paid snapshot and the previous pending descriptor; the denial record carries the unchanged snapshot and names the denied slot. Denies on W only (the other bounds are `u64::MAX`) | symbolic W bound, paid W and W, R, P amounts; the model's denial is assumed (one cover shows it satisfiable) |
| `accounting::v2::proofs::v2_cancellation_names_next_slot_with_paid_prefix` | Cancellation after k grants names slot k + 1 (never k) with exactly those grants paid; a token prepared before cancelling commits nothing; later preflights stop | two grants of concrete work, cause `Requested`, ordinal 5 |
| `accounting::v2::proofs::v2_state_is_fixed_size_and_independent_of_grant_count` | Bounded storage (see below): same final counters whether a request is split or combined; pending is replaced, not appended | symbolic work, results, projection (each below 2^62) and two S sizes; concrete ordinal 5 |
| `accounting::v2::proofs::v2_token_commits_only_in_its_account_and_slot` | A foreign token is `AccountMismatch`; a stale token (another grant committed since) is invalid; neither pays | symbolic W amount below 2^32; fresh accounts at ordinal 0; tokens go through the `prepare` rewrite |
| `accounting::v2::proofs::v2_untouched_token_commits_from_a_paid_prefix` | The token `preflight` builds commits as it stands, without the `prepare` rewrite: `preflight`'s copy of the account identity and paid prefix is correct, so the grant lands exactly the model counters and installs the next pending descriptor | symbolic paid prefix (not all zero, covered) and W, R, P amounts with no sum overflow; bounds `u64::MAX`; no size requests; ordinal 5 |
| `integer_pow::proofs::v2_retention_committed_publishes_the_value` | `retain_result` returns the value only with R paid by one and the pending slot advanced | R bound `u64::MAX`; fixed value `Integer::one()` |
| `integer_pow::proofs::v2_retention_cancelled_publishes_nothing` | A cancellation observed before `retain_result`'s R request returns no value, R unpaid, retention slot reported pending | cause `Deadline`; calls `retain_result` |
| `integer_pow::proofs::v2_retention_cancelled_before_commit_publishes_nothing` | A cancellation between preflight and commit: the `commit` helper returns `Cancelled`, the harness's own `publish_after_commit` returns no value, R unpaid, retention slot pending | cause `Requested`; does not call `retain_result` |
| `integer_pow::proofs::v2_retention_foreign_token_publishes_nothing` | A foreign token never retains through the `commit` helper: no value (via the harness's own `publish_after_commit`), nothing paid in either account | concrete; does not call `retain_result` |

### What retention proofs establish

- `retain_result` (called by two harnesses) publishes the value after a
  committed R and withholds it when a cancellation is observed before its R
  request.
- The `commit` helper that every `integer_pow` grant goes through turns any
  result other than `Granted` into `Err`; two harnesses prove this for a
  cancelled and a foreign token, publishing through the harness's own
  `publish_after_commit`.
- R denials are proved at the admission level, in
  `v2_cumulative_denial_reports_first_of_work_results_projection` and
  `v2_cumulative_sum_overflow_is_denied_without_wrap`, not by
  `v2_denied_slice_keeps_paid_prefix_and_slot`, which can deny only on W.
- A token commits once and only in its own account
  (`v2_token_commits_only_in_its_account_and_slot`).
- Not proved: that `evaluate_with_kernel` (or `evaluate_integer_pow_v2`) calls
  `retain_result`, or that an evaluator exit carries a value only through it.
  No harness reaches either function, so a change that returned `Ok(result)`
  from `evaluate_with_kernel` without `retain_result` would fail no harness.
  This is a non-claim; the normal tests of `integer_pow` cover the call.

### Bounded storage

An admission holds the limits, one `[u64; 11]` paid snapshot, one pending
`EventDescriptor`, the account identity and an optional cancellation. The
`GrantRequest::sizes` `Vec` lives only in the transient token and is dropped by
`commit`; `GrantRecord` carries one snapshot and no collection. The harness
asserts `size_of::<PaidSnapshot>() == 88` and that a split history reaches the
same state as a combined grant, so the stored state does not grow with the
number of grants. Allocation behaviour of the evaluator is not part of this
claim.

## Narrowings (what is not symbolic, and why)

Every harness stays well under 16 GB (peak 4.1 GB). These limits were found by
running into the memory cap and narrowing, never by raising it:

- Dropping any `EventDescriptor` makes CBMC unwind the drop glue of the
  `EventLocus::Checked` arm (`NodeKey`, `triomphe::Arc<NodeData>`, recursive
  `NodeData`/`Vec<FlatSegment>`), which exhausts memory. Results of the code
  under proof are held in `ManuallyDrop`, loci are the constant
  `RoutePosition { route: 0, ordinal: 0 }`, and descriptors are compared with a
  field-wise helper.
- Stream ordinals are concrete (0 or 5): symbolic ordinals add overflow paths
  that exhaust memory. The `u64::MAX` boundary has its own harness.
- A symbolic S denial before commit cannot be proved: the two return values of
  `preflight` merge in one slot and `commit` then unwinds the `Checked` drop
  glue. S-side denial order is therefore enumerated over concrete bounds
  (`v2_simultaneous_denial...`); symbolic bounds are used only for W, R, P and
  for the paid prefix with bounds at `u64::MAX`.
- Two sequential grants with symbolic limits, symbolic counter kinds and a
  symbolic `CancelCause` each exceed the memory cap; cancellation harnesses use a
  concrete cause and concrete work.
- The whole `evaluate_integer_pow_v2` pulls in `Integer` power and
  multiplication scratch recursion and exhausts memory. `retain_result` was
  extracted from `evaluate_with_kernel` (no behaviour change) and is the proved
  wrapper. A wrapper harness over a denied R grant did not terminate within
  8 GB (CBMC cannot commit a denial built from a merged `preflight` result), so
  R denials are proved only at the admission level.
- `prepare`, the helper every `accounting::v2` harness commits through except
  `v2_untouched_token_commits_from_a_paid_prefix`, overwrites the token's
  `origin`, `paid_before`, `request.event` and `request.next_pending` with the
  harness's own values, because a symbolic size denial merges `preflight`'s two
  return values and CBMC then runs out of memory on the token's drop glue.
  `preflight`'s construction of those fields is therefore proved only for
  requests without size increments (the untouched-token harness and its
  `kani_mutant_paid_before` mutant); for requests with size increments only the
  computed `staged_sizes` is proved, and the copied fields are assumed correct.

## Non-claims

- Symbolic S-counter denial followed by a commit is not proved. The S-side denial order is proved only over the concrete patterns of `v2_simultaneous_denial_reports_first_counter_in_field_order`; a symbolic S comparison before `commit` exhausts memory.
- A denied R grant through `retain_result` is not proved at the wrapper level (see Narrowings); R denials are proved at the admission level only.
- That the evaluators call `retain_result` (or that an exit with a value must pass through it) is not proved: no harness reaches `evaluate_with_kernel`.
- `preflight`'s copy of the account identity, paid prefix, event and next pending is not proved for requests with size increments (see Narrowings).
- Value arithmetic and the unretained power core are out of scope for these proofs.

## Mutants

A mutant is a source switch compiled in with `RUSTFLAGS="--cfg <name>"`
(declared in `Cargo.toml` `unexpected_cfgs`); the code reads `cfg!(<name>)`, so
the unmutated build is unchanged. The gate test
`accounting_v2_kani_proofs_detect_mutants` builds each mutant and requires the
named check to be among the failures.

| Mutant | Source change | Harness that must fail | Failing check |
| --- | --- | --- | --- |
| `kani_mutant_omit_grant` | `commit` skips the R counter update | `v2_cumulative_sum_overflow_is_denied_without_wrap` | a grant lands exactly the model counters |
| `kani_mutant_wrap_add` | the cumulative sum wraps | `v2_cumulative_sum_overflow_is_denied_without_wrap` | an unavailable request is denied |
| `kani_mutant_paid_before` | `preflight` stores a zero paid prefix in the token | `v2_untouched_token_commits_from_a_paid_prefix` | an untouched token commits from a paid prefix |
| `kani_mutant_publish_denied` | the private `commit` helper of `integer_pow`, used by every grant there including the retention, returns `Ok` on any outcome (a wrongly published result) | `v2_retention_foreign_token_publishes_nothing` | a commit that did not grant publishes no value |
| `kani_mutant_denial_order` | `commit` checks P, R, W | `v2_cumulative_denial_reports_first_of_work_results_projection` | the denial names the first unavailable counter |
| `kani_mutant_stale_pending` | a grant keeps the old pending descriptor | `v2_cancellation_names_next_slot_with_paid_prefix` | a grant under a live handle is granted |

## Results

Recorded on titan, Kani 0.68.0 / CBMC 6.11.0, one kani-class request per
harness. Peak memory is the cgroup peak of the whole request (cargo compile
included); time is Kani's reported verification time.

| Harness (`v2_` prefix dropped) | Verification time | Peak memory | Covers |
| --- | --- | --- | --- |
| cumulative_sum_overflow_is_denied_without_wrap | 17.8 s | 1.56 GB | 2 of 2 |
| size_high_water_is_a_maximum | 20.0 s | 1.86 GB | 2 of 2 |
| cumulative_denial_reports_first_of_work_results_projection | 18.3 s | 1.67 GB | 3 of 3 |
| simultaneous_denial_reports_first_counter_in_field_order | 89.4 s | 4.13 GB | - |
| ordinal_overflow_is_invalid_and_changes_nothing | 4.8 s | 0.53 GB | - |
| denied_slice_keeps_paid_prefix_and_slot | 7.2 s | 0.67 GB | - |
| cancellation_names_next_slot_with_paid_prefix | 15.5 s | 1.55 GB | - |
| state_is_fixed_size_and_independent_of_grant_count | 25.0 s | 2.11 GB | - |
| token_commits_only_in_its_account_and_slot | 9.2 s | 0.91 GB | - |
| retention_committed_publishes_the_value | 19.7 s | 0.63 GB | - |
| retention_cancelled_publishes_nothing | 5.2 s | 0.49 GB | - |
| retention_cancelled_before_commit_publishes_nothing | 14.0 s | 0.48 GB | - |
| retention_foreign_token_publishes_nothing | 14.2 s | 0.47 GB | - |

All 14 report `VERIFICATION:- SUCCESSFUL` (the table lists the first 13 runs; `untouched_token_commits_from_a_paid_prefix` took 7.8 s and 0.51 GB, its mutant `paid_before` 7.8 s and 0.52 GB), and `make kani-accounting-gate` passed both tests end to end (387 s, 2 passed). After merging provider PR #246 (the retaining power is the unretained core plus one `ResultRetention` grant, proved through `retain_result`) the gate passed again: 430 s, 2 passed, 13 proofs and 5 mutants as specified, whole-gate peak 4.2 GB. After the review round (untouched-token harness, pinned covers and unreachable counts) the gate passed once more: 455 s, 2 passed, 14 proofs and 6 mutants, whole-gate peak 4.16 GB. Per-harness times moved by at most about 40 percent (host load; the table above is the first run). Mutants (all `VERIFICATION:- FAILED`
on exactly the named check; verification time and peak memory):

| Mutant | Time | Peak memory |
| --- | --- | --- |
| omit_grant | 17.4 s | 1.09 GB |
| wrap_add | 12.7 s | 1.25 GB |
| publish_denied | 8.8 s | 0.48 GB |
| denial_order | 19.1 s | 1.73 GB |
| stale_pending | 6.3 s | 0.50 GB |

## What remains of the v1 proofs

The dead monolithic `src/accounting/kani_proofs.rs` (excluded from
compilation) is deleted. `src/accounting/units_proofs.rs`,
`tests/meter_kani_gate.rs`, `make kani-meter-gate` and `docs/meter-kani-gate.md`
(FR-359-AC-9) still prove `Meter::charge_units`; they stay until the consumers
of `Meter` (`src/accounting/units.rs`, `units_reference.rs`, `units_tests.rs`,
`ieee_units_tests.rs`, `work_scope_tests.rs`) move to the v2 accounting, and
they go with `Meter`.
