// SPDX-License-Identifier: AGPL-3.0-or-later
//! Executable binding for the Kani proofs of the v2 admission wrapper.
//!
//! The tests run real Kani; they are ignored by default and run by
//! `make kani-accounting-gate`. Each harness must report
//! `VERIFICATION:- SUCCESSFUL` with every cover satisfied within 30 minutes, and
//! each recorded mutant must make its harness report `VERIFICATION:- FAILED`
//! on the named check. See `docs/accounting-kani-gate.md`.

use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

const PROOFS: [&str; 13] = [
    "accounting::v2::proofs::v2_cumulative_sum_overflow_is_denied_without_wrap",
    "accounting::v2::proofs::v2_size_high_water_is_a_maximum",
    "accounting::v2::proofs::v2_cumulative_denial_reports_first_of_work_results_projection",
    "accounting::v2::proofs::v2_simultaneous_denial_reports_first_counter_in_field_order",
    "accounting::v2::proofs::v2_ordinal_overflow_is_invalid_and_changes_nothing",
    "accounting::v2::proofs::v2_denied_slice_keeps_paid_prefix_and_slot",
    "accounting::v2::proofs::v2_cancellation_names_next_slot_with_paid_prefix",
    "accounting::v2::proofs::v2_state_is_fixed_size_and_independent_of_grant_count",
    "accounting::v2::proofs::v2_token_commits_only_in_its_account_and_slot",
    "integer_pow::proofs::v2_retention_committed_publishes_the_value",
    "integer_pow::proofs::v2_retention_cancelled_publishes_nothing",
    "integer_pow::proofs::v2_retention_cancelled_before_commit_publishes_nothing",
    "integer_pow::proofs::v2_retention_foreign_token_publishes_nothing",
];

/// A source mutant: the `--cfg` that compiles it in, the harness that must fail
/// and the named check that must be among its failures.
struct Mutant {
    cfg: &'static str,
    harness: &'static str,
    check: &'static str,
}

const MUTANTS: [Mutant; 5] = [
    Mutant {
        cfg: "kani_mutant_omit_grant",
        harness: "accounting::v2::proofs::v2_cumulative_sum_overflow_is_denied_without_wrap",
        check: "a grant lands exactly the model counters",
    },
    Mutant {
        cfg: "kani_mutant_wrap_add",
        harness: "accounting::v2::proofs::v2_cumulative_sum_overflow_is_denied_without_wrap",
        check: "an unavailable request is denied",
    },
    Mutant {
        cfg: "kani_mutant_publish_denied",
        harness: "integer_pow::proofs::v2_retention_foreign_token_publishes_nothing",
        check: "a commit that did not grant publishes no value",
    },
    Mutant {
        cfg: "kani_mutant_denial_order",
        harness:
            "accounting::v2::proofs::v2_cumulative_denial_reports_first_of_work_results_projection",
        check: "the denial names the first unavailable counter",
    },
    Mutant {
        cfg: "kani_mutant_stale_pending",
        harness: "accounting::v2::proofs::v2_cancellation_names_next_slot_with_paid_prefix",
        check: "a grant under a live handle is granted",
    },
];

/// Kani prints ` ** N of M cover properties satisfied` for a harness with covers;
/// accept only N == M. A harness without covers prints no such line.
fn covers_all_satisfied(log: &str) -> bool {
    log.lines()
        .filter(|line| line.contains("cover properties satisfied"))
        .all(|line| {
            let words: Vec<&str> = line.split_whitespace().collect();
            matches!(words.as_slice(), ["**", n, "of", m, ..] if n == m)
        })
}

/// The descriptions of the checks Kani reports as failed.
fn failed_checks(log: &str) -> impl Iterator<Item = &str> {
    let mut failing = false;
    log.lines().filter_map(move |line| {
        let line = line.trim();
        if let Some(status) = line.strip_prefix("- Status: ") {
            failing = status == "FAILURE";
        }
        line.strip_prefix("- Description: ").filter(|_| failing)
    })
}

/// Per-harness wall-clock limit; a harness that does not finish in time fails the gate.
const TIMEOUT: Duration = Duration::from_secs(30 * 60);

fn run_proof(proof: &str, rustflags: Option<&str>) -> (Output, Duration) {
    let mut command = Command::new("cargo");
    command
        .args(["kani", "--harness"])
        .arg(proof)
        .args([
            "-Z",
            "function-contracts",
            "-Z",
            "unstable-options",
            "--exact",
        ])
        .args([
            "--jobs",
            "1",
            "--solver",
            "cadical",
            "--output-format",
            "regular",
            "--cbmc-args",
            "--unwindset",
            "memcmp.0:91",
        ])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(flags) = rustflags {
        command.env("RUSTFLAGS", flags);
    }
    let started = Instant::now();
    let child = command.spawn().expect("start cargo kani");
    let pid = child.id();
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let _ = sender.send(child.wait_with_output());
    });
    match receiver.recv_timeout(TIMEOUT) {
        Ok(output) => (output.expect("wait for cargo kani"), started.elapsed()),
        Err(_) => {
            let _ = Command::new("pkill")
                .args(["-TERM", "-P", &pid.to_string()])
                .status();
            let _ = Command::new("kill").arg(pid.to_string()).status();
            panic!("{proof} did not finish within {TIMEOUT:?}");
        }
    }
}

#[test]
#[ignore = "runs Kani/CBMC; run with `make kani-accounting-gate`"]
fn accounting_v2_kani_proofs_verify() {
    for proof in PROOFS {
        let (output, elapsed) = run_proof(proof, None);
        let log = String::from_utf8_lossy(&output.stdout);
        println!("{proof}: {elapsed:?}");
        assert!(
            output.status.success() && log.contains("VERIFICATION:- SUCCESSFUL"),
            "{proof} did not verify:\n{log}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            covers_all_satisfied(&log),
            "{proof} left a cover unsatisfied:\n{log}"
        );
    }
}

#[test]
#[ignore = "runs Kani/CBMC on compiled-in mutants; run with `make kani-accounting-gate`"]
fn accounting_v2_kani_proofs_detect_mutants() {
    for mutant in MUTANTS {
        let flags = format!("--cfg {}", mutant.cfg);
        let (output, elapsed) = run_proof(mutant.harness, Some(&flags));
        let log = String::from_utf8_lossy(&output.stdout);
        println!("{} on {}: {elapsed:?}", mutant.cfg, mutant.harness);
        assert!(
            log.contains("VERIFICATION:- FAILED"),
            "{} was not detected by {}:\n{log}\n{}",
            mutant.cfg,
            mutant.harness,
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            failed_checks(&log).any(|description| description.contains(mutant.check)),
            "{} failed {} without the check `{}`:\n{log}",
            mutant.cfg,
            mutant.harness,
            mutant.check
        );
    }
}
