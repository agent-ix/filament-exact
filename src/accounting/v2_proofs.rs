// SPDX-License-Identifier: AGPL-3.0-or-later
//! Kani proofs of the v2 admission wrapper, independent of any value arithmetic.
//!
//! This module is a child of `accounting::v2`, so a harness can start from any
//! reachable paid prefix. Every harness drives the public `SelectedAccount` and
//! `Cursor` interface and compares it with a model written in different terms:
//! cumulative sums in `u128`, one unavailable flag per counter, and the first
//! flag in `ScalarLimits` field order. See `docs/accounting-kani-gate.md`.
//!
//! Results of the code under proof are held in `ManuallyDrop`: dropping an
//! `EventDescriptor` makes CBMC unwind the drop glue of the `Checked` locus
//! (`NodeKey`, an `Arc` of a recursive `NodeData`), which no harness reaches.
use alloc::vec;
use alloc::vec::Vec;
use core::mem::{size_of, ManuallyDrop};

use super::{
    AdmissionResult, Counter, Cursor, EventDescriptor, EventKind, EventLocus, GrantRecord,
    GrantRequest, InvalidRequest, PaidSnapshot, PreflightOutcome, PreflightStop, PreflightToken,
    SelectedAccount, SizeIncrement,
};
use crate::accounting::{LimitKind, ScalarLimits};
use crate::cancel::{Cancel, CancelCause};

/// Names the failing check: Kani drops a formatted `assert!` message, but
/// `kani::assert` reports its literal, so a mutant failure identifies the check.
macro_rules! named {
    ($condition:expr, $name:literal $(,)?) => {
        kani::assert($condition, $name)
    };
}

/// Counters in `ScalarLimits` field order: eight S high-water maxima, then W, R, P.
const COUNTERS: usize = 11;
const SIZE_COUNTERS: usize = 8;
const WORK: usize = 8;
const RESULTS: usize = 9;
const PROJECTION: usize = 10;

type Counters = [u64; COUNTERS];

/// One preflight and commit: a preflight stop is `Err`.
type Verdict = ManuallyDrop<Result<AdmissionResult, PreflightStop>>;

fn limits(values: Counters) -> ScalarLimits {
    ScalarLimits {
        integer_bits: values[0],
        decimal_digits: values[1],
        scale_expansion: values[2],
        text_input_bytes: values[3],
        text_scalars: values[4],
        normalized_scalars: values[5],
        unit_edges: values[6],
        value_occurrences: values[7],
        work_units: values[8],
        result_units: values[9],
        projection_bytes: values[10],
    }
}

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

/// Whether `pending` is exactly the descriptor `descriptor(kind, ordinal)` builds,
/// compared field by field so no `Location` comparison is unwound.
fn names(pending: &EventDescriptor, kind: EventKind, ordinal: u64) -> bool {
    pending.kind == kind
        && pending.stream_ordinal == ordinal
        && pending.phase_block.is_none()
        && matches!(
            pending.locus,
            EventLocus::RoutePosition {
                route: 0,
                ordinal: 0
            }
        )
}

/// An account whose pending slot is `first`, a `FunctionCall` descriptor so that a
/// grant (which installs a `Span` descriptor) is told from an untouched slot.
fn account(values: Counters, first: u64) -> SelectedAccount {
    let Ok(account) =
        SelectedAccount::new(limits(values), descriptor(EventKind::FunctionCall, first))
    else {
        unreachable!("a FunctionCall descriptor has no phase block");
    };
    account
}

/// An account that has already paid `paid`, as if by earlier grants. A paid
/// counter never exceeds its limit.
fn account_paid(values: Counters, paid: Counters, first: u64) -> SelectedAccount {
    for counter in 0..COUNTERS {
        kani::assume(paid[counter] <= values[counter]);
    }
    let mut account = account(values, first);
    account.admission.paid = paid;
    account
}

/// The request for the pending slot `ordinal`; the next pending slot follows it.
fn request(ordinal: u64, work: u64, results: u64, projection: u64) -> GrantRequest {
    GrantRequest {
        event: descriptor(EventKind::Span, ordinal),
        next_pending: descriptor(EventKind::Span, ordinal + 1),
        work,
        results,
        projection,
        sizes: Vec::new(),
    }
}

fn paid_of(snapshot: &PaidSnapshot) -> Counters {
    let mut counters = [0; COUNTERS];
    for kind in LimitKind::ALL {
        counters[kind.index()] = snapshot.consumed(kind).unwrap_or(u64::MAX);
    }
    counters
}

fn paid(cursor: &Cursor<'_>) -> Counters {
    paid_of(&cursor.snapshot())
}

/// Element-wise equality, so no byte-wise array comparison is unrolled.
fn same(left: &Counters, right: &Counters) -> bool {
    (0..COUNTERS).all(|index| left[index] == right[index])
}

/// Prepare a token for `request`, or hand back the preflight stop.
///
/// A symbolic size denial makes `preflight` return one of two values from the
/// same slot, and CBMC then reads the token's descriptors and `Arc` from the
/// merged bytes, unwinding the `Checked` drop glue on paths it cannot rule out.
/// On `Ready`, the fields preflight copies verbatim from its inputs are written
/// back from those inputs, which are equal on that branch; the computed
/// staging (`staged_sizes`) is kept as preflight made it.
fn prepare(
    cursor: &mut Cursor<'_>,
    request: GrantRequest,
) -> Result<PreflightToken, ManuallyDrop<PreflightStop>> {
    let event = request.event.clone();
    let next_pending = request.next_pending.clone();
    match ManuallyDrop::into_inner(ManuallyDrop::new(cursor.preflight(request))) {
        PreflightOutcome::Ready(mut token) => {
            core::mem::forget(core::mem::replace(&mut token.request.event, event));
            core::mem::forget(core::mem::replace(
                &mut token.request.next_pending,
                next_pending,
            ));
            core::mem::forget(core::mem::replace(
                &mut token.origin,
                cursor.admission.identity.clone(),
            ));
            token.paid_before = cursor.admission.paid;
            Ok(token)
        }
        PreflightOutcome::Stopped(stop) => Err(ManuallyDrop::new(stop)),
    }
}

fn commit(cursor: &mut Cursor<'_>, token: PreflightToken) -> ManuallyDrop<AdmissionResult> {
    ManuallyDrop::new(cursor.commit(token))
}

fn attempt(cursor: &mut Cursor<'_>, request: GrantRequest) -> Verdict {
    ManuallyDrop::new(match prepare(cursor, request) {
        Ok(token) => Ok(ManuallyDrop::into_inner(commit(cursor, token))),
        Err(stop) => Err(ManuallyDrop::into_inner(stop)),
    })
}

fn granted(verdict: &Verdict) -> bool {
    matches!(&**verdict, Ok(AdmissionResult::Granted(_)))
}

/// What the model says a request does to a state.
enum Expected {
    Grant(Counters),
    Deny {
        counter: usize,
        consumed: u64,
        next: u64,
    },
}

/// A counter is unavailable when its new value would exceed its limit. The
/// cumulative sums are taken in `u128`, where nothing wraps; a sum above
/// `u64::MAX` is above every `u64` limit. The first unavailable counter in
/// field order is the denial.
fn model(
    limit: Counters,
    before: Counters,
    sizes: &[(usize, u64)],
    cumulative: [u64; 3],
) -> Expected {
    let mut amount = [0_u64; COUNTERS];
    for &(counter, requested) in sizes {
        amount[counter] = amount[counter].max(requested);
    }
    amount[WORK..].copy_from_slice(&cumulative);
    let mut after = before;
    let mut first = None;
    for counter in 0..COUNTERS {
        let wanted = if counter < SIZE_COUNTERS {
            u128::from(before[counter].max(amount[counter]))
        } else {
            u128::from(before[counter]) + u128::from(amount[counter])
        };
        if wanted > u128::from(limit[counter]) {
            first = first.or(Some(counter));
        } else {
            after[counter] = u64::try_from(wanted).unwrap_or(u64::MAX);
        }
    }
    match first {
        Some(counter) => Expected::Deny {
            counter,
            consumed: before[counter],
            next: amount[counter],
        },
        None => Expected::Grant(after),
    }
}

fn counter_name(index: usize) -> Counter {
    match index {
        WORK => Counter::Work,
        RESULTS => Counter::Results,
        PROJECTION => Counter::Projection,
        size => Counter::Size(LimitKind::ALL[size]),
    }
}

/// Run one request at the pending slot and require exactly the model's
/// verdict: a grant lands every counter and advances the pending slot, a denial
/// names the first unavailable counter and leaves the paid prefix and the
/// pending slot untouched. Returns the counters afterwards.
fn check_against_model(
    cursor: &mut Cursor<'_>,
    limit: Counters,
    sizes: &[(usize, u64)],
    cumulative: [u64; 3],
) -> Counters {
    let before = paid(cursor);
    let ordinal = cursor.pending().stream_ordinal;
    let mut request = request(ordinal, cumulative[0], cumulative[1], cumulative[2]);
    request.sizes = sizes
        .iter()
        .map(|&(counter, amount)| SizeIncrement {
            kind: LimitKind::ALL[counter],
            amount,
        })
        .collect();
    let expected = model(limit, before, sizes, cumulative);
    let verdict = attempt(cursor, request);
    match expected {
        Expected::Grant(after) => {
            named!(granted(&verdict), "an available request is granted");
            named!(
                same(&paid(cursor), &after),
                "a grant lands exactly the model counters"
            );
            named!(
                names(cursor.pending(), EventKind::Span, ordinal + 1),
                "a grant installs the request's next pending descriptor"
            );
            after
        }
        Expected::Deny {
            counter,
            consumed,
            next,
        } => {
            let denied = match &*verdict {
                Ok(AdmissionResult::Denied(record)) | Err(PreflightStop::Denied(record)) => {
                    Some(record)
                }
                _ => None,
            };
            named!(denied.is_some(), "an unavailable request is denied");
            if let Some(record) = denied {
                named!(
                    record.denied.counter == counter_name(counter),
                    "the denial names the first unavailable counter"
                );
                named!(
                    record.denied.limit == limit[counter],
                    "the denial carries the bound"
                );
                named!(
                    record.denied.consumed == consumed,
                    "the denial carries the paid amount"
                );
                named!(
                    record.denied.next == next,
                    "the denial carries the requested amount"
                );
                named!(
                    record.event.stream_ordinal == ordinal,
                    "the denial names the reached slot"
                );
                named!(
                    same(&paid_of(&record.paid), &before),
                    "the denial record carries the paid prefix"
                );
            }
            named!(same(&paid(cursor), &before), "a denial commits nothing");
            named!(
                names(cursor.pending(), EventKind::FunctionCall, ordinal),
                "a denial keeps the pending descriptor and slot"
            );
            before
        }
    }
}

/// W, R and P are cumulative: a sum above `u64::MAX` is denied, never wrapped,
/// and the counters keep their paid value. One symbolic grant from any paid
/// prefix with every bound at `u64::MAX`, so only the sum can deny.
#[kani::proof]
#[kani::unwind(13)]
fn v2_cumulative_sum_overflow_is_denied_without_wrap() {
    let limit = [u64::MAX; COUNTERS];
    let before: Counters = kani::any();
    let amount: [u64; 3] = kani::any();
    let ordinal: u64 = 5;
    let mut account = account_paid(limit, before, ordinal);
    let mut cursor = account.cursor();
    let overflow = (0..3).any(|i| before[WORK + i].checked_add(amount[i]).is_none());
    let after = check_against_model(&mut cursor, limit, &[], amount);
    kani::cover!(overflow, "a grant overflows a cumulative counter");
    kani::cover!(
        !overflow && after[WORK] > before[WORK],
        "a grant accumulates without overflow"
    );
    if overflow {
        named!(
            (WORK..COUNTERS).all(|i| after[i] == before[i]),
            "an overflowing grant leaves W, R and P at their paid value"
        );
    }
}

/// W, R and P bounds and amounts are symbolic and paid is zero: the denial is
/// the first of W, R, P in field order, with exact bounds and amounts, and
/// nothing commits.
#[kani::proof]
#[kani::unwind(13)]
fn v2_cumulative_denial_reports_first_of_work_results_projection() {
    let mut limit = [u64::MAX; COUNTERS];
    for counter in [WORK, RESULTS, PROJECTION] {
        limit[counter] = kani::any();
    }
    let cumulative: [u64; 3] = kani::any();
    let mut account = account_paid(limit, [0; COUNTERS], 0);
    let mut cursor = account.cursor();
    check_against_model(&mut cursor, limit, &[], cumulative);
    kani::cover!(
        cumulative[0] > limit[WORK] && cumulative[1] > limit[RESULTS],
        "W and R are unavailable together"
    );
    kani::cover!(
        cumulative[1] > limit[RESULTS] && cumulative[2] > limit[PROJECTION],
        "R and P are unavailable together"
    );
    kani::cover!(
        cumulative[0] > limit[WORK]
            && cumulative[1] > limit[RESULTS]
            && cumulative[2] > limit[PROJECTION],
        "W, R and P are unavailable together"
    );
}

/// Every pattern of unavailable counters among two S counters (fields 0 and 7)
/// and W: the denial is the earliest unavailable field and nothing
/// commits. A symbolic S comparison makes `preflight` return one of two
/// values from one slot, which CBMC cannot then commit without unwinding drop
/// glue it cannot rule out, so the S side is enumerated with concrete bounds
/// instead of symbolic ones.
#[kani::proof]
#[kani::unwind(13)]
fn v2_simultaneous_denial_reports_first_counter_in_field_order() {
    const FIELDS: [usize; 3] = [0, 7, WORK];
    for pattern in 0_u32..8 {
        let mut limit = [u64::MAX; COUNTERS];
        let mut sizes = Vec::new();
        let mut cumulative = [0; 3];
        for (bit, &field) in FIELDS.iter().enumerate() {
            if field < SIZE_COUNTERS {
                sizes.push((field, 1));
            } else {
                cumulative[field - WORK] = 1;
            }
            if pattern >> bit & 1 == 1 {
                limit[field] = 0;
            }
        }
        let mut account = account_paid(limit, [0; COUNTERS], 0);
        let mut cursor = account.cursor();
        check_against_model(&mut cursor, limit, &sizes, cumulative);
    }
}

/// The last representable slot cannot start a grant: the grant before it
/// installs it, and a request at it is invalid and changes nothing.
#[kani::proof]
#[kani::unwind(13)]
fn v2_ordinal_overflow_is_invalid_and_changes_nothing() {
    let work: u64 = kani::any();
    let mut account = account([u64::MAX; COUNTERS], u64::MAX - 1);
    let mut cursor = account.cursor();
    named!(
        granted(&attempt(&mut cursor, request(u64::MAX - 1, 0, 0, 0))),
        "the slot before the last is granted"
    );
    let before = paid(&cursor);
    let outcome = ManuallyDrop::new(cursor.preflight(GrantRequest {
        event: descriptor(EventKind::Span, u64::MAX),
        next_pending: descriptor(EventKind::Span, kani::any()),
        work,
        results: 0,
        projection: 0,
        sizes: Vec::new(),
    }));
    named!(
        matches!(
            &*outcome,
            PreflightOutcome::Stopped(PreflightStop::Invalid(InvalidRequest::OrdinalOverflow))
        ),
        "the last ordinal cannot start a grant"
    );
    named!(
        same(&paid(&cursor), &before),
        "an invalid ordinal changes no counter"
    );
    named!(
        cursor.pending().stream_ordinal == u64::MAX,
        "an invalid ordinal keeps the pending slot"
    );
}

/// A denied slice keeps the paid prefix and its slot: the denial record
/// carries the pre-grant snapshot, the pending descriptor stays the one the
/// last grant fixed (not the denied request's own next descriptor), and the
/// denied slot is the one named.
#[kani::proof]
#[kani::unwind(13)]
fn v2_denied_slice_keeps_paid_prefix_and_slot() {
    let mut limit = [u64::MAX; COUNTERS];
    limit[WORK] = kani::any();
    let mut before = [0; COUNTERS];
    before[WORK] = kani::any();
    let ordinal: u64 = 5;
    let amount: [u64; 3] = kani::any();
    let mut account = account_paid(limit, before, ordinal);
    let mut cursor = account.cursor();
    kani::assume(matches!(
        model(limit, before, &[], amount),
        Expected::Deny { .. }
    ));
    let verdict = attempt(
        &mut cursor,
        request(ordinal, amount[0], amount[1], amount[2]),
    );
    let Ok(AdmissionResult::Denied(record)) = &*verdict else {
        kani::assert(false, "a denied slice is denied at commit");
        return;
    };
    named!(
        same(&paid_of(&record.paid), &before),
        "the denial carries the paid prefix before the slice"
    );
    named!(
        same(&paid(&cursor), &before),
        "the denied slice is not paid"
    );
    named!(
        record.event.stream_ordinal == ordinal,
        "the denial names the denied slot"
    );
    named!(
        names(cursor.pending(), EventKind::FunctionCall, ordinal),
        "the pending descriptor is still the one the last grant fixed"
    );
    kani::cover!(
        before[WORK] != 0 && amount[0] != 0,
        "a slice is denied on a paid prefix"
    );
}

/// Cancellation after `k` grants names slot `k + 1`, never slot `k`, with the
/// paid prefix of exactly those grants; a token prepared before the
/// cancellation commits nothing.
#[kani::proof]
#[kani::unwind(13)]
fn v2_cancellation_names_next_slot_with_paid_prefix() {
    let ordinal: u64 = 5;
    let work: [u64; 2] = [3, 4];
    let cause = CancelCause::Requested;
    let cancel = Cancel::new();
    let mut account = account([u64::MAX; COUNTERS], ordinal).with_cancel(cancel.clone());
    let mut cursor = account.cursor();
    named!(
        cursor.observe_cancellation().is_none(),
        "a live handle observes no cancellation"
    );
    for (step, amount) in work.into_iter().enumerate() {
        let verdict = attempt(&mut cursor, request(ordinal + step as u64, amount, 0, 0));
        named!(granted(&verdict), "a grant under a live handle is granted");
    }
    let prefix = paid(&cursor);
    let pending_slot = ordinal + 2;
    let Ok(token) = prepare(&mut cursor, request(pending_slot, 1, 0, 0)) else {
        kani::assert(false, "a live handle preflights");
        return;
    };
    cancel.cancel(cause);

    {
        let Some(record) = cursor.observe_cancellation() else {
            kani::assert(false, "a cancelled handle is observed");
            return;
        };
        named!(
            record.pending.stream_ordinal == pending_slot,
            "cancellation after k grants names slot k + 1"
        );
        named!(
            record.pending.stream_ordinal != pending_slot - 1,
            "cancellation never names the last granted slot"
        );
        named!(
            same(&paid_of(&record.paid), &prefix),
            "cancellation reports the paid prefix"
        );
        named!(record.cause == cause, "cancellation reports its cause");
    }
    named!(
        cursor
            .observe_cancellation()
            .map(|record| record.pending.stream_ordinal)
            == Some(pending_slot),
        "a repeated observation names the same slot"
    );
    let verdict = commit(&mut cursor, token);
    named!(
        matches!(&*verdict, AdmissionResult::Cancelled(status)
            if same(&paid_of(&status.paid), &prefix) && status.cause == cause),
        "a token prepared before cancellation does not commit"
    );
    named!(
        same(&paid(&cursor), &prefix),
        "a cancelled commit pays nothing"
    );
    named!(
        cursor.pending().stream_ordinal == pending_slot,
        "a cancelled commit keeps the pending slot"
    );
    let stopped = prepare(&mut cursor, request(pending_slot, 1, 0, 0));
    named!(
        matches!(&stopped, Err(stop) if matches!(&**stop, PreflightStop::Cancelled(status)
            if same(&paid_of(&status.paid), &prefix))),
        "a cancelled handle stops the next preflight with the paid prefix"
    );
}

/// The stored paid state is one fixed-size array and the pending descriptor is
/// replaced, never appended to: splitting a grant into two leaves the same
/// counters, and after `n` grants the pending descriptor is exactly the last
/// one supplied. The grant record carries no collection.
#[kani::proof]
#[kani::unwind(13)]
fn v2_state_is_fixed_size_and_independent_of_grant_count() {
    named!(
        size_of::<PaidSnapshot>() == COUNTERS * size_of::<u64>(),
        "the paid snapshot is exactly eleven u64 counters"
    );
    named!(
        size_of::<GrantRecord>() == size_of::<&'static str>() + size_of::<PaidSnapshot>(),
        "a grant record is the policy label and the snapshot"
    );
    let ordinal: u64 = 5;
    let first: [u64; 3] = kani::any();
    let second: [u64; 3] = kani::any();
    let sizes: [u64; 2] = kani::any();
    for i in 0..3 {
        kani::assume(first[i] < 1 << 62 && second[i] < 1 << 62);
    }
    let mut split_account = account([u64::MAX; COUNTERS], ordinal);
    let mut whole_account = account([u64::MAX; COUNTERS], ordinal);
    let mut split = split_account.cursor();
    let mut whole = whole_account.cursor();
    for (step, (cumulative, size)) in [(first, sizes[0]), (second, sizes[1])]
        .into_iter()
        .enumerate()
    {
        let mut request = request(
            ordinal + step as u64,
            cumulative[0],
            cumulative[1],
            cumulative[2],
        );
        request.sizes = vec![SizeIncrement {
            kind: LimitKind::IntegerBits,
            amount: size,
        }];
        named!(
            granted(&attempt(&mut split, request)),
            "each split grant is granted"
        );
    }
    let mut combined = request(
        ordinal,
        first[0] + second[0],
        first[1] + second[1],
        first[2] + second[2],
    );
    combined.sizes = vec![SizeIncrement {
        kind: LimitKind::IntegerBits,
        amount: sizes[0].max(sizes[1]),
    }];
    named!(
        granted(&attempt(&mut whole, combined)),
        "the combined grant is granted"
    );
    named!(
        same(&paid(&split), &paid(&whole)),
        "two grants leave the counters of one grant of their sum and maximum"
    );
    named!(
        names(split.pending(), EventKind::Span, ordinal + 2),
        "the pending descriptor is the last one supplied, not an accumulation"
    );
    named!(
        names(whole.pending(), EventKind::Span, ordinal + 1),
        "one grant leaves one pending descriptor, as two grants do"
    );
    kani::cover!(
        first[0] != 0 && second[0] != 0 && sizes[0] != sizes[1],
        "both grants carry work and different sizes"
    );
}

/// A token commits only in the account and at the slot it was prepared for,
/// and only once.
#[kani::proof]
#[kani::unwind(13)]
fn v2_token_commits_only_in_its_account_and_slot() {
    let amount: u64 = kani::any();
    kani::assume(amount < 1 << 32);
    let mut origin = account([u64::MAX; COUNTERS], 0);
    let mut other = account([u64::MAX; COUNTERS], 0);

    // A token prepared by one account never commits in another.
    let mut origin_cursor = origin.cursor();
    let Ok(foreign) = prepare(&mut origin_cursor, request(0, amount, 0, 0)) else {
        kani::assert(false, "a fresh account preflights");
        return;
    };
    let mut other_cursor = other.cursor();
    let verdict = commit(&mut other_cursor, foreign);
    named!(
        matches!(
            &*verdict,
            AdmissionResult::Invalid(InvalidRequest::AccountMismatch)
        ),
        "a token never commits in another account"
    );
    named!(
        same(&paid(&other_cursor), &[0; COUNTERS]) && other_cursor.pending().stream_ordinal == 0,
        "a foreign token changes nothing"
    );

    // A token whose slot was granted since never commits again.
    let (Ok(stale), Ok(current)) = (
        prepare(&mut origin_cursor, request(0, amount, 0, 0)),
        prepare(&mut origin_cursor, request(0, 1, 0, 0)),
    ) else {
        kani::assert(false, "a fresh account preflights twice");
        return;
    };
    named!(
        matches!(
            &*commit(&mut origin_cursor, current),
            AdmissionResult::Granted(_)
        ),
        "the current token commits"
    );
    let granted_counters = paid(&origin_cursor);
    let replay = commit(&mut origin_cursor, stale);
    named!(
        matches!(&*replay, AdmissionResult::Invalid(_)),
        "a token for a granted slot never commits"
    );
    named!(
        same(&paid(&origin_cursor), &granted_counters),
        "a stale token pays nothing"
    );
    named!(
        origin_cursor.pending().stream_ordinal == 1,
        "a stale token keeps the pending slot"
    );
    kani::cover!(amount != 0, "a non-zero amount is granted and replayed");
}

/// S counters are high-water maxima: a request raises the paid value to the
/// larger of the paid value and the requested amounts, never lowers it, and
/// never adds. Every bound is `u64::MAX`, so the maximum is always available.
#[kani::proof]
#[kani::unwind(13)]
fn v2_size_high_water_is_a_maximum() {
    let limit = [u64::MAX; COUNTERS];
    let before: Counters = kani::any();
    // Two requests on one counter (the larger wins) and one on another.
    let sizes = [
        (1, kani::any::<u64>()),
        (1, kani::any::<u64>()),
        (5, kani::any::<u64>()),
    ];
    let mut account = account_paid(limit, before, 0);
    let mut cursor = account.cursor();
    let after = check_against_model(&mut cursor, limit, &sizes, [0; 3]);
    named!(
        (0..SIZE_COUNTERS).all(|counter| after[counter] >= before[counter]),
        "a size request never lowers a high-water counter"
    );
    named!(
        (WORK..COUNTERS).all(|counter| after[counter] == before[counter]),
        "a size request does not move W, R or P"
    );
    kani::cover!(
        sizes[0].1 < before[sizes[0].0],
        "a request below the high-water mark leaves it"
    );
    kani::cover!(
        sizes[0].1 > before[sizes[0].0],
        "a request above the high-water mark raises it"
    );
}

/// The token `preflight` builds is committable as it stands: this harness
/// commits it without the rewrite `prepare` applies, from any non-zero paid
/// prefix, so `preflight`'s copy of the account identity and of the paid prefix
/// is proved, not assumed. There are no size requests, so `preflight` returns
/// one value.
#[kani::proof]
#[kani::unwind(13)]
fn v2_untouched_token_commits_from_a_paid_prefix() {
    let limit = [u64::MAX; COUNTERS];
    let before: Counters = kani::any();
    let amount: [u64; 3] = kani::any();
    kani::assume((0..3).all(|i| before[WORK + i].checked_add(amount[i]).is_some()));
    let ordinal: u64 = 5;
    let mut account = account_paid(limit, before, ordinal);
    kani::cover!(
        before.iter().any(|paid| *paid != 0),
        "the paid prefix is not zero"
    );
    kani::cover!(
        before[WORK] != 0 && amount[0] != 0,
        "W accumulates on a paid prefix"
    );
    let mut cursor = account.cursor();
    let outcome =
        ManuallyDrop::new(cursor.preflight(request(ordinal, amount[0], amount[1], amount[2])));
    let PreflightOutcome::Ready(token) = ManuallyDrop::into_inner(outcome) else {
        kani::assert(false, "a request without sizes is prepared");
        return;
    };
    let result = commit(&mut cursor, token);
    named!(
        matches!(&*result, AdmissionResult::Granted(_)),
        "an untouched token commits from a paid prefix"
    );
    let mut after = before;
    for i in 0..3 {
        after[WORK + i] = before[WORK + i] + amount[i];
    }
    named!(
        same(&paid(&cursor), &after),
        "an untouched token lands exactly the model counters"
    );
    named!(
        names(cursor.pending(), EventKind::Span, ordinal + 1),
        "an untouched token installs the request's next pending descriptor"
    );
}
