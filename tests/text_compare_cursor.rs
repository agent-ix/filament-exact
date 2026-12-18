// SPDX-License-Identifier: AGPL-3.0-or-later
//! Cursor entry point of text comparison under the one accounting: semantic
//! sizes, the ordinary and bulk boundary, hand-pinned work, result retention,
//! native funding and cancellation.
//!
//! The reference envelope of a comparison is `min(left, right) + 1` primitive
//! updates in the profile's unit (one per compared position plus the deciding
//! or terminating one). It is ordinary up to 256 updates and then costs one
//! work grant per started block of 256: 255 shared units are 256 updates and
//! free, 256 are 257 updates and two grants, 511 are 512 updates and two
//! grants, 512 are 513 updates and three grants.

use core::cmp::Ordering;
use core::convert::Infallible;
use std::cell::RefCell;

use filament_exact::accounting_v2::{
    AdmissionResult, BulkPhase, Counter, EventDescriptor, EventKind, EventLocus, InvalidRequest,
    PreflightStop, SelectedAccount,
};
use filament_exact::{
    compare_text_v2, compare_text_v2_schedule, compare_text_v2_with_funding,
    text_from_str_with_funding, Cancel, ComparisonOperator, IllTyped, IllTypedCause, LimitKind,
    Outcome, ScalarLimits, Text, TextCompareV2Error, TextProfile, TextType, V2Funded,
    ValueFundingRequest,
};
use ix_trace_rs::trace;

const OPERATORS: [ComparisonOperator; 6] = [
    ComparisonOperator::Equal,
    ComparisonOperator::NotEqual,
    ComparisonOperator::Less,
    ComparisonOperator::LessOrEqual,
    ComparisonOperator::Greater,
    ComparisonOperator::GreaterOrEqual,
];

fn limits() -> ScalarLimits {
    ScalarLimits {
        integer_bits: u64::MAX,
        decimal_digits: u64::MAX,
        scale_expansion: u64::MAX,
        text_input_bytes: u64::MAX,
        text_scalars: u64::MAX,
        normalized_scalars: u64::MAX,
        unit_edges: u64::MAX,
        value_occurrences: u64::MAX,
        work_units: u64::MAX,
        result_units: u64::MAX,
        projection_bytes: u64::MAX,
    }
}

fn event(kind: EventKind, ordinal: u64, block: Option<u64>) -> EventDescriptor {
    EventDescriptor {
        kind,
        stream_ordinal: ordinal,
        phase_block: block,
        locus: EventLocus::RoutePosition {
            route: 5,
            ordinal: 0,
        },
    }
}

fn after(ordinal: u64) -> EventDescriptor {
    event(EventKind::Span, ordinal, None)
}

fn text(value: &str, profile: TextProfile) -> Text {
    let text_type = TextType::new(0, 100_000, profile).expect("bounds");
    text_from_str_with_funding(value, &text_type, &mut |_| Ok::<(), Infallible>(()))
        .expect("the funded constructor accepts every request")
        .completed()
        .expect("admitted text")
}

fn repeated(unit: &str, count: usize) -> String {
    unit.repeat(count)
}

fn start_of(left: &Text, right: &Text) -> EventDescriptor {
    let (kind, block) = compare_text_v2_schedule(left, right)
        .expect("schedule")
        .first_event();
    event(kind, 0, block)
}

struct Run {
    result: Result<Outcome<bool>, V2Funded<&'static str, TextCompareV2Error>>,
    work: u64,
    results: u64,
    pending: EventDescriptor,
    requests: Vec<u64>,
}

fn run_with(
    operator: ComparisonOperator,
    left: &Text,
    right: &Text,
    limits: ScalarLimits,
    mut refuse_request: impl FnMut(usize) -> bool,
    cancel: Option<Cancel>,
    cancel_on_request: Option<usize>,
) -> Run {
    let mut account = SelectedAccount::new(limits, start_of(left, right)).expect("account");
    if let Some(cancel) = &cancel {
        account = account.with_cancel(cancel.clone());
    }
    let mut cursor = account.cursor();
    let requests = RefCell::new(Vec::new());
    let grants = compare_text_v2_schedule(left, right)
        .expect("schedule")
        .grants();
    let result = compare_text_v2_with_funding(
        operator,
        left,
        right,
        &mut cursor,
        after(grants),
        &mut |request: ValueFundingRequest| {
            let ValueFundingRequest::Work { units } = request else {
                panic!("a text comparison requests only work");
            };
            let index = requests.borrow().len();
            requests.borrow_mut().push(units);
            if cancel_on_request == Some(index) {
                cancel
                    .as_ref()
                    .expect("cancel handle")
                    .cancel(filament_exact::CancelCause::Deadline);
            }
            if refuse_request(index) {
                Err("caller refused")
            } else {
                Ok(())
            }
        },
    );
    Run {
        result,
        work: cursor.snapshot().consumed(LimitKind::WorkUnits).expect("W"),
        results: cursor
            .snapshot()
            .consumed(LimitKind::ResultUnits)
            .expect("R"),
        pending: cursor.pending().clone(),
        requests: requests.into_inner(),
    }
}

fn run(operator: ComparisonOperator, left: &Text, right: &Text) -> Run {
    run_with(operator, left, right, limits(), |_| false, None, None)
}

#[test]
#[trace("FR-418-AC-2")]
fn an_ordinary_comparison_is_one_retention_with_no_work() {
    let (left, right) = (
        text("abc", TextProfile::UnicodeScalars),
        text("abd", TextProfile::UnicodeScalars),
    );
    let schedule = compare_text_v2_schedule(&left, &right).expect("schedule");
    assert_eq!(schedule.updates(), 4);
    assert_eq!(schedule.work_grants(), 0);
    assert_eq!(schedule.grants(), 1);
    assert_eq!(schedule.first_event(), (EventKind::ResultRetention, None));
    for (operator, holds) in [
        (ComparisonOperator::Equal, false),
        (ComparisonOperator::NotEqual, true),
        (ComparisonOperator::Less, true),
        (ComparisonOperator::LessOrEqual, true),
        (ComparisonOperator::Greater, false),
        (ComparisonOperator::GreaterOrEqual, false),
    ] {
        let run = run(operator, &left, &right);
        assert_eq!(run.result, Ok(Outcome::Completed(holds)), "{operator:?}");
        assert_eq!((run.work, run.results), (0, 1));
        assert_eq!(run.pending, after(1));
        // Four positions are examined, requested once.
        assert_eq!(run.requests, vec![4]);
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn semantic_sizes_are_pinned_and_one_short_denies_before_work_or_a_request() {
    // Retained "abc" and "abd": 6 bytes, 6 scalars, 2 occurrences. The
    // profile does not normalize, so no normalized-scalar size is requested.
    let (left, right) = (
        text("abc", TextProfile::UnicodeScalars),
        text("abd", TextProfile::UnicodeScalars),
    );
    let exact = ScalarLimits {
        text_input_bytes: 6,
        text_scalars: 6,
        normalized_scalars: 0,
        value_occurrences: 2,
        ..limits()
    };
    let ok = run_with(
        ComparisonOperator::Less,
        &left,
        &right,
        exact,
        |_| false,
        None,
        None,
    );
    assert_eq!(ok.result, Ok(Outcome::Completed(true)));

    for (limits, counter, limit, next) in [
        (
            ScalarLimits {
                text_input_bytes: 5,
                ..exact
            },
            LimitKind::TextInputBytes,
            5,
            6,
        ),
        (
            ScalarLimits {
                text_scalars: 5,
                ..exact
            },
            LimitKind::TextScalars,
            5,
            6,
        ),
        (
            ScalarLimits {
                value_occurrences: 1,
                ..exact
            },
            LimitKind::ValueOccurrences,
            1,
            2,
        ),
    ] {
        let run = run_with(
            ComparisonOperator::Less,
            &left,
            &right,
            limits,
            |_| false,
            None,
            None,
        );
        let Err(V2Funded::Accounting(TextCompareV2Error::Preflight(PreflightStop::Denied(denial)))) =
            run.result
        else {
            panic!("a size denial precedes the grant: {:?}", run.result);
        };
        assert_eq!(denial.denied.counter, Counter::Size(counter));
        assert_eq!((denial.denied.limit, denial.denied.next), (limit, next));
        assert_eq!((run.work, run.results), (0, 0));
        assert!(run.requests.is_empty(), "no native request after a denial");
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn a_normalizing_profile_gates_normalized_scalars_on_the_retained_sequences() {
    // "e" + combining acute normalizes to one scalar of two bytes; the
    // precomposed spelling is the same retained value. Retained: 4 bytes,
    // 2 scalars, 2 normalized scalars.
    let (left, right) = (
        text("e\u{301}", TextProfile::Nfc),
        text("\u{e9}", TextProfile::Nfc),
    );
    let exact = ScalarLimits {
        text_input_bytes: 4,
        text_scalars: 2,
        normalized_scalars: 2,
        value_occurrences: 2,
        ..limits()
    };
    let ok = run_with(
        ComparisonOperator::Equal,
        &left,
        &right,
        exact,
        |_| false,
        None,
        None,
    );
    assert_eq!(ok.result, Ok(Outcome::Completed(true)));
    assert_eq!((ok.work, ok.results), (0, 1));

    let short = run_with(
        ComparisonOperator::Equal,
        &left,
        &right,
        ScalarLimits {
            normalized_scalars: 1,
            ..exact
        },
        |_| false,
        None,
        None,
    );
    let Err(V2Funded::Accounting(TextCompareV2Error::Preflight(PreflightStop::Denied(denial)))) =
        short.result
    else {
        panic!("normalized scalars deny");
    };
    assert_eq!(
        denial.denied.counter,
        Counter::Size(LimitKind::NormalizedScalars)
    );
    assert_eq!((denial.denied.limit, denial.denied.next), (1, 2));
}

#[test]
#[trace("FR-418-AC-2")]
fn the_ordinary_and_bulk_boundary_follows_the_update_envelope() {
    for (shared, grants) in [(0, 0), (255, 0), (256, 2), (511, 2), (512, 3)] {
        let value = repeated("a", shared);
        let (left, right) = (
            text(&value, TextProfile::UnicodeScalars),
            text(&value, TextProfile::UnicodeScalars),
        );
        let schedule = compare_text_v2_schedule(&left, &right).expect("schedule");
        assert_eq!(schedule.work_grants(), grants, "{shared} shared scalars");
        let run = run(ComparisonOperator::Equal, &left, &right);
        assert_eq!(run.result, Ok(Outcome::Completed(true)));
        assert_eq!((run.work, run.results), (grants, 1), "{shared}");
        assert_eq!(run.pending, after(grants + 1));
        // Every examined position is requested, in chunks of at most 256.
        assert_eq!(
            run.requests.iter().sum::<u64>(),
            u64::try_from(shared).expect("small") + 1
        );
        assert!(run.requests.iter().all(|units| *units <= 256));
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn the_binary_profile_counts_bytes_and_the_scalar_profile_counts_scalars() {
    // 200 two-byte scalars: 200 updates as scalars (ordinary) and 400 bytes
    // as bytes, so 401 updates and two work grants.
    let value = repeated("\u{e9}", 200);
    let scalars = (
        text(&value, TextProfile::UnicodeScalars),
        text(&value, TextProfile::UnicodeScalars),
    );
    let bytes = (
        text(&value, TextProfile::BinaryUtf8),
        text(&value, TextProfile::BinaryUtf8),
    );
    assert_eq!(
        compare_text_v2_schedule(&scalars.0, &scalars.1)
            .expect("schedule")
            .work_grants(),
        0
    );
    let schedule = compare_text_v2_schedule(&bytes.0, &bytes.1).expect("schedule");
    assert_eq!((schedule.updates(), schedule.work_grants()), (401, 2));
    let run = run(ComparisonOperator::Equal, &bytes.0, &bytes.1);
    assert_eq!(run.result, Ok(Outcome::Completed(true)));
    assert_eq!((run.work, run.results), (2, 1));
    assert_eq!(run.requests, vec![256, 145]);
}

#[test]
#[trace("FR-418-AC-2")]
fn work_denial_is_exact_one_short_and_the_first_block_carries_the_sizes() {
    let value = repeated("a", 300);
    let (left, right) = (
        text(&value, TextProfile::UnicodeScalars),
        text(&value, TextProfile::UnicodeScalars),
    );
    // 301 updates: two blocks, then the retention.
    let exact = run_with(
        ComparisonOperator::Equal,
        &left,
        &right,
        ScalarLimits {
            work_units: 2,
            ..limits()
        },
        |_| false,
        None,
        None,
    );
    assert_eq!(exact.result, Ok(Outcome::Completed(true)));
    assert_eq!((exact.work, exact.results), (2, 1));

    let short = run_with(
        ComparisonOperator::Equal,
        &left,
        &right,
        ScalarLimits {
            work_units: 1,
            ..limits()
        },
        |_| false,
        None,
        None,
    );
    let Err(V2Funded::Accounting(TextCompareV2Error::Admission(AdmissionResult::Denied(denial)))) =
        short.result
    else {
        panic!("the second block is denied");
    };
    assert_eq!(denial.denied.counter, Counter::Work);
    assert_eq!(
        (
            denial.denied.limit,
            denial.denied.consumed,
            denial.denied.next
        ),
        (1, 1, 1)
    );
    assert_eq!(
        denial.event.kind,
        EventKind::BulkCompute(BulkPhase::TextNormalize)
    );
    assert_eq!(
        (denial.event.stream_ordinal, denial.event.phase_block),
        (1, Some(1))
    );
    assert_eq!((short.work, short.results), (1, 0));
    assert!(short.requests.is_empty(), "no kernel before every grant");

    // A first block denied leaves even the sizes unpaid.
    let none = run_with(
        ComparisonOperator::Equal,
        &left,
        &right,
        ScalarLimits {
            work_units: 0,
            ..limits()
        },
        |_| false,
        None,
        None,
    );
    assert!(matches!(
        none.result,
        Err(V2Funded::Accounting(TextCompareV2Error::Admission(
            AdmissionResult::Denied(_)
        )))
    ));
    assert_eq!(none.work, 0);
}

#[test]
#[trace("FR-418-AC-2")]
fn the_result_is_retained_once_at_the_end_and_denied_after_the_work() {
    let (left, right) = (
        text("abc", TextProfile::UnicodeScalars),
        text("abd", TextProfile::UnicodeScalars),
    );
    let denied = |run: &Run| {
        matches!(
            &run.result,
            Err(V2Funded::Accounting(TextCompareV2Error::Admission(
                AdmissionResult::Denied(denial)
            ))) if denial.denied.counter == Counter::Results
                && denial.event.kind == EventKind::ResultRetention
        )
    };
    // Ordinary: one result unit exactly; none denies with no value.
    let exact = run_with(
        ComparisonOperator::Less,
        &left,
        &right,
        ScalarLimits {
            result_units: 1,
            ..limits()
        },
        |_| false,
        None,
        None,
    );
    assert_eq!(exact.result, Ok(Outcome::Completed(true)));
    assert_eq!(exact.results, 1);
    let short = run_with(
        ComparisonOperator::Less,
        &left,
        &right,
        ScalarLimits {
            result_units: 0,
            ..limits()
        },
        |_| false,
        None,
        None,
    );
    assert!(denied(&short));
    assert_eq!((short.work, short.results), (0, 0));

    // Bulk: the work is paid before the retention is denied.
    let value = repeated("a", 300);
    let (left, right) = (
        text(&value, TextProfile::UnicodeScalars),
        text(&value, TextProfile::UnicodeScalars),
    );
    let short = run_with(
        ComparisonOperator::Equal,
        &left,
        &right,
        ScalarLimits {
            result_units: 0,
            ..limits()
        },
        |_| false,
        None,
        None,
    );
    assert!(denied(&short));
    assert_eq!((short.work, short.results), (2, 0));
    assert_eq!(short.requests, vec![256, 45]);
}

#[test]
#[trace("FR-418-AC-2")]
fn cancellation_is_polled_between_chunks_of_at_most_256_positions() {
    // 699 shared scalars are 700 updates: three blocks and chunks of 256,
    // 256 and 188. Cancelling at the first request stops before the second.
    let value = repeated("a", 699);
    let (left, right) = (
        text(&value, TextProfile::UnicodeScalars),
        text(&value, TextProfile::UnicodeScalars),
    );
    let cancel = Cancel::new();
    let run = run_with(
        ComparisonOperator::Equal,
        &left,
        &right,
        limits(),
        |_| false,
        Some(cancel),
        Some(0),
    );
    assert_eq!(
        run.result,
        Err(V2Funded::Accounting(
            TextCompareV2Error::CancellationObserved
        ))
    );
    assert_eq!(run.requests, vec![256]);
    assert_eq!((run.work, run.results), (3, 0));

    let uncancelled = self::run(ComparisonOperator::Equal, &left, &right);
    assert_eq!(uncancelled.requests, vec![256, 256, 188]);

    // A cancellation seen before the first grant is a preflight stop.
    let cancel = Cancel::new();
    cancel.cancel(filament_exact::CancelCause::Requested);
    let early = run_with(
        ComparisonOperator::Equal,
        &left,
        &right,
        limits(),
        |_| false,
        Some(cancel),
        None,
    );
    assert!(matches!(
        early.result,
        Err(V2Funded::Accounting(TextCompareV2Error::Preflight(
            PreflightStop::Cancelled(_)
        )))
    ));
    assert_eq!((early.work, early.results), (0, 0));
    assert!(early.requests.is_empty());
}

#[test]
#[trace("FR-418-AC-2")]
fn a_native_refusal_returns_the_callers_error_and_pays_no_result() {
    let value = repeated("a", 699);
    let (left, right) = (
        text(&value, TextProfile::UnicodeScalars),
        text(&value, TextProfile::UnicodeScalars),
    );
    let refused = run_with(
        ComparisonOperator::Equal,
        &left,
        &right,
        limits(),
        |index| index == 1,
        None,
        None,
    );
    assert_eq!(refused.result, Err(V2Funded::Funding("caller refused")));
    assert_eq!(refused.requests, vec![256, 256]);
    assert_eq!((refused.work, refused.results), (3, 0));
}

#[test]
#[trace("FR-418-AC-2")]
fn an_early_difference_stops_the_kernel_inside_the_first_chunk() {
    let (a, b) = (repeated("a", 600), format!("b{}", repeated("a", 599)));
    let (left, right) = (
        text(&a, TextProfile::UnicodeScalars),
        text(&b, TextProfile::UnicodeScalars),
    );
    let run = run(ComparisonOperator::Less, &left, &right);
    assert_eq!(run.result, Ok(Outcome::Completed(true)));
    // The envelope is paid in full: 601 updates, three blocks.
    assert_eq!((run.work, run.results), (3, 1));
    assert_eq!(run.requests, vec![256]);
}

#[test]
#[trace("FR-418-AC-2")]
fn texts_of_other_profiles_are_ill_typed_and_consume_nothing() {
    let (left, right) = (text("abc", TextProfile::Nfc), text("abc", TextProfile::Nfd));
    let mut account = SelectedAccount::new(limits(), event(EventKind::ResultRetention, 0, None))
        .expect("account");
    let mut cursor = account.cursor();
    let result = compare_text_v2(
        ComparisonOperator::Equal,
        &left,
        &right,
        &mut cursor,
        after(1),
    );
    assert_eq!(
        result,
        Err(TextCompareV2Error::IllTyped(IllTyped {
            cause: IllTypedCause::DistinctTextProfiles
        }))
    );
    assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));
    assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
    assert_eq!(
        cursor.pending(),
        &event(EventKind::ResultRetention, 0, None)
    );
}

/// The pending descriptor's kind and phase block are the owner's fixed
/// cancellation descriptor, not a rule: the grants are built at the pending
/// stream ordinal with the schedule's own kinds, so W, R, S and ordinals do
/// not depend on what the owner named as pending.
#[test]
#[trace("FR-418-AC-2")]
fn the_pending_kind_is_not_compared_only_the_ordinal() {
    for (count, grants) in [(3_usize, 0_u64), (300, 2)] {
        let value = repeated("a", count);
        let (left, right) = (
            text(&value, TextProfile::UnicodeScalars),
            text(&value, TextProfile::UnicodeScalars),
        );
        for kind in [
            EventKind::ScalarSize,
            EventKind::ResultRetention,
            EventKind::Span,
            EventKind::Dispatch,
        ] {
            let mut account =
                SelectedAccount::new(limits(), event(kind, 0, None)).expect("account");
            let mut cursor = account.cursor();
            let result = compare_text_v2(
                ComparisonOperator::Equal,
                &left,
                &right,
                &mut cursor,
                after(grants + 1),
            );
            assert_eq!(result, Ok(Outcome::Completed(true)), "{kind:?}");
            let snapshot = cursor.snapshot();
            assert_eq!(snapshot.consumed(LimitKind::WorkUnits), Some(grants));
            assert_eq!(snapshot.consumed(LimitKind::ResultUnits), Some(1));
            // The sizes of two retained texts: bytes, scalars, occurrences.
            let scalars = u64::try_from(2 * count).expect("small");
            assert_eq!(snapshot.consumed(LimitKind::TextInputBytes), Some(scalars));
            assert_eq!(snapshot.consumed(LimitKind::TextScalars), Some(scalars));
            assert_eq!(snapshot.consumed(LimitKind::ValueOccurrences), Some(2));
            assert_eq!(cursor.pending(), &after(grants + 1));
        }
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn a_disagreeing_stream_ordinal_is_the_only_cursor_error() {
    let (left, right) = (
        text("abc", TextProfile::UnicodeScalars),
        text("abc", TextProfile::UnicodeScalars),
    );
    let mut account =
        SelectedAccount::new(limits(), event(EventKind::Span, 0, None)).expect("account");
    let mut cursor = account.cursor();
    let result = compare_text_v2(
        ComparisonOperator::Equal,
        &left,
        &right,
        &mut cursor,
        after(7),
    );
    assert!(matches!(
        result,
        Err(TextCompareV2Error::Preflight(PreflightStop::Invalid(
            InvalidRequest::NextOrdinal {
                current: 0,
                next: 7
            }
        )))
    ));
    assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
}

/// Whether `operator` holds of a pair that orders as `ordering`, written out
/// by hand so that it is independent of the operator's own implementation.
fn holds(operator: ComparisonOperator, ordering: Ordering) -> bool {
    match (operator, ordering) {
        (ComparisonOperator::Equal, Ordering::Equal)
        | (ComparisonOperator::NotEqual, Ordering::Less | Ordering::Greater)
        | (ComparisonOperator::Less, Ordering::Less)
        | (ComparisonOperator::LessOrEqual, Ordering::Less | Ordering::Equal)
        | (ComparisonOperator::Greater, Ordering::Greater)
        | (ComparisonOperator::GreaterOrEqual, Ordering::Greater | Ordering::Equal) => true,
        _ => false,
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn every_operator_follows_the_hand_stated_order_of_each_pair() {
    let long_a = repeated("a", 300);
    let long_b = format!("{}b", repeated("a", 299));
    // Each pair with the order its profile gives it, stated by hand: scalar
    // value order for the scalar profile, byte order for the binary one, and
    // the normalized forms compared for the normalizing profiles.
    let cases: [(TextProfile, &str, &str, Ordering); 14] = [
        (TextProfile::UnicodeScalars, "", "", Ordering::Equal),
        (TextProfile::UnicodeScalars, "", "a", Ordering::Less),
        (TextProfile::UnicodeScalars, "ab", "a", Ordering::Greater),
        (
            TextProfile::UnicodeScalars,
            "\u{10000}",
            "\u{ffff}",
            Ordering::Greater,
        ),
        (
            TextProfile::BinaryUtf8,
            "\u{10000}",
            "\u{ffff}",
            Ordering::Greater,
        ),
        (TextProfile::BinaryUtf8, "abc", "abd", Ordering::Less),
        (TextProfile::BinaryUtf8, "", "z", Ordering::Less),
        (TextProfile::Nfc, "e\u{301}", "\u{e9}", Ordering::Equal),
        (TextProfile::Nfd, "\u{e9}", "e\u{301}", Ordering::Equal),
        (TextProfile::Nfkc, "\u{fb01}", "fi", Ordering::Equal),
        (TextProfile::Nfkd, "\u{2460}", "1", Ordering::Equal),
        (
            TextProfile::UnicodeScalars,
            &long_a,
            &long_b,
            Ordering::Less,
        ),
        (TextProfile::BinaryUtf8, &long_b, &long_a, Ordering::Greater),
        (
            TextProfile::UnicodeScalars,
            &long_a,
            &long_a,
            Ordering::Equal,
        ),
    ];
    for (profile, left, right, ordering) in cases {
        let (left, right) = (text(left, profile), text(right, profile));
        for operator in OPERATORS {
            let run = run(operator, &left, &right);
            assert_eq!(
                run.result,
                Ok(Outcome::Completed(holds(operator, ordering))),
                "{profile:?} {operator:?}"
            );
        }
    }
}
