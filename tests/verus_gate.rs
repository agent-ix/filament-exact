// SPDX-License-Identifier: AGPL-3.0-or-later
//! Executable binding for the Verus proofs of this crate (docs/verus-proofs.md).
//!
//! The tests run real Verus through `scripts/verus.sh`; they are ignored by
//! default and need `VERUS` to name a Verus binary. `make verus` and
//! `make verus-mutants` run the same scripts.

use ix_trace_rs::trace;
use std::path::{Path, PathBuf};
use std::process::Command;

const PRODUCT_SOURCE: &str = "src/native_integer/wide_product.rs";

fn script(path: &str) -> Command {
    assert!(
        std::env::var_os("VERUS").is_some(),
        "set VERUS to a Verus binary to run this gate"
    );
    let mut command = Command::new(format!("{}/{path}", env!("CARGO_MANIFEST_DIR")));
    command.current_dir(env!("CARGO_MANIFEST_DIR"));
    command
}

/// Every proof verifies: Verus reports no error on the production source.
#[trace("TC-956", "FR-408-AC-13")]
#[trace("TC-957", "FR-409-AC-11")]
#[trace("TC-953", "FR-405-AC-17")]
#[trace("TC-950", "FR-402-AC-13")]
#[trace("TC-951", "FR-403-AC-15")]
#[test]
#[ignore = "runs Verus (a few seconds); set VERUS and run with `make verus`"]
fn verus_proofs_verify() {
    let output = script("scripts/verus.sh").output().expect("start verus.sh");
    let log = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && log.contains(" verified, 0 errors"),
        "the Verus proofs do not verify:\n{log}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn product_source() -> PathBuf {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(PRODUCT_SOURCE);
    let production = std::fs::read(&path).expect("read the production product module");
    assert_eq!(
        production,
        filament_exact::WIDENED_I64_PRODUCT_PROOF_SOURCE.as_bytes(),
        "the verification input must match the module compiled into Exact"
    );
    path
}

fn product_verifier(source: &Path) -> Command {
    let verus = std::env::var_os("VERUS").expect("set VERUS to a Verus binary to run this gate");
    let mut command = Command::new(verus);
    command
        .args([
            "--crate-type=lib",
            "--edition=2021",
            "--verify-root",
            "--no-cheating",
            "--num-threads",
            "4",
        ])
        .arg(source);
    command
}

#[trace("TC-944", "FR-397-AC-8")]
#[test]
#[ignore = "requires installed Verus in the bounded maintainer job"]
fn verus_proves_the_production_signed_product() {
    let output = product_verifier(&product_source())
        .output()
        .expect("start Verus");
    let log = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success()
            && log
                .lines()
                .any(|line| { line.trim() == "verification results:: 3 verified, 0 errors" }),
        "signed product, range lemma and narrowing did not all verify:\n{log}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[trace("TC-944", "FR-397-AC-8")]
#[test]
#[ignore = "requires installed Verus in the bounded maintainer job"]
fn verus_rejects_wrong_signed_product_bodies() {
    const BODY: &str = "(left as i128) * (right as i128)";
    let original = std::fs::read_to_string(product_source()).unwrap();
    assert_eq!(original.matches(BODY).count(), 1);
    for (name, replacement) in [
        ("unsigned", "(left as u64 as i128) * (right as i128)"),
        ("addition", "(left as i128) + (right as i128)"),
    ] {
        let path = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("wide-product-{name}-{}.rs", std::process::id()));
        std::fs::write(&path, original.replacen(BODY, replacement, 1)).unwrap();
        let output = product_verifier(&path)
            .args([
                "--crate-name",
                "wide_product",
                "--verify-function",
                "widened_i64_product",
            ])
            .output()
            .expect("start Verus for the altered production body");
        let diagnostic = String::from_utf8_lossy(&output.stderr);
        let summary = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.code() == Some(1)
                && diagnostic.contains("postcondition not satisfied")
                && summary.contains("0 verified, 1 errors"),
            "{name} did not fail its product postcondition:\n{diagnostic}\n{summary}"
        );
    }
}

/// Every recorded mutant fails a proof with a failed proof obligation; a run
/// that only exhausts the solver's resource limit fails the script.
#[trace("TC-956", "FR-408-AC-14")]
#[trace("TC-957", "FR-409-AC-12")]
#[trace("TC-953", "FR-405-AC-18")]
#[trace("TC-950", "FR-402-AC-14")]
#[trace("TC-951", "FR-403-AC-16")]
#[test]
#[ignore = "runs Verus once per mutant (a few minutes); set VERUS and run with `make verus-mutants`"]
fn verus_mutants_are_killed() {
    for mutants in [
        "scripts/ir1544_verus_mutants.py",
        "scripts/ir1556_verus_mutants.py",
        "scripts/ir1551_verus_mutants.py",
        "scripts/ir1554_verus_mutants.py",
        "scripts/ir1555_verus_mutants.py",
    ] {
        let output = script(mutants).output().expect("start the mutant script");
        let log = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && log.contains("all mutants killed"),
            "{mutants} left a mutant alive or unreliable:\n{log}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
