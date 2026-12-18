// SPDX-License-Identifier: AGPL-3.0-or-later
//! Native funding seam of the cursor numeric ordering: the callback's request
//! sequences, a refusal at every request index with earlier grants paid and
//! no result, the caller's error returned unchanged, and unretained orderings.

use std::cmp::Ordering;

use filament_exact::accounting_v2::{
    AdmissionResult, EventDescriptor, EventKind, EventLocus, SelectedAccount,
};
use filament_exact::{
    order_numbers_unretained_v2_first_event, order_numbers_unretained_v2_grants,
    order_numbers_unretained_v2_with_funding, order_numbers_v2_first_event,
    order_numbers_v2_with_funding, Decimal, Integer, LimitKind, OrderNumbersV2Error,
    OrderedOperands, OrderingOperator, Rational, Reservation, ReservationDenied, ScalarLimits,
    V2Funded, ValueFundingRequest,
};
use ix_trace_rs::trace;
use num_bigint::BigInt;
use num_traits::One;

/// A reservation that records every request it is asked, in the vocabulary of
/// the native funding callback.
#[derive(Default)]
struct Recording(Vec<ValueFundingRequest>);

impl Reservation for Recording {
    fn reserve(&mut self, bytes: usize) -> Result<(), ReservationDenied> {
        self.0.push(ValueFundingRequest::Reserve { bytes });
        Ok(())
    }

    fn mechanical_work(&mut self, units: u64) -> Result<(), ReservationDenied> {
        self.0.push(ValueFundingRequest::Work { units });
        Ok(())
    }

    fn initialize_integer(
        &mut self,
        previous_limbs32: usize,
        initialized_limbs32: usize,
    ) -> Result<(), ReservationDenied> {
        self.0.push(ValueFundingRequest::InitializeInteger {
            previous_limbs32,
            initialized_limbs32,
        });
        Ok(())
    }

    fn initialize_payload(
        &mut self,
        retention: filament_exact::ValueRetention,
        initialized_bytes: usize,
    ) -> Result<(), ReservationDenied> {
        self.0.push(ValueFundingRequest::InitializePayload {
            retention,
            initialized_bytes,
        });
        Ok(())
    }
}

fn event(kind: EventKind, ordinal: u64, block: Option<u64>) -> EventDescriptor {
    EventDescriptor {
        kind,
        stream_ordinal: ordinal,
        phase_block: block,
        locus: EventLocus::RoutePosition {
            route: 7,
            ordinal: 0,
        },
    }
}

fn after(ordinal: u64) -> EventDescriptor {
    event(EventKind::Span, ordinal, None)
}

fn limits(work: u64, results: u64) -> ScalarLimits {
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
        result_units: results,
        projection_bytes: u64::MAX,
    }
}

/// The request indices to refuse: the first and last few and evenly spaced
/// ones between, since every refusal reruns the operation.
fn sampled(count: usize) -> Vec<usize> {
    let mut indices: Vec<usize> = (0..count.min(6))
        .chain(count.saturating_sub(6)..count)
        .collect();
    indices.extend((0..16).map(|step| step * count / 16));
    indices.sort_unstable();
    indices.dedup();
    indices
}

fn big(value: &BigInt) -> Integer {
    Integer::from_big(value.clone())
}

fn wide() -> BigInt {
    BigInt::one() << 9999
}

fn ten_to(exponent: u32) -> BigInt {
    BigInt::from(10).pow(exponent)
}

/// One operand pair of each kind and size class.
struct Pairs {
    small_integers: (Integer, Integer),
    wide_integers: (Integer, Integer),
    small_rationals: (Rational, Rational),
    wide_rationals: (Rational, Rational),
    small_decimals: (Decimal, Decimal),
    wide_decimals: (Decimal, Decimal),
}

impl Pairs {
    fn new() -> Self {
        let rational = |n: BigInt, d: BigInt| Rational::new(big(&n), big(&d)).expect("nonzero");
        let two_to = |bits: usize| BigInt::one() << bits;
        Self {
            small_integers: (Integer::from(2_i64), Integer::from(5_i64)),
            wide_integers: (big(&wide()), big(&(wide() + 1))),
            small_rationals: (
                Rational::new(Integer::from(1_i64), Integer::from(2_i64)).expect("nonzero"),
                Rational::new(Integer::from(1_i64), Integer::from(3_i64)).expect("nonzero"),
            ),
            wide_rationals: (
                rational(two_to(512) + 1, two_to(511) + 3),
                rational(two_to(512) + 5, two_to(511) + 9),
            ),
            small_decimals: (
                Decimal::new(Integer::from(110_i64), 2),
                Decimal::new(Integer::from(11_i64), 1),
            ),
            wide_decimals: (
                Decimal::new(big(&wide()), 0),
                Decimal::new(big(&(wide() * ten_to(8) + 1)), 8),
            ),
        }
    }

    /// Every pair with its name and, hand-derived, its work units: the bulk
    /// grants (the retention adds none). The wide decimals pay the digit
    /// census of both coefficients (211 + 212) before the alignment (23).
    fn all(&self) -> [(&'static str, OrderedOperands<'_>, u64); 6] {
        [
            (
                "small integers",
                OrderedOperands::Integers(&self.small_integers.0, &self.small_integers.1),
                0,
            ),
            (
                "wide integers",
                OrderedOperands::Integers(&self.wide_integers.0, &self.wide_integers.1),
                2,
            ),
            (
                "small rationals",
                OrderedOperands::Rationals(&self.small_rationals.0, &self.small_rationals.1),
                0,
            ),
            (
                "wide rationals",
                OrderedOperands::Rationals(&self.wide_rationals.0, &self.wide_rationals.1),
                7,
            ),
            (
                "small decimals",
                OrderedOperands::Decimals(&self.small_decimals.0, &self.small_decimals.1),
                0,
            ),
            (
                "wide decimals",
                OrderedOperands::Decimals(&self.wide_decimals.0, &self.wide_decimals.1),
                446,
            ),
        ]
    }
}

/// The retaining result of `operands` with `before` refusing request `refuse`
/// (never, when `None`), with the requests seen, W and R consumed.
fn run_retained(
    operands: OrderedOperands<'_>,
    refuse: Option<usize>,
) -> (
    Result<bool, V2Funded<usize, OrderNumbersV2Error>>,
    Vec<ValueFundingRequest>,
    u64,
    u64,
) {
    let (kind, block) = order_numbers_v2_first_event(operands).expect("schedule");
    let mut account =
        SelectedAccount::new(limits(u64::MAX, u64::MAX), event(kind, 0, block)).expect("account");
    let mut cursor = account.cursor();
    let mut seen = Vec::new();
    let mut before = |request| {
        let index = seen.len();
        seen.push(request);
        if refuse == Some(index) {
            Err(index)
        } else {
            Ok(())
        }
    };
    let result = order_numbers_v2_with_funding(
        OrderingOperator::Less,
        operands,
        &mut cursor,
        after,
        &mut before,
    );
    let work = cursor.snapshot().consumed(LimitKind::WorkUnits).expect("W");
    let results = cursor
        .snapshot()
        .consumed(LimitKind::ResultUnits)
        .expect("R");
    (result, seen, work, results)
}

#[test]
#[trace("FR-418-AC-2")]
fn the_callback_sees_a_deterministic_sequence_and_accepting_it_changes_nothing() {
    let pairs = Pairs::new();
    for (name, operands, work) in pairs.all() {
        let (result, seen, consumed, results) = run_retained(operands, None);
        assert!(matches!(result, Ok(_)), "{name}");
        assert_eq!((consumed, results), (work, 1), "{name}");
        let (again, repeated, ..) = run_retained(operands, None);
        assert_eq!(again, result, "{name}");
        assert_eq!(repeated, seen, "{name}");
        let unfunded = {
            let (kind, block) = order_numbers_v2_first_event(operands).expect("schedule");
            let mut account =
                SelectedAccount::new(limits(u64::MAX, u64::MAX), event(kind, 0, block))
                    .expect("account");
            let mut cursor = account.cursor();
            filament_exact::order_numbers_v2(
                OrderingOperator::Less,
                operands,
                &mut cursor,
                after,
                &mut Recording::default(),
            )
        };
        assert_eq!(
            unfunded.expect("unfunded"),
            result.expect("funded"),
            "{name}"
        );
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn request_kinds_follow_what_each_route_funds() {
    let pairs = Pairs::new();
    let kinds = |operands| {
        let (_, seen, ..) = run_retained(operands, None);
        let count =
            |keep: fn(&ValueFundingRequest) -> bool| seen.iter().filter(|r| keep(r)).count();
        (
            count(|r| matches!(r, ValueFundingRequest::Work { .. })),
            count(|r| matches!(r, ValueFundingRequest::InitializeInteger { .. })),
            count(|r| matches!(r, ValueFundingRequest::Reserve { .. })),
        )
    };
    // Integers fund only the comparison's work.
    let (work, initialize, reserve) = kinds(OrderedOperands::Integers(
        &pairs.wide_integers.0,
        &pairs.wide_integers.1,
    ));
    assert!(work > 0);
    assert_eq!((initialize, reserve), (0, 0));
    // Decimals fund the size measurements, then the kernel's blocks: the
    // 313-limb product asks for storage.
    let (work, _, reserve) = kinds(OrderedOperands::Decimals(
        &pairs.wide_decimals.0,
        &pairs.wide_decimals.1,
    ));
    assert!(work > 0);
    assert!(reserve > 0);
    // Rationals fund the cross-product measurement and the products' storage.
    let (work, initialize, reserve) = kinds(OrderedOperands::Rationals(
        &pairs.wide_rationals.0,
        &pairs.wide_rationals.1,
    ));
    assert!(work > 0);
    assert!(initialize > 0 || reserve > 0);
}

#[test]
#[trace("FR-418-AC-2")]
fn a_refusal_at_sampled_requests_returns_the_callers_error_with_grants_paid() {
    let pairs = Pairs::new();
    for (name, operands, work) in pairs.all() {
        let (_, seen, ..) = run_retained(operands, None);
        let mut first_paid = None;
        let mut last_unpaid = None;
        for index in sampled(seen.len()) {
            let (result, requests, consumed, results) = run_retained(operands, Some(index));
            // The caller's error comes back unchanged, and nothing later runs.
            assert_eq!(result, Err(V2Funded::Funding(index)), "{name} at {index}");
            assert_eq!(requests.len(), index + 1, "{name} at {index}");
            assert_eq!(results, 0, "{name} at {index}");
            // The wide decimals pay their census (423 W) before the census
            // runs and the alignment (23 W more) before the kernel.
            let census = (name == "wide decimals").then_some(423);
            assert!(
                consumed == 0 || consumed == work || Some(consumed) == census,
                "{name} at {index}: {consumed}"
            );
            if consumed == 0 {
                last_unpaid = Some(index);
            } else {
                first_paid.get_or_insert(index);
            }
        }
        // Work is paid only once the size measurements are behind the first
        // grant, so refusals split into an unpaid prefix and a paid suffix.
        if let (Some(paid), Some(unpaid)) = (first_paid, last_unpaid) {
            assert!(unpaid < paid, "{name}");
        }
        if work > 0 {
            assert!(first_paid.is_some() || name == "wide integers", "{name}");
        }
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn a_refusal_before_the_first_grant_leaves_the_cursor_at_its_first_event() {
    let pairs = Pairs::new();
    let operands = OrderedOperands::Decimals(&pairs.wide_decimals.0, &pairs.wide_decimals.1);
    let (kind, block) = order_numbers_v2_first_event(operands).expect("schedule");
    let mut account =
        SelectedAccount::new(limits(u64::MAX, u64::MAX), event(kind, 0, block)).expect("account");
    let mut cursor = account.cursor();
    let result = order_numbers_v2_with_funding(
        OrderingOperator::Less,
        operands,
        &mut cursor,
        after,
        &mut |_| Err::<(), _>("measurement refused"),
    );
    assert_eq!(result, Err(V2Funded::Funding("measurement refused")));
    assert_eq!(cursor.pending(), &event(kind, 0, block));
    assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(0));
    assert_eq!(cursor.snapshot().consumed(LimitKind::IntegerBits), Some(0));
}

#[test]
#[trace("FR-418-AC-2")]
fn cursor_stops_stay_accounting_stops_next_to_a_funding_callback() {
    let pairs = Pairs::new();
    let operands = OrderedOperands::Decimals(&pairs.wide_decimals.0, &pairs.wide_decimals.1);
    let (kind, block) = order_numbers_v2_first_event(operands).expect("schedule");
    // One short of the 446 work units.
    let mut account = SelectedAccount::new(limits(445, 1), event(kind, 0, block)).expect("account");
    let mut cursor = account.cursor();
    let result = order_numbers_v2_with_funding(
        OrderingOperator::Less,
        operands,
        &mut cursor,
        after,
        &mut |_| Ok::<(), &str>(()),
    );
    assert!(matches!(
        result,
        Err(V2Funded::Accounting(OrderNumbersV2Error::Decimal(
            filament_exact::DecimalOrderV2Error::Admission(AdmissionResult::Denied(_))
        )))
    ));
    assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(445));
    assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
}

/// The native requests of the census of one coefficient, by the census entry.
fn census_requests(value: &Integer) -> usize {
    let mut account = SelectedAccount::new(
        limits(u64::MAX, u64::MAX),
        event(EventKind::ScalarSize, 0, None),
    )
    .expect("account");
    let mut seen = 0;
    filament_exact::integer_decimal_digits_v2_with_funding::<()>(
        value,
        &mut account.cursor(),
        after,
        &mut |_| {
            seen += 1;
            Ok(())
        },
    )
    .expect("census");
    seen
}

#[test]
#[trace("FR-418-AC-2")]
fn the_digit_census_is_paid_before_its_first_request_and_the_alignment_after_it() {
    // The funded entry shows the size measurements, then every census request
    // of both coefficients, then the alignment's. The census blocks (211 +
    // 212 W) are granted before the first census request, and the alignment
    // blocks (23 W) before the first alignment request.
    let pairs = Pairs::new();
    let operands = OrderedOperands::Decimals(&pairs.wide_decimals.0, &pairs.wide_decimals.1);
    let (_, seen, ..) = run_retained(operands, None);
    let census = census_requests(pairs.wide_decimals.0.representation().coefficient())
        + census_requests(pairs.wide_decimals.1.representation().coefficient());
    let kernel = {
        let (kind, block) = order_numbers_v2_first_event(operands).expect("schedule");
        let mut account = SelectedAccount::new(limits(u64::MAX, u64::MAX), event(kind, 0, block))
            .expect("account");
        let mut channel = Recording::default();
        filament_exact::order_numbers_v2(
            OrderingOperator::Less,
            operands,
            &mut account.cursor(),
            after,
            &mut channel,
        )
        .expect("plain");
        channel.0.len()
    };
    let measurement = seen.len() - kernel;
    assert!(measurement > 0 && kernel > census);

    // The last size measurement is refused before any grant.
    let (result, _, work, _) = run_retained(operands, Some(measurement - 1));
    assert_eq!(result, Err(V2Funded::Funding(measurement - 1)));
    assert_eq!(work, 0);
    // The first census request: the 423 census W are already paid.
    let (result, requests, work, _) = run_retained(operands, Some(measurement));
    assert_eq!(result, Err(V2Funded::Funding(measurement)));
    assert_eq!(
        requests[measurement],
        ValueFundingRequest::Work { units: 1 }
    );
    assert_eq!(work, 423);
    // The last census request: still 423.
    let (_, _, work, _) = run_retained(operands, Some(measurement + census - 1));
    assert_eq!(work, 423);
    // The first alignment request: the alignment's 23 W are paid too.
    let (result, _, work, results) = run_retained(operands, Some(measurement + census));
    assert_eq!(result, Err(V2Funded::Funding(measurement + census)));
    assert_eq!((work, results), (446, 0));
}

fn run_unretained(
    operands: OrderedOperands<'_>,
    refuse: Option<usize>,
) -> (
    Result<Ordering, V2Funded<usize, OrderNumbersV2Error>>,
    usize,
    u64,
    u64,
) {
    let (kind, block) = order_numbers_unretained_v2_first_event(operands).expect("schedule");
    let grants = order_numbers_unretained_v2_grants(operands).expect("grants");
    let mut account =
        SelectedAccount::new(limits(u64::MAX, 0), event(kind, 0, block)).expect("account");
    let mut cursor = account.cursor();
    let mut seen = 0;
    let mut before = |_| {
        let index = seen;
        seen += 1;
        if refuse == Some(index) {
            Err(index)
        } else {
            Ok(())
        }
    };
    let result =
        order_numbers_unretained_v2_with_funding(operands, &mut cursor, after(grants), &mut before);
    let work = cursor.snapshot().consumed(LimitKind::WorkUnits).expect("W");
    let results = cursor
        .snapshot()
        .consumed(LimitKind::ResultUnits)
        .expect("R");
    (result, seen, work, results)
}

#[test]
#[trace("FR-418-AC-2")]
fn unretained_funded_ordering_sees_the_retaining_requests_and_keeps_r_at_zero() {
    let pairs = Pairs::new();
    for (name, operands, work) in pairs.all() {
        let (result, requests, consumed, results) = run_unretained(operands, None);
        let ordering = result.unwrap_or_else(|error| panic!("{name}: {error:?}"));
        assert_eq!((consumed, results), (work, 0), "{name}");
        // The retaining route issues the same native requests.
        let (_, seen, ..) = run_retained(operands, None);
        assert_eq!(requests, seen.len(), "{name}");
        let _: Ordering = ordering;
        for index in sampled(requests) {
            let (result, seen, _, results) = run_unretained(operands, Some(index));
            assert_eq!(result, Err(V2Funded::Funding(index)), "{name} at {index}");
            assert_eq!(seen, index + 1, "{name} at {index}");
            assert_eq!(results, 0, "{name} at {index}");
        }
    }
}

#[test]
#[trace("FR-418-AC-2")]
fn unretained_funded_chains_retain_once_through_the_owner() {
    // Two domain predicates on one cursor, the second bulk, then the owner's
    // one retention: R is 1 in total.
    let pairs = Pairs::new();
    let first = OrderedOperands::Integers(&pairs.small_integers.0, &pairs.small_integers.1);
    let second = OrderedOperands::Decimals(&pairs.wide_decimals.0, &pairs.wide_decimals.1);
    let (kind, block) = order_numbers_unretained_v2_first_event(first).expect("schedule");
    let mut account = SelectedAccount::new(limits(446, 1), event(kind, 0, block)).expect("account");
    let mut cursor = account.cursor();
    let mut requests = 0;
    let mut before = |_| {
        requests += 1;
        Ok::<(), ()>(())
    };
    let (kind, block) = order_numbers_unretained_v2_first_event(second).expect("schedule");
    order_numbers_unretained_v2_with_funding(
        first,
        &mut cursor,
        event(kind, 1, block),
        &mut before,
    )
    .expect("first");
    order_numbers_unretained_v2_with_funding(
        second,
        &mut cursor,
        event(EventKind::ResultRetention, 447, None),
        &mut before,
    )
    .expect("second");
    assert!(requests > 0);
    assert_eq!(cursor.snapshot().consumed(LimitKind::ResultUnits), Some(0));
    assert_eq!(cursor.snapshot().consumed(LimitKind::WorkUnits), Some(446));
    assert_eq!(cursor.pending().kind, EventKind::ResultRetention);
}

#[test]
#[trace("FR-418-AC-2")]
fn one_callback_is_the_single_channel_and_sees_each_request_once() {
    let pairs = Pairs::new();
    for (name, operands, _) in pairs.all() {
        // The plain entry's reservation is its native channel: the kernel's
        // requests, in order.
        let kernel = {
            let (kind, block) = order_numbers_v2_first_event(operands).expect("schedule");
            let mut account =
                SelectedAccount::new(limits(u64::MAX, u64::MAX), event(kind, 0, block))
                    .expect("account");
            let mut cursor = account.cursor();
            let mut channel = Recording::default();
            filament_exact::order_numbers_v2(
                OrderingOperator::Less,
                operands,
                &mut cursor,
                after,
                &mut channel,
            )
            .expect("plain");
            channel.0
        };
        // The funded entry's callback is its only channel. It sees the size
        // measurements first and then the same kernel requests, each once: a
        // second copy would lengthen the suffix.
        let (_, seen, ..) = run_retained(operands, None);
        let measurement = seen.len() - kernel.len();
        assert_eq!(seen[measurement..], kernel[..], "{name}");
        // Every kind's kernel asks the channel for at least its comparison's
        // work.
        assert!(!kernel.is_empty(), "{name}");
        // A refusal of any kernel request is the caller's error, not a
        // storage or capacity stop.
        for index in measurement..seen.len() {
            if matches!(seen[index], ValueFundingRequest::Reserve { .. }) {
                let (result, ..) = run_retained(operands, Some(index));
                assert_eq!(result, Err(V2Funded::Funding(index)), "{name} at {index}");
            }
        }
    }
}
