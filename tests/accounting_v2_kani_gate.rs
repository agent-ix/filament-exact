// SPDX-License-Identifier: AGPL-3.0-or-later
//! Executable binding for the Kani proofs of the v2 admission wrapper.
//!
//! The tests run real Kani; they are ignored by default and run by
//! `make kani-accounting-gate`. Each harness must report
//! `VERIFICATION:- SUCCESSFUL` within 30 minutes with exactly its pinned number
//! of covers, all satisfied, and exactly its pinned number of unreachable
//! named checks (the `kani::assert(false, ..)` arms of `let .. else`, and the
//! branches a harness's model rules out). A harness that goes vacuous makes
//! named checks unreachable, so the count rises and the gate fails. Each
//! recorded mutant must make its harness report `VERIFICATION:- FAILED` on the
//! named check. See `docs/accounting-kani-gate.md`.

use std::collections::BTreeSet;
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

/// A harness and the reachability evidence the gate pins for it.
struct Proof {
    name: &'static str,
    /// `kani::cover!` checks; every one must be satisfied.
    covers: usize,
    /// Named checks Kani reports as unreachable.
    unreachable: usize,
}

const fn proof(name: &'static str, covers: usize, unreachable: usize) -> Proof {
    Proof {
        name,
        covers,
        unreachable,
    }
}

const PROOFS: [Proof; 14] = [
    proof(
        "accounting::v2::proofs::v2_cumulative_sum_overflow_is_denied_without_wrap",
        2,
        0,
    ),
    proof(
        "accounting::v2::proofs::v2_size_high_water_is_a_maximum",
        2,
        9,
    ),
    proof(
        "accounting::v2::proofs::v2_cumulative_denial_reports_first_of_work_results_projection",
        3,
        0,
    ),
    proof(
        "accounting::v2::proofs::v2_simultaneous_denial_reports_first_counter_in_field_order",
        0,
        0,
    ),
    proof(
        "accounting::v2::proofs::v2_ordinal_overflow_is_invalid_and_changes_nothing",
        0,
        0,
    ),
    proof(
        "accounting::v2::proofs::v2_denied_slice_keeps_paid_prefix_and_slot",
        1,
        1,
    ),
    proof(
        "accounting::v2::proofs::v2_cancellation_names_next_slot_with_paid_prefix",
        0,
        2,
    ),
    proof(
        "accounting::v2::proofs::v2_state_is_fixed_size_and_independent_of_grant_count",
        1,
        0,
    ),
    proof(
        "accounting::v2::proofs::v2_token_commits_only_in_its_account_and_slot",
        1,
        2,
    ),
    proof(
        "accounting::v2::proofs::v2_untouched_token_commits_from_a_paid_prefix",
        2,
        1,
    ),
    proof(
        "integer_pow::proofs::v2_retention_committed_publishes_the_value",
        0,
        0,
    ),
    proof(
        "integer_pow::proofs::v2_retention_cancelled_publishes_nothing",
        0,
        0,
    ),
    proof(
        "integer_pow::proofs::v2_retention_cancelled_before_commit_publishes_nothing",
        0,
        0,
    ),
    proof(
        "integer_pow::proofs::v2_retention_foreign_token_publishes_nothing",
        0,
        0,
    ),
];

/// A source mutant: the `--cfg` that compiles it in, the harness that must fail
/// and the named check that must be among its failures.
struct Mutant {
    cfg: &'static str,
    harness: &'static str,
    check: &'static str,
}

const MUTANTS: [Mutant; 6] = [
    Mutant {
        cfg: "kani_mutant_paid_before",
        harness: "accounting::v2::proofs::v2_untouched_token_commits_from_a_paid_prefix",
        check: "an untouched token commits from a paid prefix",
    },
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

/// Kani prints ` ** N of M cover properties satisfied` for a harness with
/// covers and no such line for one without. Returns `Some(N)` when every cover
/// is satisfied (`N == M`), and `None` when one is not.
fn satisfied_covers(log: &str) -> Option<usize> {
    let mut satisfied = 0;
    for line in log
        .lines()
        .filter(|line| line.contains("cover properties satisfied"))
    {
        let words: Vec<&str> = line.split_whitespace().collect();
        let ["**", n, "of", m, ..] = words.as_slice() else {
            return None;
        };
        if n != m {
            return None;
        }
        satisfied += n.parse::<usize>().ok()?;
    }
    Some(satisfied)
}

/// Every string literal of the proof modules: the names of their checks. The
/// library's own checks are routinely unreachable and are not counted.
fn named_checks() -> BTreeSet<&'static str> {
    [
        include_str!("../src/accounting/v2_proofs.rs"),
        include_str!("../src/integer_pow_proofs.rs"),
    ]
    .into_iter()
    .flat_map(|source| source.split('"').skip(1).step_by(2))
    .collect()
}

/// The number of checks a harness names that Kani reports as unreachable.
fn unreachable_named_checks(log: &str) -> usize {
    let names = named_checks();
    let mut unreachable = false;
    let mut count = 0;
    for line in log.lines().map(str::trim) {
        if let Some(status) = line.strip_prefix("- Status: ") {
            unreachable = status == "UNREACHABLE";
        } else if let Some(description) = line.strip_prefix("- Description: ") {
            if unreachable && names.contains(description.trim_matches('"')) {
                count += 1;
            }
        }
    }
    count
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
    for Proof {
        name: proof,
        covers,
        unreachable,
    } in PROOFS
    {
        let (output, elapsed) = run_proof(proof, None);
        let log = String::from_utf8_lossy(&output.stdout);
        println!("{proof}: {elapsed:?}");
        assert!(
            output.status.success() && log.contains("VERIFICATION:- SUCCESSFUL"),
            "{proof} did not verify:\n{log}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            satisfied_covers(&log),
            Some(covers),
            "{proof} must satisfy exactly its {covers} pinned covers:\n{log}"
        );
        assert_eq!(
            unreachable_named_checks(&log),
            unreachable,
            "{proof} must leave exactly {unreachable} named checks unreachable:\n{log}"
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
