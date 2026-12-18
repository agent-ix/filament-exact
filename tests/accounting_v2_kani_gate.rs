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

const PROOFS: [&str; 9] = [
    "v2_cumulative_sum_overflow_is_denied_without_wrap",
    "v2_simultaneous_denial_reports_first_counter_in_field_order",
    "v2_ordinal_overflow_is_invalid_and_changes_nothing",
    "v2_denied_slice_keeps_paid_prefix_and_slot",
    "v2_cancellation_names_next_slot_with_paid_prefix",
    "v2_state_is_fixed_size_and_independent_of_grant_count",
    "v2_token_commits_only_in_its_account_and_slot",
    "v2_power_publishes_only_after_retention_commit",
    "v2_power_cancelled_before_retention_publishes_nothing",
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
        harness: "v2_cumulative_sum_overflow_is_denied_without_wrap",
        check: "a grant lands exactly the model counters",
    },
    Mutant {
        cfg: "kani_mutant_wrap_add",
        harness: "v2_cumulative_sum_overflow_is_denied_without_wrap",
        check: "an available request is granted",
    },
    Mutant {
        cfg: "kani_mutant_publish_denied",
        harness: "v2_power_publishes_only_after_retention_commit",
        check: "a value is returned only when every grant was available",
    },
    Mutant {
        cfg: "kani_mutant_denial_order",
        harness: "v2_simultaneous_denial_reports_first_counter_in_field_order",
        check: "the denial names the first unavailable counter",
    },
    Mutant {
        cfg: "kani_mutant_stale_pending",
        harness: "v2_cancellation_names_next_slot_with_paid_prefix",
        check: "cancellation after k grants names slot k + 1",
    },
];

/// Kani prints ` ** N of M cover properties satisfied`; accept only N == M.
fn covers_all_satisfied(log: &str) -> bool {
    log.lines().any(|line| {
        let words: Vec<&str> = line.split_whitespace().collect();
        matches!(words.as_slice(), ["**", n, "of", m, "cover", "properties", "satisfied", ..] if n == m)
    })
}

/// Per-harness wall-clock limit; a harness that does not finish in time fails the gate.
const TIMEOUT: Duration = Duration::from_secs(30 * 60);

fn run_proof(proof: &str, rustflags: Option<&str>) -> (Output, Duration) {
    let mut command = Command::new("cargo");
    command
        .args(["kani", "--harness"])
        .arg(format!("accounting::v2_proofs::{proof}"))
        .args(["-Z", "function-contracts", "--exact"])
        .args([
            "--jobs",
            "1",
            "--solver",
            "cadical",
            "--output-format",
            "regular",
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
            log.lines().any(|line| {
                line.contains("Description:") && line.contains(mutant.check)
            }),
            "{} failed {} without the check `{}`:\n{log}",
            mutant.cfg,
            mutant.harness,
            mutant.check
        );
    }
}
