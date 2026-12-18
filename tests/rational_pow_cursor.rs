// SPDX-License-Identifier: AGPL-3.0-or-later
//! Rational integer power on the cursor, retaining no result.
//!
//! Every count below is derived by hand from the schedule rules, not read from
//! the implementation. The power schedule is the integer power's reference
//! envelope, once for the numerator then once for the denominator, under one
//! size gate. Base `2^32 - 1` has one full limb, so `limbs(k) = k`; `2^32 - 2`
//! has the same bit length and is coprime to it.

use std::cell::{Cell, RefCell};

use filament_exact::accounting_v2::{
    AdmissionResult, BulkPhase, Counter, Cursor, EventDescriptor, EventKind, EventLocus,
    GrantRequest, PreflightOutcome, PreflightStop, SelectedAccount,
};
use filament_exact::{
    evaluate_rational_arithmetic_unretained_v2, evaluate_rational_pow_unretained_v2,
    evaluate_rational_pow_unretained_v2_with_funding, rational_arithmetic_unretained_v2_grants,
    rational_pow_unretained_v2_grants, Cancel, CancelCause, Integer, IntegerInterval, LimitKind,
    Outcome, Rational, RationalArithmetic, RationalDomain, RationalPowV2Error, Refusal,
    Reservation, ReservationDenied, ScalarLimits, Undefined, V2Funded, ValueFundingRequest,
};
use ix_trace_rs::trace;

/// A reservation that admits every request.
struct Unlimited;

impl Reservation for Unlimited {
    fn reserve(&mut self, _bytes: usize) -> Result<(), ReservationDenied> {
        Ok(())
    }
}

/// `2^32 - 1`.
const FULL_LIMB: i64 = 4_294_967_295;
/// `2^32 - 2`.
const FULL_LIMB_LESS_ONE: i64 = 4_294_967_294;

fn event(kind: EventKind, ordinal: u64) -> EventDescriptor {
    EventDescriptor {
        kind,
        stream_ordinal: ordinal,
        phase_block: None,
        locus: EventLocus::RoutePosition {
            route: 9,
            ordinal: 0,
        },
    }
}

/// The owner's next event: its own result retention at `ordinal`.
fn owner(ordinal: u64) -> EventDescriptor {
    event(EventKind::ResultRetention, ordinal)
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
    SelectedAccount::new(limits, event(EventKind::ScalarSize, 0)).expect("a size event opens")
}

fn consumed(cursor: &Cursor<'_>, kind: LimitKind) -> u64 {
    cursor.snapshot().consumed(kind).expect("counter")
}

fn integer(value: i64) -> Integer {
    Integer::from(value)
}

fn rational(numerator: i64, denominator: i64) -> Rational {
    Rational::new(integer(numerator), integer(denominator)).expect("nonzero denominator")
}

/// What one run left behind.
#[derive(Debug, Eq, PartialEq)]
struct Paid {
    work: u64,
    results: u64,
    bits: u64,
    occurrences: u64,
    pending: u64,
}

fn paid(account: &mut SelectedAccount) -> Paid {
    let cursor = account.cursor();
    Paid {
        work: consumed(&cursor, LimitKind::WorkUnits),
        results: consumed(&cursor, LimitKind::ResultUnits),
        bits: consumed(&cursor, LimitKind::IntegerBits),
        occurrences: consumed(&cursor, LimitKind::ValueOccurrences),
        pending: cursor.pending().stream_ordinal,
    }
}

/// The counts a completed power leaves: `work` blocks, `bits` at the size
/// gate and the owner's event at `pending`; no result unit.
fn expected(work: u64, bits: u64, pending: u64) -> Paid {
    Paid {
        work,
        results: 0,
        bits,
        occurrences: 2,
        pending,
    }
}

/// The unfunded power on a fresh account with `limits`, whose next event is
/// the owner's at `after`.
fn pow(
    base: &Rational,
    exponent: i64,
    domain: Option<&RationalDomain>,
    limits: ScalarLimits,
    after: u64,
) -> (
    Result<Outcome<Rational>, RationalPowV2Error>,
    SelectedAccount,
) {
    let mut account = account(limits);
    let result = evaluate_rational_pow_unretained_v2(
        base,
        &integer(exponent),
        domain,
        &mut account.cursor(),
        owner(after),
        &mut Unlimited,
    );
    (result, account)
}

fn completed(outcome: Outcome<Rational>) -> Rational {
    let Outcome::Completed(value) = outcome else {
        panic!("the power completes");
    };
    value
}

#[test]
#[trace("FR-418-AC-2")]
fn an_ordinary_power_pays_one_size_gate_of_the_larger_part_and_no_result() {
    // (2/3)^5 = 32/243: bits(32) = 6, bits(243) = 8. The gate is the larger
    // part, 8, not their sum 14; the pair has no W and the owner follows at 1.
    let base = rational(2, 3);
    assert_eq!(rational_pow_unretained_v2_grants(&base, &integer(5)), Ok(1));
    let (result, mut account) = pow(&base, 5, None, limits(0), 1);
    assert_eq!(completed(result.unwrap()), rational(32, 243));
    assert_eq!(paid(&mut account), expected(0, 8, 1));
    assert_eq!(account.cursor().pending(), &owner(1));
}

#[test]
#[trace("FR-418-AC-2")]
fn powers_match_the_meter_reference_for_every_exponent_class() {
    let cases = [
        (rational(2, 3), 5),
        (rational(2, 3), -5),
        (rational(-2, 3), 3),
        (rational(-2, 3), 4),
        (rational(-2, 3), -3),
        (rational(-2, 3), -4),
        (rational(5, 1), 7),
        (rational(5, 1), -7),
        (rational(1, 7), -3),
        (rational(7, 1), 0),
        (rational(-7, 3), 0),
        (rational(0, 1), 5),
        (rational(0, 1), 0),
        (rational(1, 1), 90),
        (rational(-1, 1), 91),
        (rational(-1, 1), -91),
        (rational(-1, 1), -90),
        (rational(3, 2), 1),
        (rational(-3, 2), -1),
        (rational(FULL_LIMB, FULL_LIMB_LESS_ONE), 19),
        (rational(FULL_LIMB, FULL_LIMB_LESS_ONE), -19),
        (rational(-FULL_LIMB, FULL_LIMB_LESS_ONE), -18),
        (rational(-FULL_LIMB, FULL_LIMB_LESS_ONE), -19),
        (rational(3, FULL_LIMB_LESS_ONE), 45),
    ];
    for (base, exponent) in cases {
        let reference = base
            .pow(&integer(exponent))
            .expect("a nonzero base has every integer power");
        let (result, mut account) = pow(
            &base,
            exponent,
            None,
            limits(u64::MAX),
            rational_pow_unretained_v2_grants(&base, &integer(exponent)).unwrap(),
        );
        let value = completed(result.unwrap());
        assert_eq!(value, reference, "({base})^{exponent}");
        assert!(
            *value.denominator() > integer(0),
            "the denominator stays positive"
        );
        assert_eq!(paid(&mut account).results, 0, "no result retained");
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn exponent_zero_is_one_and_a_zero_base_is_zero_with_one_size_gate() {
    for (base, exponent, expected_value, bits) in [
        (rational(7, 3), 0, rational(1, 1), 1),
        (rational(0, 1), 0, rational(1, 1), 1),
        (rational(0, 1), 5, rational(0, 1), 1),
        (rational(-1, 1), 3, rational(-1, 1), 1),
    ] {
        let (result, mut account) = pow(&base, exponent, None, limits(0), 1);
        assert_eq!(completed(result.unwrap()), expected_value);
        assert_eq!(paid(&mut account), expected(0, bits, 1));
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn a_zero_base_with_a_negative_exponent_is_undefined_before_any_grant() {
    let base = rational(0, 1);
    assert_eq!(
        rational_pow_unretained_v2_grants(&base, &integer(-3)),
        Ok(0)
    );
    let (result, mut account) = pow(&base, -3, None, limits(0), 1);
    assert_eq!(
        result.unwrap(),
        Outcome::Undefined(Undefined::DivisionByZero)
    );
    assert_eq!(
        paid(&mut account),
        Paid {
            work: 0,
            results: 0,
            bits: 0,
            occurrences: 0,
            pending: 0,
        }
    );
}

#[test]
#[trace("FR-418-AC-2")]
fn an_integer_valued_rational_pays_what_the_integer_power_pays() {
    // ((2^32-1)/1)^19: the denominator is one, so the schedule is the integer
    // power's: S bits 19 * 32 = 608, 24 W of six one-block steps, owner at 25.
    let base = rational(FULL_LIMB, 1);
    assert_eq!(
        rational_pow_unretained_v2_grants(&base, &integer(19)),
        Ok(25)
    );
    let (result, mut account) = pow(&base, 19, None, limits(24), 25);
    assert_eq!(
        completed(result.unwrap()),
        Rational::from_integer(integer(FULL_LIMB).pow(&integer(19)))
    );
    assert_eq!(paid(&mut account), expected(24, 608, 25));
}

#[test]
#[trace("FR-418-AC-2")]
fn two_ordinary_parts_are_bulk_together_when_their_sums_pass_the_limits() {
    // e = 18 of a one-limb part is 5 steps (1,1) (2,2) (4,4) (8,1) (9,9) with
    // 202 updates and 184 bytes: ordinary alone, and 4 W per step is 20 W.
    // The pair has 404 updates > 256, so both parts pay: 40 W, the gate bits
    // bits((2^32-1)^18) = 576 = bits((2^32-2)^18), and the owner at 41.
    let base = rational(FULL_LIMB, FULL_LIMB_LESS_ONE);
    assert_eq!(
        rational_pow_unretained_v2_grants(&base, &integer(18)),
        Ok(41)
    );
    let (result, mut account) = pow(&base, 18, None, limits(40), 41);
    assert_eq!(completed(result.unwrap()), base.pow(&integer(18)).unwrap());
    assert_eq!(paid(&mut account), expected(40, 576, 41));
}

/// `(3 / (2^32-2))^45`: the numerator's power is ordinary alone (eight steps
/// of one block per phase, 69 updates and 112 bytes: 32 W if it were bulk), the
/// denominator's is the 33 W power of `(2^32-1)^45`, and together they are
/// bulk: S at 0, the numerator's 32 blocks at 1..=32, the denominator's 33 at
/// 33..=65, the owner at 66. The gate is `max(bits(3^45) = 72, bits((2^32-2)^45) = 1440)`.
fn paired_power() -> Rational {
    rational(3, FULL_LIMB_LESS_ONE)
}

#[test]
#[trace("FR-418-AC-2")]
fn the_pair_pays_the_numerator_blocks_then_the_denominator_blocks() {
    let base = paired_power();
    assert_eq!(
        rational_pow_unretained_v2_grants(&base, &integer(45)),
        Ok(66)
    );
    let (result, mut account) = pow(&base, 45, None, limits(65), 66);
    assert_eq!(completed(result.unwrap()), base.pow(&integer(45)).unwrap());
    assert_eq!(paid(&mut account), expected(65, 1_440, 66));
}

fn denied_at(work: u64) -> (EventDescriptor, u64) {
    let (result, mut account) = pow(&paired_power(), 45, None, limits(work), 66);
    let Err(RationalPowV2Error::Admission(AdmissionResult::Denied(denial))) = result else {
        panic!("{work} W cannot pay 65 grants");
    };
    assert_eq!(denial.denied.counter, Counter::Work);
    let cursor = account.cursor();
    assert_eq!(consumed(&cursor, LimitKind::ResultUnits), 0);
    (denial.event, consumed(&cursor, LimitKind::WorkUnits))
}

#[test]
#[trace("FR-418-AC-2")]
fn one_work_unit_short_denies_the_last_block_with_every_earlier_one_paid() {
    let (event, paid_work) = denied_at(64);
    assert_eq!(
        event.kind,
        EventKind::BulkCompute(BulkPhase::MultiplyFinish)
    );
    assert_eq!(event.stream_ordinal, 65);
    assert_eq!(paid_work, 64);
}

#[test]
#[trace("FR-418-AC-2")]
fn the_block_order_is_numerator_then_denominator() {
    // The numerator's last step is (3,1): its last block, ordinal 32, is a
    // finish block, and ordinal 33 starts the denominator's first step.
    let (event, paid_work) = denied_at(31);
    assert_eq!(
        event.kind,
        EventKind::BulkCompute(BulkPhase::MultiplyFinish)
    );
    assert_eq!((event.stream_ordinal, event.phase_block), (32, Some(0)));
    assert_eq!(paid_work, 31);

    let (event, paid_work) = denied_at(32);
    assert_eq!(
        event.kind,
        EventKind::BulkCapacity(BulkPhase::MultiplyCapacity)
    );
    assert_eq!((event.stream_ordinal, event.phase_block), (33, Some(0)));
    assert_eq!(paid_work, 32);

    // The denominator's step (22,22) is its seventh: capacity 57, init 58,
    // cross blocks 59 and 60 (X = 484 > 256), finish 61.
    let (event, paid_work) = denied_at(59);
    assert_eq!(
        event.kind,
        EventKind::BulkCompute(BulkPhase::MultiplyCrossProduct)
    );
    assert_eq!((event.stream_ordinal, event.phase_block), (60, Some(1)));
    assert_eq!(paid_work, 59);
}

#[test]
#[trace("FR-418-AC-2")]
fn the_size_gate_is_exact_and_one_short_denies_before_any_work() {
    let base = paired_power();
    let mut exact = limits(65);
    exact.integer_bits = 1_440;
    let (result, _) = pow(&base, 45, None, exact, 66);
    assert!(
        result.is_ok(),
        "the larger part, not the sum 1512, is gated"
    );

    let mut short = limits(65);
    short.integer_bits = 1_439;
    let (result, mut account) = pow(&base, 45, None, short, 66);
    let Err(RationalPowV2Error::Preflight(PreflightStop::Denied(denial))) = result else {
        panic!("one bit short is denied by the size gate");
    };
    assert_eq!(denial.denied.counter, Counter::Size(LimitKind::IntegerBits));
    assert_eq!(denial.denied.next, 1_440);
    assert_eq!(
        paid(&mut account),
        Paid {
            work: 0,
            results: 0,
            bits: 0,
            occurrences: 0,
            pending: 0,
        }
    );
}

#[test]
#[trace("FR-418-AC-2")]
fn a_huge_exponent_is_denied_at_the_size_gate_before_any_allocation() {
    let base = rational(3, 2);
    let mut small = limits(u64::MAX);
    small.integer_bits = 1_000_000;
    let mut account = account(small);
    let huge = integer(1 << 60);
    let result = evaluate_rational_pow_unretained_v2(
        &base,
        &huge,
        None,
        &mut account.cursor(),
        owner(1),
        &mut Unlimited,
    );
    assert!(matches!(
        result,
        Err(RationalPowV2Error::Preflight(PreflightStop::Denied(_)))
    ));
    assert_eq!(paid(&mut account).work, 0);
    assert_eq!(paid(&mut account).pending, 0);

    // An exponent past 64 bits has no representable envelope.
    let beyond = Integer::from_big(num_bigint::BigInt::from(1) << 100_usize);
    assert_eq!(
        rational_pow_unretained_v2_grants(&base, &beyond),
        Err(RationalPowV2Error::SizeOverflow)
    );
    assert_eq!(
        rational_pow_unretained_v2_grants(&base, &huge),
        Err(RationalPowV2Error::SizeOverflow)
    );
}

#[test]
#[trace("FR-418-AC-2")]
fn a_wrong_owner_ordinal_stops_the_last_grant_as_invalid() {
    let (result, mut account) = pow(&rational(2, 3), 5, None, limits(0), 2);
    assert!(matches!(
        result,
        Err(RationalPowV2Error::Preflight(PreflightStop::Invalid(_)))
    ));
    assert_eq!(paid(&mut account).pending, 0);
}

#[test]
#[trace("FR-418-AC-2")]
fn a_domain_refusal_comes_after_every_grant_and_inside_completes() {
    let narrow = RationalDomain::new(
        IntegerInterval::new(integer(0), integer(10)).unwrap(),
        IntegerInterval::new(integer(1), integer(10)).unwrap(),
    )
    .unwrap();
    // 32/243 is outside the narrow domain: the one gate is paid, no result.
    let (result, mut account) = pow(&rational(2, 3), 5, Some(&narrow), limits(0), 1);
    assert!(matches!(
        result.unwrap(),
        Outcome::Refused(Refusal::RationalOutOfDomain { .. })
    ));
    assert_eq!(paid(&mut account), expected(0, 8, 1));

    // The bulk pair is refused after all 65 grants.
    let (result, mut account) = pow(&paired_power(), 45, Some(&narrow), limits(65), 66);
    assert!(matches!(
        result.unwrap(),
        Outcome::Refused(Refusal::RationalOutOfDomain { .. })
    ));
    assert_eq!(paid(&mut account), expected(65, 1_440, 66));

    let wide = RationalDomain::new(
        IntegerInterval::new(integer(0), integer(100)).unwrap(),
        IntegerInterval::new(integer(1), integer(1_000)).unwrap(),
    )
    .unwrap();
    let (result, _) = pow(&rational(2, 3), 5, Some(&wide), limits(0), 1);
    assert_eq!(completed(result.unwrap()), rational(32, 243));
}

#[test]
#[trace("FR-418-AC-2")]
fn a_pre_cancelled_power_stops_before_planning_with_nothing_consumed() {
    let cancel = Cancel::new();
    cancel.cancel(CancelCause::Deadline);
    let mut account = account(limits(65)).with_cancel(cancel);
    let result = evaluate_rational_pow_unretained_v2(
        &paired_power(),
        &integer(45),
        None,
        &mut account.cursor(),
        owner(66),
        &mut Unlimited,
    );
    let Err(RationalPowV2Error::Preflight(PreflightStop::Cancelled(status))) = result else {
        panic!("a cancelled cursor stops before any grant");
    };
    assert_eq!(status.cause, CancelCause::Deadline);
    assert_eq!(
        paid(&mut account),
        Paid {
            work: 0,
            results: 0,
            bits: 0,
            occurrences: 0,
            pending: 0,
        }
    );
}

/// The owner retains its value once at its pending result-retention event.
fn owner_retains(cursor: &mut Cursor<'_>, next_ordinal: u64) {
    let pending = cursor.pending().clone();
    assert_eq!(pending.kind, EventKind::ResultRetention);
    let PreflightOutcome::Ready(token) = cursor.preflight(GrantRequest {
        event: pending,
        next_pending: event(EventKind::Span, next_ordinal),
        work: 0,
        results: 1,
        projection: 0,
        sizes: Vec::new(),
    }) else {
        panic!("the owner's retention preflights");
    };
    assert!(matches!(cursor.commit(token), AdmissionResult::Granted(_)));
}

#[test]
#[trace("FR-418-AC-2")]
fn a_power_then_a_multiply_then_one_owner_retention_consume_one_result() {
    // (2/3)^5 = 32/243 at ordinal 0 with one grant, then times 3/2 on the same
    // cursor, then the owner's single retention: R = 1 and the value 16/81.
    let power_base = rational(2, 3);
    let factor = rational(3, 2);
    let after_power = rational_pow_unretained_v2_grants(&power_base, &integer(5)).unwrap();
    assert_eq!(after_power, 1);
    let mut account = account(limits(u64::MAX));
    let cursor = &mut account.cursor();
    let power = completed(
        evaluate_rational_pow_unretained_v2(
            &power_base,
            &integer(5),
            None,
            cursor,
            owner(after_power),
            &mut Unlimited,
        )
        .unwrap(),
    );
    assert_eq!(consumed(cursor, LimitKind::ResultUnits), 0);
    let multiply = RationalArithmetic::Multiply(&power, &factor);
    let multiply_grants = rational_arithmetic_unretained_v2_grants(multiply).unwrap();
    let product = completed(
        evaluate_rational_arithmetic_unretained_v2(
            multiply,
            None,
            cursor,
            owner(after_power + multiply_grants),
            &mut Unlimited,
        )
        .unwrap(),
    );
    assert_eq!(product, rational(16, 81));
    assert_eq!(consumed(cursor, LimitKind::ResultUnits), 0);
    owner_retains(cursor, after_power + multiply_grants + 1);
    assert_eq!(consumed(cursor, LimitKind::ResultUnits), 1);
}

/// How a funded run treats its requests.
#[derive(Clone)]
enum Policy {
    Accept,
    RefuseAt(usize),
    CancelAt(usize, Cancel),
}

struct Run {
    result: Result<Outcome<Rational>, V2Funded<&'static str, RationalPowV2Error>>,
    requests: Vec<ValueFundingRequest>,
    paid: Paid,
}

fn funded_run(base: &Rational, exponent: i64, after: u64, policy: &Policy) -> Run {
    let mut account = account(limits(u64::MAX));
    if let Policy::CancelAt(_, cancel) = policy {
        account = account.with_cancel(cancel.clone());
    }
    let requests = RefCell::new(Vec::new());
    let index = Cell::new(0_usize);
    let mut before = |request: ValueFundingRequest| -> Result<(), &'static str> {
        let at = index.get();
        index.set(at + 1);
        requests.borrow_mut().push(request);
        match policy {
            Policy::RefuseAt(refuse) if *refuse == at => Err("caller refused"),
            Policy::CancelAt(cancel_at, cancel) if *cancel_at == at => {
                cancel.cancel(CancelCause::Requested);
                Ok(())
            }
            _ => Ok(()),
        }
    };
    let result = evaluate_rational_pow_unretained_v2_with_funding(
        base,
        &integer(exponent),
        None,
        &mut account.cursor(),
        owner(after),
        &mut before,
    );
    Run {
        result,
        requests: requests.into_inner(),
        paid: paid(&mut account),
    }
}

/// `((2^32-1) / (2^32-2))^19`: 24 W per part, 48 W, the gate bits
/// `19 * 32 = 608`, the owner at 49.
fn funded_base() -> Rational {
    rational(FULL_LIMB, FULL_LIMB_LESS_ONE)
}

const FUNDED_AFTER: u64 = 49;

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-11")]
fn the_funded_power_equals_the_unfunded_power_with_one_native_channel() {
    let base = funded_base();
    assert_eq!(
        rational_pow_unretained_v2_grants(&base, &integer(19)),
        Ok(FUNDED_AFTER)
    );
    let accepted = funded_run(&base, 19, FUNDED_AFTER, &Policy::Accept);
    assert_eq!(
        completed(accepted.result.expect("an accepting callback completes")),
        base.pow(&integer(19)).unwrap()
    );
    assert_eq!(accepted.paid, expected(48, 608, FUNDED_AFTER));
    assert!(!accepted.requests.is_empty());
    assert!(
        accepted
            .requests
            .iter()
            .any(|request| matches!(request, ValueFundingRequest::Reserve { .. })),
        "the kernel's reservations reach the callback"
    );
    let again = funded_run(&base, 19, FUNDED_AFTER, &Policy::Accept);
    assert_eq!(again.requests, accepted.requests, "deterministic sequence");
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-11")]
fn a_refusal_at_sampled_requests_returns_the_callers_error_with_the_grants_paid() {
    let base = funded_base();
    let accepted = funded_run(&base, 19, FUNDED_AFTER, &Policy::Accept);
    let count = accepted.requests.len();
    // The size planning's requests precede the gate: the first index after
    // which the gate is paid.
    let first_paid = (0..count)
        .find(|index| {
            funded_run(&base, 19, FUNDED_AFTER, &Policy::RefuseAt(*index))
                .paid
                .bits
                > 0
        })
        .expect("kernel requests follow the size gate");
    assert!(
        first_paid > 0,
        "the planning shows requests before the gate"
    );

    for index in [0, first_paid - 1, first_paid, count / 2, count - 1] {
        let refused = funded_run(&base, 19, FUNDED_AFTER, &Policy::RefuseAt(index));
        assert!(
            matches!(refused.result, Err(V2Funded::Funding("caller refused"))),
            "refusal at request {index} of {count}"
        );
        assert_eq!(refused.requests[..], accepted.requests[..=index]);
        let expected_paid = if index < first_paid {
            Paid {
                work: 0,
                results: 0,
                bits: 0,
                occurrences: 0,
                pending: 0,
            }
        } else {
            // Every grant precedes the kernel, so a kernel refusal leaves all
            // 48 W and the gate paid and the cursor at the owner.
            expected(48, 608, FUNDED_AFTER)
        };
        assert_eq!(refused.paid, expected_paid, "paid at {index}");
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn cancellation_during_planning_pays_nothing_and_in_the_kernel_keeps_the_grants() {
    let base = funded_base();
    let cancel = Cancel::new();
    let early = funded_run(&base, 19, FUNDED_AFTER, &Policy::CancelAt(0, cancel));
    assert!(matches!(
        early.result,
        Err(V2Funded::Accounting(RationalPowV2Error::Preflight(
            PreflightStop::Cancelled(_)
        )))
    ));
    assert_eq!(early.paid.work, 0);
    assert_eq!(early.paid.pending, 0);

    // The first kernel request is the first one after the gate is paid; the
    // kernel then runs far more than 256 primitives and observes the cancel.
    let accepted = funded_run(&base, 19, FUNDED_AFTER, &Policy::Accept);
    let first_paid = (0..accepted.requests.len())
        .find(|index| {
            funded_run(&base, 19, FUNDED_AFTER, &Policy::RefuseAt(*index))
                .paid
                .bits
                > 0
        })
        .expect("kernel requests follow the size gate");
    let late = funded_run(
        &base,
        19,
        FUNDED_AFTER,
        &Policy::CancelAt(first_paid, Cancel::new()),
    );
    assert!(matches!(
        late.result,
        Err(V2Funded::Accounting(
            RationalPowV2Error::CancellationObserved
        ))
    ));
    assert_eq!(late.paid, expected(48, 608, FUNDED_AFTER));
}

#[test]
#[trace("FR-418-AC-2")]
fn an_overflowed_envelope_ends_at_the_callers_slot_with_the_ordinal_after_the_size_gate() {
    // 3/2 to the 2^60: the size gate is representable and unbounded here, the
    // envelope is not. The size gate is the one grant; the count of grants is
    // not representable, so the owner's slot named for ordinal 40 is used at
    // ordinal 1.
    let (result, mut account) = pow(&rational(3, 2), 1 << 60, None, limits(u64::MAX), 40);
    assert_eq!(result, Err(RationalPowV2Error::SizeOverflow));
    let cursor = account.cursor();
    assert_eq!(cursor.pending(), &owner(1));
    assert_eq!(consumed(&cursor, LimitKind::WorkUnits), 0);
    assert_eq!(consumed(&cursor, LimitKind::ValueOccurrences), 2);
}

#[test]
#[trace("FR-418-AC-2")]
fn a_pair_is_ordinary_at_exactly_256_summed_updates_and_bulk_at_257() {
    // A square of an n-limb part is one multiply of A = 2n + 1, X = n^2:
    // n^2 + 4n + 2 updates, so the squares of 12 and 6 limbs sum to
    // 194 + 62 = 256 (ordinary) and those of 13 and 4 limbs to 223 + 34 = 257
    // (bulk: one block per phase for each part, 8 W, 9 grants with the gate).
    // The numerators are 2^(32 n - 1); 3^110 has 175 bits (6 limbs) and 3^70
    // has 111 bits (4 limbs).
    let power_of_three =
        |exponent: u32| Integer::from_big(num_bigint::BigInt::from(3).pow(exponent));
    let part = |bits: usize| Integer::from_big(num_bigint::BigInt::from(1) << bits);
    let ordinary = Rational::new(part(383), power_of_three(110)).expect("coprime");
    assert_eq!(
        rational_pow_unretained_v2_grants(&ordinary, &integer(2)),
        Ok(1)
    );
    let (result, mut account) = pow(&ordinary, 2, None, limits(0), 1);
    assert_eq!(completed(result.expect("ordinary")), {
        let numerator = part(766);
        let denominator = power_of_three(220);
        Rational::new(numerator, denominator).expect("coprime")
    });
    assert_eq!(paid(&mut account).work, 0);

    let bulk = Rational::new(part(415), power_of_three(70)).expect("coprime");
    assert_eq!(rational_pow_unretained_v2_grants(&bulk, &integer(2)), Ok(9));
    let (result, mut account) = pow(&bulk, 2, None, limits(8), 9);
    assert!(result.is_ok());
    assert_eq!(paid(&mut account).work, 8);
}
