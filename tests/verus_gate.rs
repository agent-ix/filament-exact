// SPDX-License-Identifier: AGPL-3.0-or-later
//! Executable binding for the Verus proofs of this crate (docs/verus-proofs.md).
//!
//! These tests are ignored by default and need `VERUS` to name a Verus binary.
//! The whole-crate tests use the scripts run by `make verus` and
//! `make verus-mutants`. The signed product tests verify the production module.

use ix_trace_rs::trace;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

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
            "--no-cheating",
            "--num-threads",
            "4",
            "--output-json",
        ])
        .arg(source);
    command
}

fn product_verification_report(output: &Output) -> serde_json::Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "the product verifier must return its JSON report: {error}\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn assert_weak_signed_product_capacity_contract_is_rejected(original: &str) {
    const EXACT: &str = "ensures retained == if i64::MIN as i128 <= product && product <= i64::MAX as i128 {\n        Some(product)\n    } else {\n        None\n    }";
    assert_eq!(original.matches(EXACT).count(), 1);
    let weakened = original.replacen(EXACT, "ensures true", 1);
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "wide-product-weak-capacity-{}.rs",
        std::process::id()
    ));
    std::fs::write(&path, weakened).unwrap();
    let output = product_verifier(&path)
        .args(["--crate-name", "wide_product"])
        .output()
        .expect("start Verus for the weakened retention contract");
    let diagnostic = String::from_utf8_lossy(&output.stderr);
    let report = product_verification_report(&output);
    let verification = &report["verification-results"];
    assert!(
        output.status.code() == Some(1)
            && verification["is-verifying-entire-crate"] == true
            && verification["encountered-vir-error"] == false
            && verification["errors"].as_u64().unwrap_or(0) > 0
            && diagnostic.contains("postcondition not satisfied"),
        "weakening the capacity contract must break its dependent obligation:\n{diagnostic}\n{report}"
    );
}

#[trace("TC-944", "FR-397-AC-8")]
#[trace("TC-944", "FR-397-AC-9")]
#[test]
#[ignore = "requires installed Verus in the bounded maintainer job"]
fn verus_proves_the_production_signed_product() {
    let source = product_source();
    let original = std::fs::read_to_string(&source).unwrap();
    let output = product_verifier(&source).output().expect("start Verus");
    let report = product_verification_report(&output);
    let verification = &report["verification-results"];
    assert!(
        output.status.success()
            && verification["success"] == true
            && verification["is-verifying-entire-crate"] == true
            && verification["errors"] == 0
            && [
                "wide_product::widened_i64_product",
                "wide_product::retain_i64_product",
                "wide_product::lemma_wide_i64_product",
                "wide_product::retain_i64_product_for_verus",
                "wide_product::retain_widened_i64_product_for_verus",
                "wide_product::widened_i64_product_interval_for_verus",
            ]
            .iter()
            .all(|name| report["func-details"][name]["failed_proof_notes"] == serde_json::json!([])),
        "signed product, range lemma and narrowing did not all verify:\n{report}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_weak_signed_product_capacity_contract_is_rejected(&original);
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
            .args(["--crate-name", "wide_product"])
            .output()
            .expect("start Verus for the altered production body");
        let diagnostic = String::from_utf8_lossy(&output.stderr);
        let report = product_verification_report(&output);
        let verification = &report["verification-results"];
        assert!(
            output.status.code() == Some(1)
                && verification["is-verifying-entire-crate"] == true
                && verification["encountered-vir-error"] == false
                && verification["errors"] == 1
                && diagnostic.contains("postcondition not satisfied")
                && diagnostic.contains("product as int =="),
            "{name} did not fail its product postcondition:\n{diagnostic}\n{report}"
        );
    }
}

fn decimal_equality_verifier(source: Option<&Path>, module: &str, function: &str) -> Command {
    let mut command = script("scripts/verus.sh");
    if let Some(source) = source {
        command.arg(source);
    }
    command.args([
        "--",
        "--verify-only-module",
        module,
        "--verify-function",
        function,
    ]);
    command
}

/// Check the completed-result contract on the actual public equality entry.
#[trace("FR-418-AC-9")]
#[test]
#[ignore = "requires installed Verus in the bounded maintainer job"]
fn verus_proves_public_decimal_equality() {
    let output = decimal_equality_verifier(None, "equality", "planned_equality")
        .output()
        .expect("start the public Decimal equality verifier");
    let log = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && log.contains(" verified, 0 errors"),
        "the public Decimal equality contract did not verify:\n{log}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn copy_source_tree(source: &Path, copy: &Path) -> std::io::Result<()> {
    std::fs::create_dir(copy)?;
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let destination = copy.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_source_tree(&entry.path(), &destination)?;
        } else {
            std::fs::copy(entry.path(), destination)?;
        }
    }
    Ok(())
}

/// The public settlement and normalized-scale branch have verifier obligations.
#[trace("FR-418-AC-9")]
#[test]
#[ignore = "requires installed Verus in the bounded maintainer job"]
fn verus_rejects_invalid_public_decimal_equality() {
    const SETTLEMENT: &str =
        "crate::operation_result::finish_bounded_outcome(crate::operation_result::finish(decision))";
    let production = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for (name, module, function, source_file, original, replacement) in [
        (
            "wrong-public-result",
            "equality",
            "planned_equality",
            "equality.rs",
            SETTLEMENT,
            "match crate::operation_result::finish_bounded_outcome(crate::operation_result::finish(decision)) {
                Outcome::Completed(equal) => Outcome::Completed(!equal),
                Outcome::Stopped(stop) => Outcome::Stopped(stop),
            }",
        ),
        (
            "always-stopped",
            "equality",
            "planned_equality",
            "equality.rs",
            SETTLEMENT,
            "{
                let _ = decision;
                Outcome::Stopped(Stop::Cancelled { cause: crate::CancelCause::Requested })
            }",
        ),
        (
            "retained-scale",
            "decimal",
            "numerically_equal_with_traversal",
            "decimal.rs",
            "if self.normalized.scale != other.normalized.scale",
            "if self.representation.scale != other.representation.scale",
        ),
    ] {
        let source = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("decimal-equality-{name}-{}", std::process::id()));
        copy_source_tree(&production, &source).expect("copy the production proof sources");
        let path = source.join(source_file);
        let code = std::fs::read_to_string(&path).unwrap();
        assert_eq!(code.matches(original).count(), 1, "{name} must mutate one body");
        std::fs::write(&path, code.replacen(original, replacement, 1)).unwrap();
        let output = decimal_equality_verifier(Some(&source), module, function)
            .output()
            .expect("start Verus for the mutated Decimal equality body");
        std::fs::remove_dir_all(&source).expect("release the mutated source tree");
        let log = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.code() == Some(1)
                && log.contains("verification results::")
                && log.contains(source_file)
                && (log.contains("postcondition not satisfied") || log.contains("assertion failed")),
            "{name} must fail a proof obligation in {function}:\n{log}\n{}",
            String::from_utf8_lossy(&output.stderr)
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
