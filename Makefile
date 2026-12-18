# =============================================================================
# filament-exact Makefile
# =============================================================================

CARGO ?= cargo
# A target with no `std` at all: building for it proves the crate pulls in
# nothing from `std`.
NO_STD_TARGET ?= thumbv7em-none-eabi

.PHONY: help
help:
	@echo "Available targets:"
	@echo "  make figures          - Regenerate docs/images from docs/images/figures.json (ixd build)"
	@echo "  make figures-check    - Fail when docs/images are stale; writes nothing"
	@echo "  make fmt              - Format with rustfmt"
	@echo "  make fmt-check        - Verify formatting (CI gate)"
	@echo "  make lint             - Clippy with -D warnings"
	@echo "  make test             - cargo test"
	@echo "  make test-exhaustive  - Exhaustive FR-401 composition pair sweep (release, ignored tests)"
	@echo "  make kani-meter-gate  - Run the units Kani proofs (not part of make ci)"
	@echo "  make kani-accounting-gate - Run the v2 accounting Kani proofs and mutants (not part of make ci)"
	@echo "  make verus            - Run the Verus proofs (not part of make ci; needs VERUS=<binary>)"
	@echo "  make verus-mutants    - Check that each recorded mutant fails the Verus proofs"
	@echo "  make build-no-std     - Build for $(NO_STD_TARGET)"
	@echo "  make build            - Release build"
	@echo "  make clean            - cargo clean"
	@echo "  make deny             - cargo deny check"
	@echo "  make docs             - cargo doc, denying missing/broken doc links"
	@echo "  make ci               - All CI gates locally (fmt-check + lint + test + build-no-std + deny + docs)"

# =============================================================================
# Format / Lint / Test
# =============================================================================

.PHONY: fmt
fmt:
	$(CARGO) fmt --all

.PHONY: fmt-check
fmt-check:
	$(CARGO) fmt --all -- --check

.PHONY: lint
lint:
	$(CARGO) clippy --all-targets -- -D warnings
	$(CARGO) clippy --all-targets --features test-support -- -D warnings
	$(CARGO) clippy --all-targets --features funding-replay -- -D warnings
	$(CARGO) clippy --all-targets --features json-object -- -D warnings
	$(CARGO) clippy --lib --target $(NO_STD_TARGET) -- -D warnings

.PHONY: test
test:
	$(CARGO) test
	$(CARGO) test --features test-support
	$(CARGO) test --features funding-replay
	$(CARGO) test --features json-object

# The exhaustive pair sweep of FR-401-AC-8; not part of `make ci`.
.PHONY: test-exhaustive
test-exhaustive:
	$(CARGO) test --release --test ir1501_normalize -- --ignored

# `filament-exact` is `#![no_std]` + `alloc`, with every dependency's default
# features off, so it builds for a bare-metal target.
.PHONY: build-no-std
build-no-std:
	$(CARGO) build --locked --target $(NO_STD_TARGET)

.PHONY: build
build:
	$(CARGO) build --release

.PHONY: clean
clean:
	$(CARGO) clean

# =============================================================================
# Supply chain & safety
# =============================================================================

.PHONY: deny
deny:
	$(CARGO) deny check

.PHONY: cargo-audit
cargo-audit:
	$(CARGO) audit

# =============================================================================
# Documentation
# =============================================================================

# cargo doc is a separate lint pass from clippy: rustdoc-only lints such as
# rustdoc::broken_intra_doc_links only fire here, never under `make lint`.
.PHONY: docs
docs:
	RUSTDOCFLAGS="-D warnings" $(CARGO) doc --no-deps --all-features

# =============================================================================
# Composite
# =============================================================================

.PHONY: ci
ci: fmt-check lint test build-no-std deny docs

# Kani proof lane; intentionally separate from make ci. Run one heavy job at a time.
.PHONY: kani-meter-gate
kani-meter-gate:
	cargo test --locked --test meter_kani_gate -- --ignored

# v2 admission proofs and their mutants; run one heavy job at a time.
.PHONY: kani-accounting-gate
kani-accounting-gate:
	cargo test --locked --test accounting_v2_kani_gate -- --ignored --test-threads=1 --nocapture

# Verus proof lane (docs/verus-proofs.md); intentionally separate from make ci.
# VERUS names the Verus binary.
.PHONY: verus
verus:
	scripts/verus.sh

.PHONY: verus-mutants
verus-mutants:
	python3 scripts/ir1544_verus_mutants.py
	python3 scripts/ir1556_verus_mutants.py
	python3 scripts/ir1551_verus_mutants.py
	python3 scripts/ir1554_verus_mutants.py
	python3 scripts/ir1555_verus_mutants.py

# =============================================================================
# Documentation figures
# =============================================================================
# docs/images/figures.json defines the figures; ixd-figures (agent-ix/ix-diagrams) renders them.
# Install it with: cargo install --git https://github.com/agent-ix/ix-diagrams ix-diagrams

IXD ?= ixd

.PHONY: figures
figures:
	$(IXD) build docs/images/figures.json --out docs/images

.PHONY: figures-check
figures-check:
	$(IXD) build docs/images/figures.json --out docs/images --check
