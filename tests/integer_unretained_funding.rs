// SPDX-License-Identifier: AGPL-3.0-or-later
//! Native funding of the integer entries that retain no result.
//!
//! Every native request of an operation reaches the caller's callback once,
//! in execution order and before it takes effect. A callback that accepts
//! everything leaves the same grants as the unfunded entry; a refusal returns
//! the caller's error unchanged with the grants already made paid, no value
//! and no result unit.

use std::cell::{Cell, RefCell};

use filament_exact::accounting_v2::{
    BulkPhase, Cursor, EventDescriptor, EventKind, EventLocus, PreflightStop, SelectedAccount,
};
use filament_exact::{
    evaluate_integer_arithmetic_unretained_v2,
    evaluate_integer_arithmetic_unretained_v2_with_funding,
    evaluate_integer_division_pair_unretained_v2,
    evaluate_integer_division_pair_unretained_v2_with_funding,
    evaluate_integer_division_unretained_v2, evaluate_integer_division_unretained_v2_with_funding,
    evaluate_integer_modulo_unretained_v2, evaluate_integer_modulo_unretained_v2_with_funding,
    evaluate_integer_pow10_unretained_v2, evaluate_integer_pow10_unretained_v2_with_funding,
    evaluate_integer_pow_unretained_v2, evaluate_integer_pow_unretained_v2_with_funding, Cancel,
    CancelCause, DivisionMember, DivisionProfile, DivisionV2Error, Integer, IntegerArithmetic,
    IntegerDomain, IntegerPowV2Error, IntegerV2Error, LimitKind, ScalarLimits, V2Funded,
    ValueFundingRequest,
};
use ix_trace_rs::trace;
use num_bigint::BigInt;
use num_traits::One;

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

fn bulk_start() -> EventDescriptor {
    EventDescriptor {
        kind: EventKind::BulkCapacity(BulkPhase::MultiplyCapacity),
        stream_ordinal: 0,
        phase_block: Some(0),
        locus: EventLocus::RoutePosition {
            route: 9,
            ordinal: 0,
        },
    }
}

fn owner(ordinal: u64) -> EventDescriptor {
    event(EventKind::ResultRetention, ordinal)
}

/// Descriptors for a division: the bulk blocks are named by the first two
/// kinds the operation does not compare, so every event is a plain size event.
fn stream(ordinal: u64) -> EventDescriptor {
    event(EventKind::ScalarSize, ordinal)
}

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

fn consumed(cursor: &Cursor<'_>, kind: LimitKind) -> u64 {
    cursor.snapshot().consumed(kind).expect("counter")
}

fn integer(value: i64) -> Integer {
    Integer::from(value)
}

fn power_of_two(exponent: usize) -> Integer {
    Integer::from_big(BigInt::one() << exponent)
}

/// What one run left behind: the paid counters and the pending ordinal.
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

/// How a funded run treats its requests.
#[derive(Clone)]
enum Policy {
    Accept,
    RefuseAt(usize),
    CancelAt(usize, Cancel),
}

/// One funded run: the value or failure, the requests it showed, and what it paid.
struct Run<T, X> {
    result: Result<T, V2Funded<&'static str, X>>,
    requests: Vec<ValueFundingRequest>,
    paid: Paid,
}

/// Drive `operation(cursor, before)` on a fresh account under `policy`.
fn run<T, X>(
    policy: &Policy,
    start: EventDescriptor,
    operation: impl FnOnce(
        &mut Cursor<'_>,
        &mut dyn FnMut(ValueFundingRequest) -> Result<(), &'static str>,
    ) -> Result<T, V2Funded<&'static str, X>>,
) -> Run<T, X> {
    let cancel = match policy {
        Policy::CancelAt(_, cancel) => Some(cancel.clone()),
        _ => None,
    };
    let mut account = SelectedAccount::new(limits(), start).expect("account");
    if let Some(cancel) = cancel {
        account = account.with_cancel(cancel);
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
    let result = operation(&mut account.cursor(), &mut before);
    let paid = paid(&mut account);
    Run {
        result,
        requests: requests.into_inner(),
        paid,
    }
}

/// Check one operation: the accepting run equals `unfunded`, is deterministic,
/// and a refusal at the first, a middle and the last request returns the
/// caller's error with `paid_at_refusal(index, count)` paid and no result.
fn check<T: PartialEq + core::fmt::Debug, X: core::fmt::Debug>(
    start: EventDescriptor,
    unfunded: (T, Paid),
    operation: impl Fn(
        &mut Cursor<'_>,
        &mut dyn FnMut(ValueFundingRequest) -> Result<(), &'static str>,
    ) -> Result<T, V2Funded<&'static str, X>>,
    paid_at_refusal: impl Fn(usize, usize) -> Paid,
) -> usize {
    let accepted = run(&Policy::Accept, start.clone(), &operation);
    let value = accepted
        .result
        .as_ref()
        .expect("an accepting callback completes");
    assert_eq!(*value, unfunded.0);
    assert_eq!(accepted.paid, unfunded.1);
    assert_eq!(accepted.paid.results, 0);
    let count = accepted.requests.len();
    assert!(count > 0, "the operation shows native requests");

    let again = run(&Policy::Accept, start.clone(), &operation);
    assert_eq!(again.requests, accepted.requests, "deterministic sequence");

    for index in [0, count / 2, count - 1] {
        let refused = run(&Policy::RefuseAt(index), start.clone(), &operation);
        assert!(
            matches!(refused.result, Err(V2Funded::Funding("caller refused"))),
            "refusal at request {index} of {count}"
        );
        assert_eq!(
            refused.requests.len(),
            index + 1,
            "no request after a refusal"
        );
        assert_eq!(refused.requests[..], accepted.requests[..=index]);
        assert_eq!(
            refused.paid,
            paid_at_refusal(index, count),
            "paid at {index}"
        );
        assert_eq!(refused.paid.results, 0);
    }
    count
}

/// The index of the first request after which the size gate is paid: the
/// size planning's requests precede it.
fn first_paid_index<T, X>(
    start: &EventDescriptor,
    count: usize,
    operation: &impl Fn(
        &mut Cursor<'_>,
        &mut dyn FnMut(ValueFundingRequest) -> Result<(), &'static str>,
    ) -> Result<T, V2Funded<&'static str, X>>,
) -> usize {
    (0..count)
        .find(|index| {
            run(&Policy::RefuseAt(*index), start.clone(), operation)
                .paid
                .bits
                > 0
        })
        .expect("a later request follows the size gate")
}

fn unfunded_paid<T>(value: T, account: &mut SelectedAccount) -> (T, Paid) {
    (value, paid(account))
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-11")]
fn the_funded_power_shows_planning_then_kernel_requests_once() {
    // (2^32-1)^19 is bulk: S at 0, 24 grants at 1..=24, the owner at 25.
    let base = integer(4_294_967_295);
    let exponent = integer(19);
    let mut plain = SelectedAccount::new(limits(), stream(0)).unwrap();
    let value =
        evaluate_integer_pow_unretained_v2(&base, &exponent, None, &mut plain.cursor(), owner)
            .unwrap();
    let unfunded = unfunded_paid(value, &mut plain);
    assert_eq!(unfunded.1.work, 24);
    assert_eq!(unfunded.1.pending, 25);

    let operation =
        |cursor: &mut Cursor<'_>,
         before: &mut dyn FnMut(ValueFundingRequest) -> Result<(), &'static str>| {
            evaluate_integer_pow_unretained_v2_with_funding(
                &base,
                &exponent,
                None,
                cursor,
                owner,
                &mut |request| before(request),
            )
        };
    let accepted = run(&Policy::Accept, stream(0), operation);
    let planning = first_paid_index(&stream(0), accepted.requests.len(), &operation);
    assert!(planning >= 1, "the size planning shows its work first");
    let count = check(stream(0), unfunded, operation, |index, _count| {
        // Planning requests precede the size gate: nothing is paid. A kernel
        // request follows all 24 grants.
        if index < planning {
            Paid {
                work: 0,
                results: 0,
                bits: 0,
                occurrences: 0,
                pending: 0,
            }
        } else {
            Paid {
                work: 24,
                results: 0,
                bits: 608,
                occurrences: 2,
                pending: 25,
            }
        }
    });
    assert!(count > planning);
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-11")]
fn the_funded_power_of_ten_agrees_with_the_unfunded_entry() {
    // 10^100: ordinary (its envelope is at most 256 updates): S only.
    let mut plain = SelectedAccount::new(limits(), stream(0)).unwrap();
    let value =
        evaluate_integer_pow10_unretained_v2(100, None, &mut plain.cursor(), owner).unwrap();
    assert_eq!(value, Integer::power_of_ten(100));
    let unfunded = unfunded_paid(value, &mut plain);
    assert_eq!(unfunded.1.work, 0);
    // bits(10^100) = floor(100 log2 10) + 1 = 333.
    assert_eq!((unfunded.1.bits, unfunded.1.pending), (333, 1));
    let operation =
        |cursor: &mut Cursor<'_>,
         before: &mut dyn FnMut(ValueFundingRequest) -> Result<(), &'static str>| {
            evaluate_integer_pow10_unretained_v2_with_funding(
                100,
                None,
                cursor,
                owner,
                &mut |request| before(request),
            )
        };
    let accepted = run(&Policy::Accept, stream(0), operation);
    let planning = first_paid_index(&stream(0), accepted.requests.len(), &operation);
    check(stream(0), unfunded, operation, |index, _count| {
        // The size gate is paid before the kernel runs; a kernel refusal
        // leaves it paid, and the ordinary power has no work grant.
        if index < planning {
            Paid {
                work: 0,
                results: 0,
                bits: 0,
                occurrences: 0,
                pending: 0,
            }
        } else {
            Paid {
                work: 0,
                results: 0,
                bits: 333,
                occurrences: 2,
                pending: 1,
            }
        }
    });
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-11")]
fn a_cancellation_in_the_power_callback_stops_with_the_cursor_cancelled() {
    let cancel = Cancel::new();
    let base = integer(4_294_967_295);
    let exponent = integer(19);
    let attempt = run(&Policy::CancelAt(0, cancel), stream(0), |cursor, before| {
        evaluate_integer_pow_unretained_v2_with_funding(
            &base,
            &exponent,
            None,
            cursor,
            owner,
            &mut |request| before(request),
        )
    });
    assert!(matches!(
        attempt.result,
        Err(V2Funded::Accounting(IntegerPowV2Error::Preflight(
            PreflightStop::Cancelled(_)
        )))
    ));
    assert_eq!(attempt.paid.work, 0);
    assert_eq!(attempt.paid.results, 0);
}

fn arithmetic_run<'a>(
    operation: IntegerArithmetic<'a>,
    after: u64,
) -> impl Fn(
    &mut Cursor<'_>,
    &mut dyn FnMut(ValueFundingRequest) -> Result<(), &'static str>,
) -> Result<Integer, V2Funded<&'static str, IntegerV2Error>>
       + 'a {
    move |cursor, before| {
        evaluate_integer_arithmetic_unretained_v2_with_funding(
            operation,
            None,
            cursor,
            owner(after),
            &mut |request| before(request),
        )
    }
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-11")]
fn the_funded_bulk_multiply_shows_its_buffer_and_block_requests() {
    // 2^450 squared: 15 limbs each, 31 buffer limbs, 225 cross updates: 4 W.
    // Requests: Reserve 124 bytes; InitializeInteger(0, 31) and Work 31;
    // Work 225 (one cross block); Work 31 (one finish block).
    let wide = power_of_two(450);
    let operation = IntegerArithmetic::Multiply(&wide, &wide);
    let start = bulk_start();
    let mut plain = SelectedAccount::new(limits(), start.clone()).unwrap();
    let value =
        evaluate_integer_arithmetic_unretained_v2(operation, None, &mut plain.cursor(), owner(4))
            .unwrap();
    assert_eq!(value, power_of_two(900));
    let unfunded = unfunded_paid(value, &mut plain);
    assert_eq!((unfunded.1.work, unfunded.1.pending), (4, 4));

    let accepted = run(&Policy::Accept, start.clone(), arithmetic_run(operation, 4));
    assert_eq!(
        accepted.requests,
        [
            ValueFundingRequest::Reserve { bytes: 124 },
            ValueFundingRequest::InitializeInteger {
                previous_limbs32: 0,
                initialized_limbs32: 31,
            },
            ValueFundingRequest::Work { units: 31 },
            ValueFundingRequest::Work { units: 225 },
            ValueFundingRequest::Work { units: 31 },
        ]
    );
    check(
        start.clone(),
        unfunded,
        arithmetic_run(operation, 4),
        |_index, _count| Paid {
            work: 4,
            results: 0,
            bits: 902,
            occurrences: 0,
            pending: 4,
        },
    );
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-11")]
fn the_funded_ordinary_arithmetic_pays_nothing_when_its_kernel_is_refused() {
    // 2^1000 + 5 has 32 limbs: 166 updates and 132 bytes, ordinary, so one S
    // grant that commits only after the kernel: bits 1002, no W, owner at 1.
    let (left, right) = (power_of_two(1000), integer(5));
    let operation = IntegerArithmetic::Add(&left, &right);
    let start = stream(0);
    let mut plain = SelectedAccount::new(limits(), start.clone()).unwrap();
    let value =
        evaluate_integer_arithmetic_unretained_v2(operation, None, &mut plain.cursor(), owner(1))
            .unwrap();
    let unfunded = unfunded_paid(value, &mut plain);
    assert_eq!(
        (unfunded.1.work, unfunded.1.bits, unfunded.1.pending),
        (0, 1_002, 1)
    );
    check(
        start,
        unfunded,
        arithmetic_run(operation, 1),
        |_index, _count| Paid {
            work: 0,
            results: 0,
            bits: 0,
            occurrences: 0,
            pending: 0,
        },
    );
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-11")]
fn a_cancellation_in_the_multiply_callback_is_observed_after_the_next_block() {
    let wide = power_of_two(450);
    let operation = IntegerArithmetic::Multiply(&wide, &wide);
    let start = bulk_start();
    let attempt = run(
        &Policy::CancelAt(0, Cancel::new()),
        start.clone(),
        arithmetic_run(operation, 4),
    );
    assert!(matches!(
        attempt.result,
        Err(V2Funded::Accounting(IntegerV2Error::CancellationObserved))
    ));
    assert_eq!(attempt.paid.work, 4);
    assert_eq!(attempt.paid.results, 0);
}

/// The events of a division of 2^140 by 3 after its size gate at ordinal 0:
/// two compute blocks, then size events (the domain sizes and the owner's).
fn division_next(ordinal: u64) -> EventDescriptor {
    match ordinal {
        1 | 2 => EventDescriptor {
            kind: EventKind::BulkCompute(BulkPhase::IntegerDivision),
            stream_ordinal: ordinal,
            phase_block: Some(ordinal - 1),
            locus: EventLocus::RoutePosition {
                route: 9,
                ordinal: 0,
            },
        },
        _ => stream(ordinal),
    }
}

#[test]
#[trace("FR-396-AC-11", "FR-418-AC-2", "FR-418-AC-11")]
fn the_funded_division_shows_each_kernel_request_once() {
    // 2^140 / 3: S at 0, two compute grants at 1 and 2, the domain S at 3, the
    // owner at 4.
    let (dividend, divisor) = (power_of_two(140), integer(3));
    let domain = IntegerDomain::Mathematical;
    let start = stream(0);
    let mut plain = SelectedAccount::new(limits(), start.clone()).unwrap();
    let value = evaluate_integer_division_unretained_v2(
        DivisionProfile::Floor,
        DivisionMember::Quotient,
        &dividend,
        &divisor,
        &domain,
        &mut plain.cursor(),
        division_next,
    )
    .unwrap();
    let unfunded = unfunded_paid(value, &mut plain);
    assert_eq!((unfunded.1.work, unfunded.1.pending), (2, 4));

    check(
        start,
        unfunded,
        |cursor, before| {
            evaluate_integer_division_unretained_v2_with_funding(
                DivisionProfile::Floor,
                DivisionMember::Quotient,
                &dividend,
                &divisor,
                &domain,
                cursor,
                division_next,
                &mut |request| before(request),
            )
        },
        |_index, _count| Paid {
            work: 2,
            results: 0,
            bits: 141,
            occurrences: 2,
            pending: 3,
        },
    );
}

#[test]
#[trace("FR-396-AC-11", "FR-418-AC-2", "FR-418-AC-11")]
fn the_funded_modulo_and_pair_share_the_division_kernel_requests() {
    let (dividend, divisor) = (power_of_two(140), integer(3));
    let domain = IntegerDomain::Mathematical;
    let single = run(&Policy::Accept, stream(0), |cursor, before| {
        evaluate_integer_division_unretained_v2_with_funding(
            DivisionProfile::Floor,
            DivisionMember::Quotient,
            &dividend,
            &divisor,
            &domain,
            cursor,
            division_next,
            &mut |request| before(request),
        )
    });

    let mut plain = SelectedAccount::new(limits(), stream(0)).unwrap();
    let modulus = evaluate_integer_modulo_unretained_v2(
        &dividend,
        &divisor,
        &domain,
        &mut plain.cursor(),
        division_next,
    )
    .unwrap();
    let unfunded = unfunded_paid(modulus, &mut plain);
    let count = check(
        stream(0),
        unfunded,
        |cursor, before| {
            evaluate_integer_modulo_unretained_v2_with_funding(
                &dividend,
                &divisor,
                &domain,
                cursor,
                division_next,
                &mut |request| before(request),
            )
        },
        |_index, _count| Paid {
            work: 2,
            results: 0,
            bits: 141,
            occurrences: 2,
            pending: 3,
        },
    );
    assert_eq!(count, single.requests.len(), "the same exact kernel runs");

    let mut plain = SelectedAccount::new(limits(), stream(0)).unwrap();
    let pair = evaluate_integer_division_pair_unretained_v2(
        DivisionProfile::Floor,
        &dividend,
        &divisor,
        &domain,
        &mut plain.cursor(),
        division_next,
    )
    .unwrap();
    let unfunded = unfunded_paid(pair, &mut plain);
    assert_eq!((unfunded.1.work, unfunded.1.pending), (2, 5));
    let count = check(
        stream(0),
        unfunded,
        |cursor, before| {
            evaluate_integer_division_pair_unretained_v2_with_funding(
                DivisionProfile::Floor,
                &dividend,
                &divisor,
                &domain,
                cursor,
                division_next,
                &mut |request| before(request),
            )
        },
        |_index, _count| Paid {
            work: 2,
            results: 0,
            bits: 141,
            occurrences: 2,
            pending: 3,
        },
    );
    assert_eq!(
        count,
        single.requests.len(),
        "one kernel serves both members"
    );
}

#[test]
#[trace("FR-396-AC-11", "FR-418-AC-2", "FR-418-AC-11")]
fn a_cancellation_in_the_division_callback_stops_at_the_domain_size() {
    let (dividend, divisor) = (power_of_two(140), integer(3));
    let domain = IntegerDomain::Mathematical;
    let attempt = run(
        &Policy::CancelAt(0, Cancel::new()),
        stream(0),
        |cursor, before| {
            evaluate_integer_division_unretained_v2_with_funding(
                DivisionProfile::Floor,
                DivisionMember::Quotient,
                &dividend,
                &divisor,
                &domain,
                cursor,
                division_next,
                &mut |request| before(request),
            )
        },
    );
    assert!(matches!(
        attempt.result,
        Err(V2Funded::Accounting(DivisionV2Error::Preflight(
            PreflightStop::Cancelled(_)
        )))
    ));
    assert_eq!(attempt.paid.work, 2);
    assert_eq!(attempt.paid.results, 0);
}
