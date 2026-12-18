# filament-exact

The exact-value kernel: checked identity, outcome and refusal, provenance and bound value types, with no dependency on any other crate in the Filament ecosystem.

## Commands

`make kani-meter-gate` runs the units Kani proofs (FR-359-AC-9); it is not part of `make ci`. Run one heavy job at a time; see `docs/meter-kani-gate.md`.
`make kani-accounting-gate` runs the v2 admission proofs and their mutants; see `docs/accounting-kani-gate.md`.

```bash
make fmt            # format with rustfmt
make fmt-check      # verify formatting (CI gate)
make lint           # clippy with -D warnings
make test           # cargo test (default features, then test-support)
make build          # release build
make clean          # cargo clean
make deny           # cargo deny check
make ci             # fmt-check + lint + test + no_std build + deny + docs
```

## Safety scaffolding

Backported from `agent-ix/ecaz`:

- `clippy.toml` pins MSRV to `1.98` and caps cognitive complexity / arg count
- `deny.toml` allow-lists licenses and denies unknown registries/git sources
- `rustfmt.toml` uses 100-char width and `StdExternalCrate` import grouping. CI fails on drift.
- `rust-toolchain.toml` pins Rust 1.100.0 with rustfmt and clippy.

## Layout

```
src/lib.rs             # crate root; unit tests sit beside the code
spec/                  # the requirements this crate owns
```
