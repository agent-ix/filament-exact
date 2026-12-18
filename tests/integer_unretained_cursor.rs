// SPDX-License-Identifier: AGPL-3.0-or-later
//! Integer primitives on the cursor that retain no result.
//!
//! Every count below is derived by hand from the schedule rules, not read from
//! the implementation. The power vectors use base `2^32 - 1` (one full limb,
//! so `limbs(k) = k`) and base ten (four bits, so `limbs(k) = ceil(k / 8)`).

use filament_exact::accounting_v2::{
    AdmissionResult, BulkPhase, Counter, Cursor, EventDescriptor, EventKind, EventLocus,
    GrantRequest, PreflightOutcome, PreflightStop, SelectedAccount,
};
use filament_exact::{
    evaluate_integer_pow10_unretained_v2, evaluate_integer_pow_unretained_v2,
    evaluate_integer_pow_v2, Cancel, CancelCause, Integer, IntegerInterval, IntegerPowV2Error,
    LimitKind, ScalarLimits,
};
use ix_trace_rs::trace;

/// `2^32 - 1`.
const FULL_LIMB: i64 = 4_294_967_295;

fn event(kind: EventKind, ordinal: u64, block: Option<u64>) -> EventDescriptor {
    EventDescriptor {
        kind,
        stream_ordinal: ordinal,
        phase_block: block,
        locus: EventLocus::RoutePosition {
            route: 9,
            ordinal: 0,
        },
    }
}

/// The owner's next event: its own result retention at `ordinal`.
fn owner(ordinal: u64) -> EventDescriptor {
    event(EventKind::ResultRetention, ordinal, None)
}

fn size_event(ordinal: u64) -> EventDescriptor {
    event(EventKind::ScalarSize, ordinal, None)
}

fn limits(work: u64) -> ScalarLimits {
    ScalarLimits {
        integer_bits: u64::MAX,
        decimal_digits: u64::MAX,
        scale_expansion: u64::MAX,
        text_input_bytes: u64::MAX,
        text_scalars: u64::MAX,
        normalized_scalars: u64::MAX,
        unit_edges: u64::MAX,
        value_occurrences: u64::MAX,
        work_units: work,
        result_units: u64::MAX,
        projection_bytes: u64::MAX,
    }
}

fn account(limits: ScalarLimits) -> SelectedAccount {
    SelectedAccount::new(limits, size_event(0)).expect("a size event opens an account")
}

fn consumed(cursor: &Cursor<'_>, kind: LimitKind) -> u64 {
    cursor.snapshot().consumed(kind).expect("counter")
}

fn integer(value: i64) -> Integer {
    Integer::from(value)
}

/// The owner retains its value once at its pending result-retention event.
fn owner_retains(cursor: &mut Cursor<'_>, next_ordinal: u64) {
    let pending = cursor.pending().clone();
    assert_eq!(pending.kind, EventKind::ResultRetention);
    let PreflightOutcome::Ready(token) = cursor.preflight(GrantRequest {
        event: pending,
        next_pending: event(EventKind::Span, next_ordinal, None),
        work: 0,
        results: 1,
        projection: 0,
        sizes: Vec::new(),
    }) else {
        panic!("the owner's retention preflights");
    };
    assert!(matches!(cursor.commit(token), AdmissionResult::Granted(_)));
}

fn pow_unretained(
    base: &Integer,
    exponent: &Integer,
    bound: Option<&IntegerInterval>,
    limits: ScalarLimits,
    after: u64,
) -> (Result<Integer, IntegerPowV2Error>, SelectedAccount) {
    let mut account = account(limits);
    let result = evaluate_integer_pow_unretained_v2(
        base,
        exponent,
        bound,
        &mut account.cursor(),
        |ordinal| {
            assert_eq!(ordinal, after, "the owner's event follows the last grant");
            owner(ordinal)
        },
    );
    (result, account)
}

#[test]
#[trace("FR-418-AC-2")]
fn an_ordinary_power_pays_its_size_gate_and_no_result() {
    // 3^5 = 243, 8 bits: one S, no W, and the owner's event is ordinal 1.
    let (result, mut account) = pow_unretained(&integer(3), &integer(5), None, limits(0), 1);
    assert_eq!(result.unwrap(), integer(243));
    let cursor = account.cursor();
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 0);
    assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);
    assert_eq!(consumed(&cursor, LimitKind::IntegerBits), 8);
    assert_eq!(consumed(&cursor, LimitKind::ValueOccurrences), 2);
    assert_eq!(cursor.pending(), &owner(1));
}

#[test]
#[trace("FR-418-AC-2")]
fn trivial_powers_end_at_the_owner_after_one_size_gate() {
    for (base, exponent, expected) in [(7, 0, 1), (0, 5, 0), (1, 90, 1), (-1, 3, -1), (-1, 4, 1)] {
        let (result, mut account) =
            pow_unretained(&integer(base), &integer(exponent), None, limits(0), 1);
        assert_eq!(result.unwrap(), integer(expected));
        let cursor = account.cursor();
        assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);
        assert_eq!(consumed(&cursor, LimitKind::IntegerBits), 1);
        assert_eq!(cursor.pending(), &owner(1));
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn the_last_ordinary_and_first_bulk_powers_pay_zero_and_twenty_four_work() {
    // e = 18: operands (1,1) (2,2) (4,4) (8,1) (9,9) total 202 updates and 184
    // bytes: ordinary. e = 19 adds (18,1): 260 updates: bulk, six steps of one
    // block per phase = 24 W, then the owner's event at ordinal 25.
    let base = integer(FULL_LIMB);
    let (ordinary, mut account) = pow_unretained(&base, &integer(18), None, limits(0), 1);
    assert_eq!(ordinary.unwrap(), base.pow(&integer(18)));
    assert_eq!(consumed(&account.cursor(), LimitKind::WorkUnits), 0);

    let (bulk, mut account) = pow_unretained(&base, &integer(19), None, limits(24), 25);
    assert_eq!(bulk.unwrap(), base.pow(&integer(19)));
    let cursor = account.cursor();
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 24);
    assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);
    assert_eq!(cursor.pending(), &owner(25));

    let (short, mut account) = pow_unretained(&base, &integer(19), None, limits(23), 25);
    let Err(IntegerPowV2Error::Admission(AdmissionResult::Denied(denial))) = short else {
        panic!("23 W cannot pay 24 grants");
    };
    assert_eq!(
        denial.event.kind,
        EventKind::BulkCompute(BulkPhase::MultiplyFinish)
    );
    assert_eq!(denial.event.stream_ordinal, 24);
    assert_eq!(denial.denied.counter, Counter::Work);
    assert_eq!(consumed(&account.cursor(), LimitKind::WorkUnits), 23);
}

#[test]
#[trace("FR-418-AC-2")]
fn a_power_of_ten_matches_the_reference_and_pays_hand_counted_work() {
    // bits(10^3) = 10; every step is ordinary.
    let mut account = account(limits(0));
    let value = evaluate_integer_pow10_unretained_v2(3, None, &mut account.cursor(), owner)
        .expect("ordinary");
    assert_eq!(value, integer(1_000));
    let cursor = account.cursor();
    assert_eq!(consumed(&cursor, LimitKind::IntegerBits), 10);
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 0);
    assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);
    assert_eq!(cursor.pending(), &owner(1));

    // 10^1024: ten squarings with limbs(k) = ceil(k / 8): operands (1,1) four
    // times, then (2,2) (4,4) (8,8) (16,16) (32,32) (64,64). Four blocks each
    // for the first four and the (2,2) to (16,16) steps = 32; (32,32) has
    // X = 1024 so four cross blocks: 7; (64,64) reaches the Karatsuba bound,
    // C = 516 + 4096 = 4612 bytes, ten capacity blocks, X = 4096 sixteen cross
    // blocks: 28. Total 67 W. bits(10^1024) = floor(1024 log2 10) + 1 = 3402.
    let mut exact = account_with_work(67);
    let value = evaluate_integer_pow10_unretained_v2(1024, None, &mut exact.cursor(), owner_at(68))
        .expect("bulk");
    assert_eq!(value, Integer::power_of_ten(1024));
    let cursor = exact.cursor();
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 67);
    assert_eq!(consumed(&cursor, LimitKind::IntegerBits), 3_402);
    assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);
    assert_eq!(cursor.pending(), &owner(68));

    let mut short = account_with_work(66);
    let failure =
        evaluate_integer_pow10_unretained_v2(1024, None, &mut short.cursor(), owner_at(68));
    let Err(IntegerPowV2Error::Admission(AdmissionResult::Denied(denial))) = failure else {
        panic!("66 W cannot pay 67 grants");
    };
    assert_eq!(denial.denied.counter, Counter::Work);
    assert_eq!(denial.event.stream_ordinal, 67);
    assert_eq!(consumed(&short.cursor(), LimitKind::WorkUnits), 66);
}

fn account_with_work(work: u64) -> SelectedAccount {
    account(limits(work))
}

/// A descriptor source that insists the owner's event is exactly `ordinal`.
fn owner_at(expected: u64) -> impl FnMut(u64) -> EventDescriptor {
    move |ordinal| {
        assert_eq!(ordinal, expected);
        owner(ordinal)
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn the_size_gate_is_exact_and_one_short_denies_before_any_work() {
    // bits(10^1024) = 3402.
    let mut exact = limits(67);
    exact.integer_bits = 3_402;
    let mut account = account(exact);
    evaluate_integer_pow10_unretained_v2(1024, None, &mut account.cursor(), owner_at(68))
        .expect("exact size");

    let mut short = limits(67);
    short.integer_bits = 3_401;
    let mut account = self::account(short);
    let failure =
        evaluate_integer_pow10_unretained_v2(1024, None, &mut account.cursor(), owner_at(68));
    let Err(IntegerPowV2Error::Preflight(PreflightStop::Denied(denial))) = failure else {
        panic!("one bit short is denied by the size gate");
    };
    assert_eq!(denial.denied.counter, Counter::Size(LimitKind::IntegerBits));
    assert_eq!(denial.denied.next, 3_402);
    let cursor = account.cursor();
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 0);
    assert_eq!(cursor.pending().stream_ordinal, 0);
}

#[test]
#[trace("FR-418-AC-2")]
fn the_domain_size_is_the_last_grant_when_a_bound_is_given() {
    let bound = IntegerInterval::new(integer(0), integer(1_000)).unwrap();
    let (inside, mut account) =
        pow_unretained(&integer(3), &integer(5), Some(&bound), limits(0), 2);
    assert_eq!(inside.unwrap(), integer(243));
    let cursor = account.cursor();
    assert_eq!(consumed(&cursor, LimitKind::ValueOccurrences), 3);
    assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);
    assert_eq!(cursor.pending(), &owner(2));

    // The domain S names the owner's event before the value is checked, so the
    // descriptor is requested even though a refusal leaves the cursor at S.
    let (outside, mut account) =
        pow_unretained(&integer(3), &integer(7), Some(&bound), limits(0), 2);
    assert_eq!(outside, Err(IntegerPowV2Error::DomainRefused));
    let cursor = account.cursor();
    assert_eq!(consumed(&cursor, LimitKind::ValueOccurrences), 2);
    assert_eq!(cursor.pending().stream_ordinal, 1);
}

#[test]
#[trace("FR-418-AC-2")]
fn cancellation_before_the_first_grant_leaves_the_cursor_unmoved() {
    let cancel = Cancel::new();
    cancel.cancel(CancelCause::Requested);
    let mut account = account(limits(24)).with_cancel(cancel);
    let failure = evaluate_integer_pow_unretained_v2(
        &integer(FULL_LIMB),
        &integer(19),
        None,
        &mut account.cursor(),
        owner,
    );
    assert!(matches!(
        failure,
        Err(IntegerPowV2Error::Preflight(PreflightStop::Cancelled(_)))
    ));
    let cursor = account.cursor();
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 0);
    assert_eq!(cursor.pending().stream_ordinal, 0);
}

#[test]
#[trace("FR-418-AC-2")]
fn the_retaining_power_is_the_unretained_power_plus_one_result() {
    let base = integer(FULL_LIMB);
    for (exponent, work) in [(5, 0), (19, 24), (45, 33)] {
        let mut retaining = account(limits(work));
        let value = evaluate_integer_pow_v2(
            &base,
            &integer(exponent),
            None,
            &mut retaining.cursor(),
            |n| event(EventKind::Span, n, None),
        )
        .expect("retaining");
        let (unretained, mut account) =
            pow_unretained(&base, &integer(exponent), None, limits(work), work + 1);
        assert_eq!(unretained.unwrap(), value);
        for kind in [
            LimitKind::WorkUnits,
            LimitKind::IntegerBits,
            LimitKind::ValueOccurrences,
        ] {
            assert_eq!(
                consumed(&account.cursor(), kind),
                consumed(&retaining.cursor(), kind),
                "{kind:?}"
            );
        }
        assert_eq!(consumed(&retaining.cursor(), LimitKind::ResultUnits), 1);
        assert_eq!(consumed(&account.cursor(), LimitKind::ResultUnits), 0);
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn the_owner_retains_a_power_once_at_the_event_after_the_last_grant() {
    let mut account = account(limits(24));
    let value = evaluate_integer_pow_unretained_v2(
        &integer(FULL_LIMB),
        &integer(19),
        None,
        &mut account.cursor(),
        owner_at(25),
    )
    .expect("bulk");
    assert_eq!(value, integer(FULL_LIMB).pow(&integer(19)));
    let mut cursor = account.cursor();
    owner_retains(&mut cursor, 26);
    assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 1);
}
