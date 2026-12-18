// SPDX-License-Identifier: AGPL-3.0-or-later
//! The decimal digit census and the exact copy of an integer on the cursor.
//!
//! Every count is derived by hand from the schedule rules in the entries'
//! documentation, not read from the implementation. For a value of `b` bits
//! with `l = ceil(b / 32)` limbs and top limb of `t` bits, the census work
//! envelope is `2 + 2 l + ceil(30103 (l t + 16 l (l - 1)) / 900000)` and its
//! chunk storage `4 ceil((floor(b 30103 / 100000) + 1) / 9)` bytes; a copy
//! reserves `4 l` bytes.

use std::cell::{Cell, RefCell};

use filament_exact::accounting_v2::{
    AdmissionResult, BulkPhase, Counter, Cursor, EventDescriptor, EventKind, EventLocus,
    PreflightStop, SelectedAccount,
};
use filament_exact::{
    copy_value_v2_with_funding, integer_decimal_digits_v2, integer_decimal_digits_v2_with_funding,
    reserve_integer_copy_v2, reserve_integer_copy_v2_with_funding, Cancel, CancelCause, Integer,
    IntegerCopyV2Schedule, IntegerDecimalDigitsV2Schedule, IntegerReserveError, IntegerSeamV2Error,
    LimitKind, Reservation, ReservationDenied, ScalarLimits, V2Funded, Value, ValueFundingRequest,
};
use ix_trace_rs::trace;
use num_bigint::BigInt;
use num_traits::{One, Pow};

fn size_event(ordinal: u64) -> EventDescriptor {
    EventDescriptor {
        kind: EventKind::ScalarSize,
        stream_ordinal: ordinal,
        phase_block: None,
        locus: EventLocus::RoutePosition {
            route: 9,
            ordinal: 0,
        },
    }
}

/// The owner's next event, of a kind the entries never compare.
fn owner(ordinal: u64) -> EventDescriptor {
    EventDescriptor {
        kind: EventKind::ResultRetention,
        ..size_event(ordinal)
    }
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

fn account(limits: ScalarLimits) -> SelectedAccount {
    SelectedAccount::new(limits, size_event(0)).expect("a size event opens an account")
}

fn consumed(cursor: &Cursor<'_>, kind: LimitKind) -> u64 {
    cursor.snapshot().consumed(kind).expect("counter")
}

fn ten_to(exponent: u32) -> Integer {
    Integer::from_big(BigInt::from(10).pow(exponent))
}

fn power_of_two(exponent: usize) -> Integer {
    Integer::from_big(BigInt::one() << exponent)
}

/// What a run left behind: W, R, IntegerBits, DecimalDigits and the pending ordinal.
#[derive(Debug, Eq, PartialEq)]
struct Paid {
    work: u64,
    results: u64,
    bits: u64,
    digits: u64,
    pending: u64,
}

fn paid(account: &mut SelectedAccount) -> Paid {
    let cursor = account.cursor();
    Paid {
        work: consumed(&cursor, LimitKind::WorkUnits),
        results: consumed(&cursor, LimitKind::ResultUnits),
        bits: consumed(&cursor, LimitKind::IntegerBits),
        digits: consumed(&cursor, LimitKind::DecimalDigits),
        pending: cursor.pending().stream_ordinal,
    }
}

fn census(
    value: &Integer,
    after: u64,
    limits: ScalarLimits,
) -> (Result<u64, IntegerSeamV2Error>, Paid) {
    let mut account = account(limits);
    let result = integer_decimal_digits_v2(value, &mut account.cursor(), |ordinal| {
        assert_eq!(ordinal, after, "the owner's event follows the last grant");
        owner(ordinal)
    });
    (result, paid(&mut account))
}

#[test]
#[trace("FR-418-AC-2")]
fn a_small_census_is_two_size_grants_and_no_work() {
    // 5: 3 bits, 1 limb of 3 bits: work envelope 2 + 2 + ceil(30103 * 3 / 900000) = 5,
    // storage 4 bytes: ordinary. Grants S(3 bits), S(1 digit); owner at 2.
    let (digits, paid) = census(&Integer::from(5_i64), 2, limits());
    assert_eq!(digits, Ok(1));
    assert_eq!(
        paid,
        Paid {
            work: 0,
            results: 0,
            bits: 3,
            digits: 1,
            pending: 2
        }
    );
    // 12345678901234567890: 64 bits, 20 digits.
    let (digits, paid) = census(&Integer::from(12_345_678_901_234_567_890_u64), 2, limits());
    assert_eq!(digits, Ok(20));
    assert_eq!((paid.bits, paid.digits, paid.work), (64, 20, 0));
    // Zero is one digit and one bit.
    let (digits, paid) = census(&Integer::from(0_i64), 2, limits());
    assert_eq!(digits, Ok(1));
    assert_eq!(
        (paid.bits, paid.digits, paid.work, paid.results),
        (1, 1, 0, 0)
    );
    // The sign is not counted: -(10^50) has 51 digits and 167 bits.
    let (digits, paid) = census(&ten_to(50).neg(), 2, limits());
    assert_eq!(digits, Ok(51));
    assert_eq!((paid.bits, paid.digits), (167, 51));
}

#[test]
#[trace("FR-418-AC-2")]
fn a_bulk_census_grants_the_compute_blocks_before_the_conversion() {
    // 10^1000: 3322 bits, l = 104, t = 26: work envelope 6034 = 24 blocks;
    // storage 4 * ceil(1001 / 9) = 448 bytes: bulk, so one capacity block
    // (one per started 512 bytes whenever the schedule is bulk).
    // Grants 1 + 1 + 24 + 1 = 27; the owner is at ordinal 27.
    let value = ten_to(1000);
    let schedule = IntegerDecimalDigitsV2Schedule::of(&value).unwrap();
    assert_eq!(
        (
            schedule.bits,
            schedule.capacity_blocks,
            schedule.compute_blocks
        ),
        (3_322, 1, 24)
    );
    assert_eq!((schedule.work_grants(), schedule.grants()), (25, 27));
    let (digits, paid) = census(&value, 27, limits());
    assert_eq!(digits, Ok(1_001));
    assert_eq!(
        paid,
        Paid {
            work: 25,
            results: 0,
            bits: 3_322,
            digits: 1_001,
            pending: 27
        }
    );
}

#[test]
#[trace("FR-418-AC-2")]
fn the_census_is_ordinary_at_exactly_256_updates_and_bulk_at_257() {
    // 2^622 has 623 bits: l = 20, t = 15, prefix 6,380, chunk sum 214, work
    // envelope 2 + 2 * 20 + 214 = 256 updates over 84 bytes: ordinary.
    // 2^623 has 624 bits: l = 20, t = 16, prefix 6,400, chunk sum 215, work envelope
    // 257 over 84 bytes: bulk,
    // one capacity block and ceil(257 / 256) = 2 compute blocks, 3 W.
    // The storage threshold is not reachable alone: 512 bytes is a work
    // envelope of 7,839, so the bytes of a census never decide its schedule.
    let ordinary = power_of_two(622);
    let schedule = IntegerDecimalDigitsV2Schedule::of(&ordinary).unwrap();
    assert_eq!(
        (
            schedule.bits,
            schedule.capacity_blocks,
            schedule.compute_blocks
        ),
        (623, 0, 0)
    );
    let (digits, paid) = census(&ordinary, 2, limits());
    assert_eq!(digits, Ok(188));
    assert_eq!(
        (paid.work, paid.bits, paid.digits, paid.pending),
        (0, 623, 188, 2)
    );

    let bulk = power_of_two(623);
    let schedule = IntegerDecimalDigitsV2Schedule::of(&bulk).unwrap();
    assert_eq!(
        (
            schedule.bits,
            schedule.capacity_blocks,
            schedule.compute_blocks
        ),
        (624, 1, 2)
    );
    let (digits, paid) = census(&bulk, 5, limits());
    assert_eq!(digits, Ok(188));
    assert_eq!(
        (paid.work, paid.bits, paid.digits, paid.pending),
        (3, 624, 188, 5)
    );
}

#[test]
#[trace("FR-418-AC-2")]
fn a_large_census_also_grants_capacity_blocks() {
    // 10^2000: 6644 bits, work envelope 23600 = 93 blocks; storage
    // 4 * ceil(2001 / 9) = 892 bytes = 2 capacity blocks. Grants 97.
    let value = ten_to(2000);
    let schedule = IntegerDecimalDigitsV2Schedule::of(&value).unwrap();
    assert_eq!(
        (
            schedule.bits,
            schedule.capacity_blocks,
            schedule.compute_blocks
        ),
        (6_644, 2, 93)
    );
    let (digits, paid) = census(&value, 97, limits());
    assert_eq!(digits, Ok(2_001));
    assert_eq!((paid.work, paid.results, paid.pending), (95, 0, 97));
}

#[test]
#[trace("FR-418-AC-2")]
fn the_census_work_never_exceeds_the_granted_blocks_and_agrees_with_the_reference() {
    for value in [
        Integer::from(0_i64),
        Integer::from(9_i64),
        Integer::from(i64::MAX),
        power_of_two(127),
        power_of_two(128),
        ten_to(9),
        ten_to(77),
        ten_to(1000),
        power_of_two(4096).neg(),
    ] {
        let schedule = IntegerDecimalDigitsV2Schedule::of(&value).unwrap();
        let mut account = account(limits());
        let units = Cell::new(0_u64);
        let digits = integer_decimal_digits_v2_with_funding::<()>(
            &value,
            &mut account.cursor(),
            owner,
            &mut |request| {
                if let ValueFundingRequest::Work { units: more } = request {
                    units.set(units.get() + more);
                }
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(digits, value.decimal_digits());
        let granted = if schedule.work_grants() == 0 {
            256
        } else {
            schedule.compute_blocks * 256
        };
        assert!(
            units.get() <= granted,
            "{} updates exceed {granted}",
            units.get()
        );
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn the_size_gate_precedes_work_and_the_digit_gate_follows_it() {
    let value = ten_to(1000);
    let mut exact = limits();
    exact.integer_bits = 3_322;
    exact.decimal_digits = 1_001;
    exact.work_units = 25;
    assert_eq!(census(&value, 27, exact).0, Ok(1_001));

    // One bit short: denied by the first grant, nothing paid.
    let mut short = exact;
    short.integer_bits = 3_321;
    let mut account = account(short);
    let failure = integer_decimal_digits_v2(&value, &mut account.cursor(), owner);
    let Err(IntegerSeamV2Error::Preflight(PreflightStop::Denied(denial))) = failure else {
        panic!("one bit short is denied by the size gate");
    };
    assert_eq!(denial.denied.counter, Counter::Size(LimitKind::IntegerBits));
    assert_eq!(denial.denied.next, 3_322);
    assert_eq!(
        paid(&mut account),
        Paid {
            work: 0,
            results: 0,
            bits: 0,
            digits: 0,
            pending: 0
        }
    );

    // One work unit short: the 24th compute block is denied; 24 W are paid.
    let mut short = exact;
    short.work_units = 24;
    let mut account = self::account(short);
    let failure = integer_decimal_digits_v2(&value, &mut account.cursor(), owner);
    let Err(IntegerSeamV2Error::Admission(AdmissionResult::Denied(denial))) = failure else {
        panic!("24 W cannot pay 25 blocks");
    };
    assert_eq!(denial.denied.counter, Counter::Work);
    assert_eq!(
        denial.event.kind,
        EventKind::BulkCompute(BulkPhase::IntegerDecimal)
    );
    assert_eq!(denial.event.stream_ordinal, 25);
    assert_eq!(paid(&mut account).work, 24);

    // One digit short: the conversion ran, its grants stay paid, no count.
    let mut short = exact;
    short.decimal_digits = 1_000;
    let mut account = self::account(short);
    let failure = integer_decimal_digits_v2(&value, &mut account.cursor(), owner);
    let Err(IntegerSeamV2Error::Preflight(PreflightStop::Denied(denial))) = failure else {
        panic!("one digit short is denied by the digit gate");
    };
    assert_eq!(
        denial.denied.counter,
        Counter::Size(LimitKind::DecimalDigits)
    );
    assert_eq!(denial.denied.next, 1_001);
    assert_eq!(
        paid(&mut account),
        Paid {
            work: 25,
            results: 0,
            bits: 3_322,
            digits: 0,
            pending: 26
        }
    );
}

#[test]
#[trace("FR-418-AC-2")]
fn a_cancelled_cursor_stops_the_census_and_the_copy_before_planning() {
    let cancel = Cancel::new();
    cancel.cancel(CancelCause::Deadline);
    let mut account = account(limits()).with_cancel(cancel);
    let mut requested = false;
    let failure = integer_decimal_digits_v2(&ten_to(1000), &mut account.cursor(), |ordinal| {
        requested = true;
        owner(ordinal)
    });
    let Err(IntegerSeamV2Error::Preflight(PreflightStop::Cancelled(status))) = failure else {
        panic!("a cancelled cursor stops before any grant");
    };
    assert_eq!(status.cause, CancelCause::Deadline);
    let copied = reserve_integer_copy_v2(
        &ten_to(1000),
        &mut account.cursor(),
        |ordinal| {
            requested = true;
            owner(ordinal)
        },
        &mut Permit,
    );
    assert!(matches!(
        copied,
        Err(IntegerSeamV2Error::Preflight(PreflightStop::Cancelled(_)))
    ));
    assert!(!requested, "the owner's descriptor is not requested");
    assert_eq!(
        paid(&mut account),
        Paid {
            work: 0,
            results: 0,
            bits: 0,
            digits: 0,
            pending: 0
        }
    );
}

#[test]
#[trace("FR-418-AC-2")]
fn the_pending_kind_is_not_compared_and_a_wrong_ordinal_is_refused() {
    let mut account = SelectedAccount::new(
        limits(),
        EventDescriptor {
            kind: EventKind::ResultRetention,
            ..size_event(0)
        },
    )
    .unwrap();
    assert_eq!(
        integer_decimal_digits_v2(&Integer::from(7_i64), &mut account.cursor(), owner),
        Ok(1)
    );
    // The owner's descriptor names the wrong ordinal: the last grant's shape
    // check refuses it and the digit count is not returned.
    let mut account = self::account(limits());
    let failure =
        integer_decimal_digits_v2(&Integer::from(7_i64), &mut account.cursor(), |_| owner(7));
    assert!(matches!(
        failure,
        Err(IntegerSeamV2Error::Preflight(PreflightStop::Invalid(_)))
    ));
}

/// Admits everything.
struct Permit;

impl Reservation for Permit {
    fn reserve(&mut self, _bytes: usize) -> Result<(), ReservationDenied> {
        Ok(())
    }
}

/// Records every native request and refuses `reserve` of at least `limit` bytes.
struct Recording {
    reserved: Vec<usize>,
    initialized: Vec<(usize, usize)>,
    work: u64,
    limit: usize,
}

impl Reservation for Recording {
    fn reserve(&mut self, bytes: usize) -> Result<(), ReservationDenied> {
        if bytes >= self.limit {
            return Err(ReservationDenied);
        }
        self.reserved.push(bytes);
        Ok(())
    }

    fn mechanical_work(&mut self, units: u64) -> Result<(), ReservationDenied> {
        self.work += units;
        Ok(())
    }

    fn initialize_integer(
        &mut self,
        previous_limbs32: usize,
        initialized_limbs32: usize,
    ) -> Result<(), ReservationDenied> {
        self.initialized
            .push((previous_limbs32, initialized_limbs32));
        Ok(())
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn an_inline_copy_is_one_size_grant_and_reserves_no_storage() {
    let schedule = IntegerCopyV2Schedule::of(&Integer::from(5_i64)).unwrap();
    assert_eq!(
        (schedule.bits, schedule.bytes, schedule.capacity_blocks),
        (3, 0, 0)
    );
    let mut account = account(limits());
    let mut reservation = Recording {
        reserved: vec![],
        initialized: vec![],
        work: 0,
        limit: usize::MAX,
    };
    let copy = reserve_integer_copy_v2(
        &Integer::from(5_i64),
        &mut account.cursor(),
        |ordinal| {
            assert_eq!(ordinal, 1);
            owner(ordinal)
        },
        &mut reservation,
    )
    .unwrap();
    assert_eq!(copy, Integer::from(5_i64));
    assert!(reservation.reserved.is_empty());
    assert_eq!(reservation.initialized, [(0, 1)]);
    assert_eq!(reservation.work, 1);
    assert_eq!(
        paid(&mut account),
        Paid {
            work: 0,
            results: 0,
            bits: 3,
            digits: 0,
            pending: 1
        }
    );
}

#[test]
#[trace("FR-418-AC-2")]
fn a_copy_over_512_bytes_grants_one_capacity_block_per_512_bytes() {
    // 2^200: 201 bits, 7 limbs = 28 bytes: ordinary. 2^5000: 5001 bits,
    // 157 limbs = 628 bytes: bulk by bytes, so 2 capacity blocks and
    // ceil(157 / 256) = 1 compute block: 3 W, grants 4, owner at 4.
    let small = power_of_two(200);
    assert_eq!(IntegerCopyV2Schedule::of(&small).unwrap().grants(), 1);
    let value = power_of_two(5000);
    let schedule = IntegerCopyV2Schedule::of(&value).unwrap();
    assert_eq!(
        (
            schedule.bits,
            schedule.bytes,
            schedule.updates,
            schedule.capacity_blocks,
            schedule.compute_blocks,
            schedule.grants()
        ),
        (5_001, 628, 157, 2, 1, 4)
    );
    let mut account = account(limits());
    let mut reservation = Recording {
        reserved: vec![],
        initialized: vec![],
        work: 0,
        limit: usize::MAX,
    };
    let copy = reserve_integer_copy_v2(
        &value,
        &mut account.cursor(),
        |ordinal| {
            assert_eq!(ordinal, 4);
            owner(ordinal)
        },
        &mut reservation,
    )
    .unwrap();
    assert_eq!(copy, value);
    assert_eq!(
        reservation.reserved,
        [628],
        "the allocation goes through the reservation"
    );
    assert_eq!(reservation.initialized, [(0, 157)]);
    assert_eq!(reservation.work, 157);
    assert_eq!(
        paid(&mut account),
        Paid {
            work: 3,
            results: 0,
            bits: 5_001,
            digits: 0,
            pending: 4
        }
    );
}

#[test]
#[trace("FR-418-AC-2")]
fn a_refused_copy_reservation_leaves_the_grants_paid_and_no_value() {
    let value = power_of_two(5000);
    let mut account = account(limits());
    let mut reservation = Recording {
        reserved: vec![],
        initialized: vec![],
        work: 0,
        limit: 628,
    };
    let failure = reserve_integer_copy_v2(&value, &mut account.cursor(), owner, &mut reservation);
    assert_eq!(
        failure,
        Err(IntegerSeamV2Error::Kernel(IntegerReserveError::Denied))
    );
    assert_eq!(
        paid(&mut account),
        Paid {
            work: 3,
            results: 0,
            bits: 5_001,
            digits: 0,
            pending: 4
        }
    );
}

#[test]
#[trace("FR-418-AC-2")]
fn the_copy_size_gate_is_exact_and_one_short_pays_nothing() {
    let value = power_of_two(5000);
    let mut exact = limits();
    exact.integer_bits = 5_001;
    exact.work_units = 3;
    let mut account = account(exact);
    reserve_integer_copy_v2(&value, &mut account.cursor(), owner, &mut Permit).unwrap();

    let mut short = exact;
    short.integer_bits = 5_000;
    let mut account = self::account(short);
    let failure = reserve_integer_copy_v2(&value, &mut account.cursor(), owner, &mut Permit);
    assert!(matches!(
        failure,
        Err(IntegerSeamV2Error::Preflight(PreflightStop::Denied(_)))
    ));
    assert_eq!(paid(&mut account).work, 0);

    let mut short = exact;
    short.work_units = 1;
    let mut account = self::account(short);
    let failure = reserve_integer_copy_v2(&value, &mut account.cursor(), owner, &mut Permit);
    let Err(IntegerSeamV2Error::Admission(AdmissionResult::Denied(denial))) = failure else {
        panic!("1 W cannot pay 2 capacity blocks");
    };
    assert_eq!(denial.denied.counter, Counter::Work);
    assert_eq!(
        denial.event.kind,
        EventKind::BulkCapacity(BulkPhase::IntegerCopyCapacity)
    );
    assert_eq!(denial.event.stream_ordinal, 2);
    assert_eq!(paid(&mut account).work, 1);

    // Two W pay both capacity blocks; the compute block is denied.
    let mut short = exact;
    short.work_units = 2;
    let mut account = self::account(short);
    let failure = reserve_integer_copy_v2(&value, &mut account.cursor(), owner, &mut Permit);
    let Err(IntegerSeamV2Error::Admission(AdmissionResult::Denied(denial))) = failure else {
        panic!("2 W cannot pay 2 capacity and 1 compute block");
    };
    assert_eq!(
        denial.event.kind,
        EventKind::BulkCompute(BulkPhase::IntegerCopy)
    );
    assert_eq!(denial.event.stream_ordinal, 3);
    assert_eq!(paid(&mut account).work, 2);
}

/// How a funded run treats its requests.
#[derive(Clone)]
enum Policy {
    Accept,
    RefuseAt(usize),
    CancelAt(usize),
}

struct Run<T> {
    result: Result<T, V2Funded<&'static str, IntegerSeamV2Error>>,
    requests: Vec<ValueFundingRequest>,
    paid: Paid,
}

fn run<T>(
    policy: &Policy,
    operation: impl FnOnce(
        &mut Cursor<'_>,
        &mut dyn FnMut(ValueFundingRequest) -> Result<(), &'static str>,
    ) -> Result<T, V2Funded<&'static str, IntegerSeamV2Error>>,
) -> Run<T> {
    let cancel = Cancel::new();
    let mut account = account(limits()).with_cancel(cancel.clone());
    let requests = RefCell::new(Vec::new());
    let mut before = |request: ValueFundingRequest| -> Result<(), &'static str> {
        let at = requests.borrow().len();
        requests.borrow_mut().push(request);
        match policy {
            Policy::RefuseAt(refuse) if *refuse == at => Err("caller refused"),
            Policy::CancelAt(cancel_at) if *cancel_at == at => {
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

/// The accepting run equals `expected`, is deterministic, and a refusal at the
/// first, a middle and the last request returns the caller's error with
/// `paid_at(index)` paid, no value and no result unit.
fn check<T: PartialEq + core::fmt::Debug>(
    operation: &impl Fn(
        &mut Cursor<'_>,
        &mut dyn FnMut(ValueFundingRequest) -> Result<(), &'static str>,
    ) -> Result<T, V2Funded<&'static str, IntegerSeamV2Error>>,
    expected: (T, Paid),
    paid_at: impl Fn(usize) -> Paid,
) -> Vec<ValueFundingRequest> {
    let accepted = run(&Policy::Accept, operation);
    assert_eq!(accepted.result.as_ref().ok(), Some(&expected.0));
    assert_eq!(accepted.paid, expected.1);
    let again = run(&Policy::Accept, operation);
    assert_eq!(again.requests, accepted.requests, "deterministic sequence");
    let count = accepted.requests.len();
    assert!(count > 0);
    for index in [0, count / 2, count - 1] {
        let refused = run(&Policy::RefuseAt(index), operation);
        assert!(
            matches!(refused.result, Err(V2Funded::Funding("caller refused"))),
            "refusal at request {index} of {count}"
        );
        assert_eq!(
            refused.requests,
            accepted.requests[..=index],
            "nothing after a refusal"
        );
        assert_eq!(refused.paid, paid_at(index), "paid at {index}");
        assert_eq!(refused.paid.results, 0);
    }
    accepted.requests
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-11")]
fn the_funded_census_shows_each_conversion_request_once() {
    // 12345678901234567890 (2 limbs, 3 chunks): ordinary, so the size gate
    // is paid before the first request and the digit grant after the last.
    let value = Integer::from(12_345_678_901_234_567_890_u64);
    let operation =
        |cursor: &mut Cursor<'_>,
         before: &mut dyn FnMut(ValueFundingRequest) -> Result<(), &'static str>| {
            integer_decimal_digits_v2_with_funding(&value, cursor, owner, &mut |r| before(r))
        };
    let requests = check(
        &operation,
        (
            20,
            Paid {
                work: 0,
                results: 0,
                bits: 64,
                digits: 20,
                pending: 2,
            },
        ),
        |_| Paid {
            work: 0,
            results: 0,
            bits: 64,
            digits: 0,
            pending: 1,
        },
    );
    // Setup 1; limb 1: 1 + 0 existing + 1 new chunk (work, initialize,
    // reserve); limb 2: 1 + 1 existing + 1 new; closing 1.
    // 12345678901234567890 = 0x AB54A98CEB1F0AD2: limbs 0xAB54A98C, 0xEB1F0AD2.
    // After limb 1 (2874452364) the value has 10 digits: 2 chunks; after limb 2,
    // 20 digits: 3 chunks. Limb 1: 1 + 0 + 2; limb 2: 1 + 2 + 1.
    let work: u64 = requests
        .iter()
        .map(|request| match request {
            ValueFundingRequest::Work { units } => *units,
            _ => 0,
        })
        .sum();
    assert_eq!(work, 1 + (1 + 2) + (1 + 2 + 1) + 1);
    let reserves = requests
        .iter()
        .filter(|request| matches!(request, ValueFundingRequest::Reserve { .. }))
        .count();
    assert_eq!(reserves, 3, "one reserve per radix chunk");
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-11")]
fn the_funded_bulk_census_pays_its_blocks_before_the_first_request() {
    let value = ten_to(1000);
    let operation =
        |cursor: &mut Cursor<'_>,
         before: &mut dyn FnMut(ValueFundingRequest) -> Result<(), &'static str>| {
            integer_decimal_digits_v2_with_funding(&value, cursor, owner, &mut |r| before(r))
        };
    let accepted = run(&Policy::Accept, &operation);
    let count = accepted.requests.len();
    let before_conversion = Paid {
        work: 25,
        results: 0,
        bits: 3_322,
        digits: 0,
        pending: 26,
    };
    check(
        &operation,
        (
            1_001,
            Paid {
                work: 25,
                results: 0,
                bits: 3_322,
                digits: 1_001,
                pending: 27,
            },
        ),
        |_| Paid {
            ..before_conversion
        },
    );
    assert!(
        count > 1_000,
        "a thousand-digit conversion shows many requests"
    );
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-11")]
fn the_funded_copy_shows_work_initialization_and_reserve_once() {
    let value = power_of_two(5000);
    let operation =
        |cursor: &mut Cursor<'_>,
         before: &mut dyn FnMut(ValueFundingRequest) -> Result<(), &'static str>| {
            reserve_integer_copy_v2_with_funding(&value, cursor, owner, &mut |r| before(r))
        };
    let requests = check(
        &operation,
        (
            value.clone(),
            Paid {
                work: 3,
                results: 0,
                bits: 5_001,
                digits: 0,
                pending: 4,
            },
        ),
        |_| Paid {
            work: 3,
            results: 0,
            bits: 5_001,
            digits: 0,
            pending: 4,
        },
    );
    assert_eq!(
        requests,
        [
            ValueFundingRequest::Reserve { bytes: 628 },
            ValueFundingRequest::Work { units: 157 },
            ValueFundingRequest::InitializeInteger {
                previous_limbs32: 0,
                initialized_limbs32: 157,
            },
        ]
    );
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-11")]
fn a_cancellation_in_the_callback_is_observed_at_the_next_safe_point() {
    let value = power_of_two(5000);
    let attempt = run(&Policy::CancelAt(0), |cursor, before| {
        reserve_integer_copy_v2_with_funding(&value, cursor, owner, &mut |r| before(r))
    });
    assert!(matches!(
        attempt.result,
        Err(V2Funded::Accounting(
            IntegerSeamV2Error::CancellationObserved
        ))
    ));
    assert_eq!(attempt.paid.work, 3);
    assert_eq!(attempt.paid.results, 0);

    let value = ten_to(1000);
    let attempt = run(&Policy::CancelAt(0), |cursor, before| {
        integer_decimal_digits_v2_with_funding(&value, cursor, owner, &mut |r| before(r))
    });
    assert!(matches!(
        attempt.result,
        Err(V2Funded::Accounting(
            IntegerSeamV2Error::CancellationObserved
        ))
    ));
    assert_eq!(attempt.paid.digits, 0);
    assert_eq!(attempt.paid.results, 0);
}

#[test]
#[trace("FR-418-AC-2")]
fn the_same_integer_costs_the_same_w_through_both_copy_entries() {
    // (value, W by hand). 2^4095 is 128 limbs and 512 bytes: ordinary. 2^4096
    // is 129 limbs and 516 bytes: 2 capacity + 1 compute block. 2^8192 is 257
    // limbs and 1,028 bytes: 3 capacity + 2 compute blocks. An inline integer
    // writes no heap and one update.
    for (value, expected) in [
        (Integer::from(5_i64), 0),
        (power_of_two(4095), 0),
        (power_of_two(4096), 3),
        (power_of_two(8192), 5),
        (power_of_two(8192).neg(), 5),
    ] {
        let mut seam_account = account(limits());
        let seam = reserve_integer_copy_v2(&value, &mut seam_account.cursor(), owner, &mut Permit)
            .unwrap();
        assert_eq!(seam, value);

        let source = Value::Integer(value.clone());
        let mut value_account = account(limits());
        let copy = copy_value_v2_with_funding::<()>(
            &source,
            &mut value_account.cursor(),
            owner,
            &mut |_| Ok(()),
        )
        .map_err(|_| ())
        .unwrap();
        assert!(matches!(&copy, Value::Integer(copied) if *copied == value));

        let seam_work = paid(&mut seam_account).work;
        let value_work = paid(&mut value_account).work;
        assert_eq!((seam_work, value_work), (expected, expected), "{value:?}");
    }
}

#[test]
#[trace("FR-418-AC-2", "FR-418-AC-11")]
fn a_huge_integer_copy_polls_within_256_units() {
    // 100,001 limbs: 391 compute and 783 capacity blocks are scheduled, and
    // the copy writes in slices of at most 256 limbs.
    let value = power_of_two(100_001 * 32 - 1);
    let schedule = IntegerCopyV2Schedule::of(&value).unwrap();
    assert_eq!(
        (
            schedule.updates,
            schedule.capacity_blocks,
            schedule.compute_blocks
        ),
        (100_001, 782, 391)
    );
    let accepted = run(&Policy::Accept, |cursor, before| {
        reserve_integer_copy_v2_with_funding(&value, cursor, owner, &mut |r| before(r))
    });
    assert!(accepted.result.is_ok());
    let work: Vec<u64> = accepted
        .requests
        .iter()
        .filter_map(|request| match request {
            ValueFundingRequest::Work { units } => Some(*units),
            _ => None,
        })
        .collect();
    assert_eq!(work.len(), 391, "one Work per slice");
    assert!(work.iter().all(|units| *units <= 256));
    assert_eq!(work.iter().sum::<u64>(), 100_001);

    // Cancelling inside the callback of the second slice's Work stops the copy
    // at the next request: no further unit is shown.
    let attempt = run(&Policy::CancelAt(3), |cursor, before| {
        reserve_integer_copy_v2_with_funding(&value, cursor, owner, &mut |r| before(r))
    });
    assert!(matches!(
        attempt.result,
        Err(V2Funded::Accounting(
            IntegerSeamV2Error::CancellationObserved
        ))
    ));
    let shown: u64 = attempt
        .requests
        .iter()
        .filter_map(|request| match request {
            ValueFundingRequest::Work { units } => Some(*units),
            _ => None,
        })
        .sum();
    assert_eq!(shown, 512, "two slices were shown, none after the cancel");
}
