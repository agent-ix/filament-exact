// SPDX-License-Identifier: AGPL-3.0-or-later
//! Kani proofs that a power is published only after its result retention
//! committed, independent of the power arithmetic.
//!
//! `retain_result` is the final grant of `evaluate_integer_pow_v2` after its
//! unretained core; the proofs hand it a fixed value and vary only the
//! accounting state around it. Results are held in `ManuallyDrop` for the
//! reason given in `accounting::v2::proofs`.
use core::mem::ManuallyDrop;

use super::*;
use crate::accounting::ScalarLimits;
use crate::accounting_v2::{EventLocus, SelectedAccount};
use crate::cancel::{Cancel, CancelCause};

/// Names the failing check: Kani drops a formatted `assert!` message, but
/// `kani::assert` reports its literal, so a mutant failure identifies the check.
macro_rules! named {
    ($condition:expr, $name:literal $(,)?) => {
        kani::assert($condition, $name)
    };
}

/// The slot of the retention event: S is spent, R is next.
const RETENTION_SLOT: u64 = 1;

fn descriptor(kind: EventKind, ordinal: u64) -> EventDescriptor {
    EventDescriptor {
        kind,
        stream_ordinal: ordinal,
        phase_block: None,
        locus: EventLocus::RoutePosition {
            route: 0,
            ordinal: 0,
        },
    }
}

fn is_retention_slot(pending: &EventDescriptor) -> bool {
    pending.kind == EventKind::ResultRetention
        && pending.stream_ordinal == RETENTION_SLOT
        && pending.phase_block.is_none()
}

/// An account whose pending event is the retention, with `results` as the R
/// bound and every other bound open.
fn account_at_retention(results: u64) -> SelectedAccount {
    let limits = ScalarLimits {
        integer_bits: u64::MAX,
        decimal_digits: u64::MAX,
        scale_expansion: u64::MAX,
        text_input_bytes: u64::MAX,
        text_scalars: u64::MAX,
        normalized_scalars: u64::MAX,
        unit_edges: u64::MAX,
        value_occurrences: u64::MAX,
        work_units: u64::MAX,
        result_units: results,
        projection_bytes: u64::MAX,
    };
    let Ok(account) = SelectedAccount::new(
        limits,
        descriptor(EventKind::ResultRetention, RETENTION_SLOT),
    ) else {
        unreachable!("a ResultRetention descriptor has no phase block");
    };
    account
}

fn results_paid(cursor: &Cursor<'_>) -> Option<u64> {
    cursor.snapshot().consumed(LimitKind::ResultUnits)
}

fn retain(
    cursor: &mut Cursor<'_>,
    mut before_request: impl FnMut(),
) -> ManuallyDrop<Result<Integer, IntegerPowV2Error>> {
    ManuallyDrop::new(retain_result(
        cursor,
        &mut |ordinal| {
            before_request();
            descriptor(EventKind::Span, ordinal)
        },
        Integer::one(),
    ))
}

/// With R available the value comes back, and only after the retention is
/// paid and the pending slot moved past it.
#[kani::proof]
#[kani::unwind(13)]
fn v2_retention_committed_publishes_the_value() {
    let mut account = account_at_retention(u64::MAX);
    let mut cursor = account.cursor();
    let outcome = retain(&mut cursor, || {});
    named!(
        matches!(&*outcome, Ok(value) if *value == Integer::one()),
        "a committed retention returns the value"
    );
    named!(
        results_paid(&cursor) == Some(1),
        "a returned value has its retention paid"
    );
    named!(
        cursor.pending().stream_ordinal == RETENTION_SLOT + 1,
        "a committed retention advances the pending slot"
    );
}

/// A cancellation observed just before the retention request interrupts it:
/// no value, R unpaid, and the retention slot is the one reported pending.
#[kani::proof]
#[kani::unwind(13)]
fn v2_retention_cancelled_publishes_nothing() {
    let cause = CancelCause::Deadline;
    let cancel = Cancel::new();
    let mut account = account_at_retention(u64::MAX).with_cancel(cancel.clone());
    let mut cursor = account.cursor();
    let outcome = retain(&mut cursor, || cancel.cancel(cause));
    named!(
        matches!(
            &*outcome,
            Err(IntegerPowV2Error::Preflight(PreflightStop::Cancelled(status)))
                if status.cause == cause
        ),
        "a cancellation before retention returns no value"
    );
    named!(
        results_paid(&cursor) == Some(0),
        "an interrupted retention is not paid"
    );
    named!(
        cursor
            .observe_cancellation()
            .is_some_and(|record| is_retention_slot(record.pending)),
        "the interrupted retention slot is reported pending"
    );
}

/// What an evaluator's route gate sees between its preflight and its commit:
/// the value reaches the caller only through `commit(..)?`, as here.
fn publish_after_commit(
    cursor: &mut Cursor<'_>,
    token: PreflightToken,
) -> ManuallyDrop<Result<Integer, IntegerPowV2Error>> {
    ManuallyDrop::new(commit(cursor, token).map(|()| Integer::one()))
}

fn retention_token(cursor: &mut Cursor<'_>) -> PreflightToken {
    let retention = (EventKind::ResultRetention, None);
    let Ok(token) = preflight(
        cursor,
        retention,
        0,
        1,
        Vec::new(),
        descriptor(EventKind::Span, 2),
    ) else {
        unreachable!("an open account preflights its retention");
    };
    token
}

/// A cancellation observed after the retention was preflighted and before it
/// committed interrupts it: no value, R unpaid, the retention slot still the
/// pending one.
#[kani::proof]
#[kani::unwind(13)]
fn v2_retention_cancelled_before_commit_publishes_nothing() {
    let cancel = Cancel::new();
    let mut account = account_at_retention(u64::MAX).with_cancel(cancel.clone());
    let mut cursor = account.cursor();
    let token = retention_token(&mut cursor);
    cancel.cancel(CancelCause::Requested);
    let published = publish_after_commit(&mut cursor, token);
    named!(
        published.is_err(),
        "a commit that did not grant publishes no value"
    );
    named!(
        matches!(
            &*published,
            Err(IntegerPowV2Error::Admission(AdmissionResult::Cancelled(_)))
        ),
        "the interrupted commit reports the cancellation"
    );
    named!(
        results_paid(&cursor) == Some(0),
        "an interrupted retention is not paid"
    );
    named!(
        is_retention_slot(cursor.pending()),
        "the interrupted retention slot is still pending"
    );
}

/// A token prepared by another account never retains: no value, nothing paid
/// in either account.
#[kani::proof]
#[kani::unwind(13)]
fn v2_retention_foreign_token_publishes_nothing() {
    let mut origin = account_at_retention(u64::MAX);
    let mut other = account_at_retention(u64::MAX);
    let mut origin_cursor = origin.cursor();
    let token = retention_token(&mut origin_cursor);
    let mut other_cursor = other.cursor();
    let published = publish_after_commit(&mut other_cursor, token);
    named!(
        published.is_err(),
        "a commit that did not grant publishes no value"
    );
    named!(
        matches!(
            &*published,
            Err(IntegerPowV2Error::Admission(AdmissionResult::Invalid(_)))
        ),
        "the foreign token is invalid"
    );
    named!(
        results_paid(&other_cursor) == Some(0) && results_paid(&origin_cursor) == Some(0),
        "a foreign token pays nothing"
    );
    named!(
        is_retention_slot(other_cursor.pending()),
        "a foreign token keeps the retention slot pending"
    );
}
