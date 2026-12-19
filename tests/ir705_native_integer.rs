// SPDX-License-Identifier: AGPL-3.0-or-later
//! Public admitted native operations against independent BigInt and real meters.
use filament_exact::{
    evaluate_integer_arithmetic, evaluate_native_integer_arithmetic as native,
    evaluate_native_integer_non_division, evaluate_native_integer_ordering, order_numbers,
    retain_boolean, retain_boolean_with_funding, AdmittedNativeIntegerOperation, Cancel,
    CancelCause, Charge, ChargePoint, DivisionMember, DivisionProfile, InjectedDenial, Integer,
    IntegerArithmetic, IntegerInterval, LimitKind, Bounds, NativeInteger as N,
    NativeIntegerAdmissionError as Error, NativeIntegerEndpoint, NativeIntegerInterval as Range,
    NativeIntegerOperandPosition, NativeIntegerOperands as Args, NativeIntegerOperation as Op,
    NativeIntegerOperationKind as Kind, NativeIntegerPlan as Plan, OrderedOperands,
    OrderingOperator, Outcome, Refusal, ValueLimits,
};
use ix_trace_rs::trace;
use num_bigint::BigInt;
use num_traits::ToPrimitive;

const KINDS: [LimitKind; 11] = [
    LimitKind::IntegerBits,
    LimitKind::DecimalDigits,
    LimitKind::ScaleExpansion,
    LimitKind::TextInputBytes,
    LimitKind::TextScalars,
    LimitKind::NormalizedScalars,
    LimitKind::UnitEdges,
    LimitKind::ValueOccurrences,
    LimitKind::WorkUnits,
    LimitKind::ResultUnits,
    LimitKind::ProjectionBytes,
];
fn limits() -> ValueLimits {
    ValueLimits {
        integer_bits: u64::MAX,
        decimal_digits: u64::MAX,
        scale_expansion: u64::MAX,
        text_input_bytes: u64::MAX,
        text_scalars: u64::MAX,
        normalized_scalars: u64::MAX,
        unit_edges: u64::MAX,
        value_occurrences: u64::MAX,
    }
}





#[test]
#[trace("FR-384-AC-1")]
fn division_and_modulo_cannot_select_the_non_division_route() {
    let dividend = singleton(6);
    let divisor = singleton(2);
    for op in [
        Op::Divide {
            profile: DivisionProfile::Euclidean,
            member: DivisionMember::Quotient,
            dividend,
            divisor,
        },
        Op::Modulo { dividend, divisor },
    ] {
        let operation = Plan::new(op, None)
            .unwrap()
            .admit(args(Kind::Divide, 6, 2))
            .unwrap();
        assert_eq!(operation.into_non_division(), None);
    }
}
fn range(a: i128, b: i128) -> Range {
    Range::new(a, b).unwrap()
}
fn singleton(a: i128) -> Range {
    range(a, a)
}
fn operation(kind: Kind, left: Range, right: Range) -> Op {
    match kind {
        Kind::Add => Op::Add { left, right },
        Kind::Subtract => Op::Subtract { left, right },
        Kind::Multiply => Op::Multiply { left, right },
        Kind::Negate => Op::Negate { operand: left },
        Kind::Divide | Kind::Modulo => {
            unreachable!("the arithmetic tests cover the four arithmetic kinds")
        }
    }
}
fn args(kind: Kind, a: i128, b: i128) -> Args {
    if kind == Kind::Negate {
        Args::Unary { operand: N::new(a) }
    } else {
        Args::Binary {
            left: N::new(a),
            right: N::new(b),
        }
    }
}
fn admitted(kind: Kind, a: i128, b: i128, bound: Option<Range>) -> AdmittedNativeIntegerOperation {
    Plan::new(operation(kind, singleton(a), singleton(b)), bound)
        .unwrap()
        .admit(args(kind, a, b))
        .unwrap()
}
fn oracle(kind: Kind, a: &BigInt, b: &BigInt) -> BigInt {
    match kind {
        Kind::Add => a + b,
        Kind::Subtract => a - b,
        Kind::Multiply => a * b,
        Kind::Negate => -a,
        Kind::Divide | Kind::Modulo => {
            unreachable!("the arithmetic tests cover the four arithmetic kinds")
        }
    }
}
fn general(
    kind: Kind,
    a: i128,
    b: i128,
    bound: Option<Range>,
    meter: &mut Bounds,
) -> Outcome<Integer> {
    let (a, b) = (Integer::from(a), Integer::from(b));
    let bound = bound
        .map(|r| IntegerInterval::new(Integer::from(r.lower()), Integer::from(r.upper())).unwrap());
    let op = match kind {
        Kind::Add => IntegerArithmetic::Add(&a, &b),
        Kind::Subtract => IntegerArithmetic::Subtract(&a, &b),
        Kind::Multiply => IntegerArithmetic::Multiply(&a, &b),
        Kind::Negate => IntegerArithmetic::Negate(&a),
        Kind::Divide | Kind::Modulo => {
            unreachable!("the arithmetic tests cover the four arithmetic kinds")
        }
    };
    evaluate_integer_arithmetic(op, bound.as_ref(), meter, &filament_exact::StorageBudget::new(filament_exact::StorageClass::Workspace, 1 << 30))
}
fn abstract_outcome(value: Outcome<N>) -> Outcome<Integer> {
    match value {
        Outcome::Completed(v) => Outcome::Completed(v.to_integer()),
        Outcome::Stopped(filament_exact::Stop::Semantic(filament_exact::SemanticStop::Undefined(v))) => Outcome::Stopped(filament_exact::Stop::Semantic(filament_exact::SemanticStop::Undefined(v))),
        Outcome::Stopped(filament_exact::Stop::Semantic(filament_exact::SemanticStop::Refused(v))) => Outcome::Stopped(filament_exact::Stop::Semantic(filament_exact::SemanticStop::Refused(v))),
        Outcome::Incomplete(v) => Outcome::Incomplete(v),
    }
}
fn same_meter(actual: &Bounds, expected: &Bounds) {
    assert_eq!(actual.admission_count(), expected.admission_count());
    for kind in KINDS {
        assert_eq!(actual.consumed(kind), expected.consumed(kind), "{kind:?}");
    }
    {
        assert_eq!(actual.admitted_charges(), expected.admitted_charges());
        assert_eq!(
            actual.charge_log_truncated(),
            expected.charge_log_truncated()
        );
    }
}
fn set_limit(limits: &mut ValueLimits, kind: LimitKind, value: u64) {
    match kind {
        LimitKind::IntegerBits => limits.integer_bits = value,
        LimitKind::DecimalDigits => limits.decimal_digits = value,
        LimitKind::ScaleExpansion => limits.scale_expansion = value,
        LimitKind::TextInputBytes => limits.text_input_bytes = value,
        LimitKind::TextScalars => limits.text_scalars = value,
        LimitKind::NormalizedScalars => limits.normalized_scalars = value,
        LimitKind::UnitEdges => limits.unit_edges = value,
        LimitKind::ValueOccurrences => limits.value_occurrences = value,
        LimitKind::WorkUnits => limits.work_units = value,
        LimitKind::ResultUnits => limits.result_units = value,
        LimitKind::ProjectionBytes => limits.projection_bytes = value,
        LimitKind::LiveOccurrences => unreachable!("session limits are not scalar limits"),
    }
}

#[test]
#[trace("FR-384-AC-1")]
fn admission_distinguishes_shape_membership_capacity_and_general_ingress() {
    assert_eq!(
        Range::new(1, -1),
        Err(Error::ReversedInterval {
            lower: 1,
            upper: -1
        })
    );
    let above = Integer::from(i128::MAX).add(&Integer::one());
    let below = Integer::from(i128::MIN).sub(&Integer::one());
    for (interval, endpoint) in [
        (
            IntegerInterval::new(below, Integer::zero()).unwrap(),
            NativeIntegerEndpoint::Lower,
        ),
        (
            IntegerInterval::new(Integer::zero(), above).unwrap(),
            NativeIntegerEndpoint::Upper,
        ),
    ] {
        assert_eq!(
            Range::try_from(&interval),
            Err(Error::EndpointNotRepresentable { endpoint })
        );
    }
    let full = IntegerInterval::new(Integer::from(i128::MIN), Integer::from(i128::MAX)).unwrap();
    assert_eq!(Range::try_from(&full), Ok(range(i128::MIN, i128::MAX)));
    for (kind, a, b) in [
        (Kind::Add, i128::MAX, 1),
        (Kind::Subtract, i128::MIN, 1),
        (Kind::Multiply, i128::MIN, -1),
        (Kind::Negate, i128::MIN, 0),
    ] {
        assert_eq!(
            Plan::new(
                operation(kind, singleton(a), singleton(b)),
                Some(singleton(0))
            ),
            Err(Error::CapacityExceeded { operation: kind })
        );
    }
    let r = range(-3, 7);
    let plan = Plan::new(
        Op::Add {
            left: r,
            right: singleton(1),
        },
        None,
    )
    .unwrap();
    assert_eq!(plan.capacity(), range(-2, 8));
    assert_eq!(
        plan.admit(Args::Unary { operand: N::new(0) }),
        Err(Error::OperandShapeMismatch {
            operation: Kind::Add
        })
    );
    assert_eq!(
        plan.admit(args(Kind::Add, 8, 1)),
        Err(Error::OperandOutsideInterval {
            operand: NativeIntegerOperandPosition::Left,
            value: 8,
            interval: r
        })
    );
    assert_eq!(
        plan.admit(args(Kind::Add, 0, 2)),
        Err(Error::OperandOutsideInterval {
            operand: NativeIntegerOperandPosition::Right,
            value: 2,
            interval: singleton(1)
        })
    );
    assert_eq!(
        Plan::new(Op::Negate { operand: r }, None)
            .unwrap()
            .admit(args(Kind::Add, 0, 0)),
        Err(Error::OperandShapeMismatch {
            operation: Kind::Negate
        })
    );
}

#[test]
#[trace("FR-384-AC-1", "FR-384-AC-2")]
fn interval_images_and_results_match_bigint_at_extrema_and_reproducible_domains() {
    let mut domains = vec![
        range(i128::MIN, i128::MIN),
        range(i128::MAX, i128::MAX),
        range(i128::MIN, i128::MAX),
        range(-1, 1),
        range(0, 0),
        range(-3, 7),
        range(i64::MIN.into(), i64::MAX.into()),
        range(i32::MIN.into(), i32::MAX.into()),
        range(i32::MIN.into(), i32::MIN.into()),
        range(i32::MAX.into(), i32::MAX.into()),
        range(i128::from(i32::MIN) - 1, 0),
        range(0, i128::from(i32::MAX) + 1),
        range(-1, 0),
        range(0, 1),
    ];
    let mut seed = 0x4a39_b70d_f36c_1029_u128;
    for _ in 0..24 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let a = i128::from_le_bytes(seed.to_le_bytes());
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let b = i128::from_le_bytes(seed.to_le_bytes());
        domains.push(range(a.min(b), a.max(b)));
        let a = i128::from(i32::from_le_bytes(
            seed.to_le_bytes()[..4].try_into().unwrap(),
        ));
        let b = i128::from(i32::from_le_bytes(
            seed.to_le_bytes()[4..8].try_into().unwrap(),
        ));
        domains.push(range(a.min(b), a.max(b)));
    }
    for kind in [Kind::Add, Kind::Subtract, Kind::Multiply, Kind::Negate] {
        let mut successes = 0;
        for left in &domains {
            for right in &domains {
                let corners = [
                    oracle(
                        kind,
                        &BigInt::from(left.lower()),
                        &BigInt::from(right.lower()),
                    ),
                    oracle(
                        kind,
                        &BigInt::from(left.lower()),
                        &BigInt::from(right.upper()),
                    ),
                    oracle(
                        kind,
                        &BigInt::from(left.upper()),
                        &BigInt::from(right.lower()),
                    ),
                    oracle(
                        kind,
                        &BigInt::from(left.upper()),
                        &BigInt::from(right.upper()),
                    ),
                ];
                let expected_low = corners.iter().min().unwrap().to_i128();
                let expected_high = corners.iter().max().unwrap().to_i128();
                let actual = Plan::new(operation(kind, *left, *right), None);
                let supported = kind != Kind::Multiply
                    || [left.lower(), left.upper(), right.lower(), right.upper()]
                        .into_iter()
                        .all(|endpoint| (-2147483648..=2147483647).contains(&endpoint));
                if !supported {
                    assert_eq!(actual, Err(Error::CapacityExceeded { operation: kind }));
                    continue;
                }
                match (expected_low, expected_high) {
                    (Some(low), Some(high)) => {
                        let plan = actual.unwrap();
                        assert_eq!(plan.capacity(), range(low, high));
                        successes += 1;
                        for a in [
                            left.lower(),
                            left.upper(),
                            left.lower() / 2 + left.upper() / 2,
                        ] {
                            for b in [
                                right.lower(),
                                right.upper(),
                                right.lower() / 2 + right.upper() / 2,
                            ] {
                                if !left.contains(N::new(a)) || !right.contains(N::new(b)) {
                                    continue;
                                }
                                let expected = oracle(kind, &BigInt::from(a), &BigInt::from(b));
                                let got = native(
                                    plan.admit(args(kind, a, b)).unwrap(),
                                    &mut Bounds::new(limits(), filament_exact::Cancel::new()),
                                )
                                .completed()
                                .unwrap();
                                assert_eq!(BigInt::from(got.value()), expected);
                            }
                        }
                    }
                    _ => assert_eq!(actual, Err(Error::CapacityExceeded { operation: kind })),
                }
            }
        }
        assert!(successes > 0, "nonvacuous {kind:?}");
    }
}

#[test]
#[trace("FR-384-AC-1", "FR-384-AC-2", "FR-384-AC-3")]
fn multiply_capacity_checks_whole_signed32_domains_independently_of_results() {
    let full = range(i32::MIN.into(), i32::MAX.into());
    let semantic = range(i128::MIN, i128::MAX);
    let plan = Plan::new(
        Op::Multiply {
            left: full,
            right: full,
        },
        Some(semantic),
    )
    .unwrap();
    assert_eq!(
        plan.capacity(),
        range(-4611686016279904256, 4611686018427387904)
    );
    for a in [i32::MIN, -1, 0, 1, i32::MAX] {
        for b in [i32::MIN, -1, 0, 1, i32::MAX] {
            let (a, b) = (i128::from(a), i128::from(b));
            let admitted = plan.admit(args(Kind::Multiply, a, b)).unwrap();
            let mut actual = Bounds::new(limits(), filament_exact::Cancel::new());
            let mut expected = Bounds::new(limits(), filament_exact::Cancel::new());
            let result = native(admitted, &mut actual);
            assert_eq!(
                abstract_outcome(result.clone()),
                general(Kind::Multiply, a, b, Some(semantic), &mut expected)
            );
            same_meter(&actual, &expected);
            let result = result.completed().unwrap();
            assert_eq!(
                BigInt::from(result.value()),
                BigInt::from(a) * BigInt::from(b)
            );
        }
    }
    for unsupported in [
        singleton(2147483648),
        singleton(-2147483649),
        range(-2147483649, 0),
        range(0, 2147483648),
        range(i128::MIN, 0),
        range(0, i128::MAX),
    ] {
        for (left, right) in [(unsupported, singleton(0)), (singleton(0), unsupported)] {
            for domain in [None, Some(singleton(0)), Some(semantic)] {
                let actual = Bounds::new(limits(), filament_exact::Cancel::new());
                assert_eq!(
                    Plan::new(Op::Multiply { left, right }, domain),
                    Err(Error::CapacityExceeded {
                        operation: Kind::Multiply
                    })
                );
                same_meter(&actual, &Bounds::new(limits(), filament_exact::Cancel::new()));
            }
        }
    }
    // A signed-i128 semantic domain is retained even when it excludes every product.
    let domain = Some(singleton(i128::MAX));
    let mut actual = Bounds::new(limits(), filament_exact::Cancel::new());
    let mut expected = Bounds::new(limits(), filament_exact::Cancel::new());
    assert_eq!(
        abstract_outcome(native(admitted(Kind::Multiply, -1, 1, domain), &mut actual)),
        general(Kind::Multiply, -1, 1, domain, &mut expected)
    );
    same_meter(&actual, &expected);
    
}

fn formula_meter(
    kind: Kind,
    a: i128,
    b: i128,
    bound: Option<Range>,
    meter: &mut Bounds,
) -> Outcome<Integer> {
    let a_big = BigInt::from(a);
    let b_big = BigInt::from(b);
    let abits = a_big.bits().max(1);
    let bbits = if kind == Kind::Negate {
        0
    } else {
        b_big.bits().max(1)
    };
    let result = oracle(kind, &a_big, &b_big);
    let schedule = [
        Charge::new(ChargePoint::IntegerArithmeticOperands)
            .size(LimitKind::IntegerBits, abits.max(bbits))
            .size(
                LimitKind::ValueOccurrences,
                if kind == Kind::Negate { 1 } else { 2 },
            ),
        Charge::new(ChargePoint::IntegerArithmeticArithmetic).size(
            LimitKind::IntegerBits,
            match kind {
                Kind::Add | Kind::Subtract => abits.max(bbits) + 1,
                Kind::Multiply => abits + bbits,
                Kind::Negate => abits,
                Kind::Divide | Kind::Modulo => {
                    unreachable!("the arithmetic tests cover the four arithmetic kinds")
                }
            },
        ),
        Charge::new(ChargePoint::IntegerArithmeticResultRetain).results(1),
    ];
    for (index, charge) in schedule.into_iter().enumerate() {
        if index == 2 {
            if let Some(domain) = bound {
                if result < BigInt::from(domain.lower()) || result > BigInt::from(domain.upper()) {
                    return Outcome::Stopped(filament_exact::Stop::Semantic(filament_exact::SemanticStop::Refused(Refusal::IntegerOutOfDomain {
                        target: Box::new(
                            IntegerInterval::new(
                                Integer::from(domain.lower()),
                                Integer::from(domain.upper()),
                            )
                            .unwrap(),
                        ),
                    })));
                }
            }
        }
        if let Err(record) = meter.charge(charge) {
            return Outcome::Incomplete(record);
        }
    }
    Outcome::Completed(Integer::from_big(result))
}

#[test]
#[trace("FR-384-AC-3")]
fn fresh_and_cumulative_meters_match_formulas_and_general_exact_calls() {
    for kind in [Kind::Add, Kind::Subtract, Kind::Multiply, Kind::Negate] {
        let extremes = if kind == Kind::Multiply {
            [
                (i128::from(i32::MIN), i128::from(i32::MAX)),
                (i128::from(i32::MAX), 0),
            ]
        } else {
            [(i128::from(i64::MIN), i128::from(i64::MAX)), (i128::MAX, 0)]
        };
        for (a, b) in [(-23, 7), (0, 0), extremes[0], extremes[1]] {
            for bound in [None, Some(singleton(0)), Some(range(i128::MIN, i128::MAX))] {
                for limit_kind in KINDS {
                    for amount in [0, 1, 2, 3, 64, 65, 127, 128, 129, 256, u64::MAX] {
                        let mut budget = limits();
                        set_limit(&mut budget, limit_kind, amount);
                        let mut actual = Bounds::new(budget, filament_exact::Cancel::new());
                        let mut reference = Bounds::new(budget, filament_exact::Cancel::new());
                        let mut old = Bounds::new(budget, filament_exact::Cancel::new());
                        for _ in 0..2 {
                            let expected = formula_meter(kind, a, b, bound, &mut reference);
                            assert_eq!(general(kind, a, b, bound, &mut old), expected);
                            assert_eq!(
                                abstract_outcome(native(admitted(kind, a, b, bound), &mut actual)),
                                expected
                            );
                            same_meter(&actual, &reference);
                            same_meter(&actual, &old);
                        }
                    }
                }
            }
        }
    }
}





#[test]
#[trace("FR-384-AC-4")]
fn native_admission_and_multistep_success_allocate_no_general_values() {
    fn assert_copy<T: Copy>() {}
    assert_copy::<N>();
    assert_copy::<Range>();
    assert_copy::<Plan>();
    assert_copy::<AdmittedNativeIntegerOperation>();
    let mut result = None;
    // The default production Bounds has no diagnostic Vec log. With test-support
    // the log is intentional, so observe only carrier/plan/admission here.
    let allocations = allocation_counter::measure(|| {
        let input = N::new(999);
        let first = Plan::new(
            Op::Add {
                left: range(0, 1000),
                right: singleton(1),
            },
            None,
        )
        .unwrap();
        let admitted = first
            .admit(Args::Binary {
                left: input,
                right: N::new(1),
            })
            .unwrap();
        result = Some((first, admitted));
    });
    assert_eq!(allocations.count_total, 0);
    let (first, admitted) = result.unwrap();
    assert_eq!(first.capacity(), range(1, 1001));
    let mut meter = Bounds::new(limits(), filament_exact::Cancel::new());
    let mut completed = None;
    let allocations = allocation_counter::measure(|| {
        let value = native(admitted, &mut meter).completed().unwrap();
        let second = Plan::new(
            Op::Multiply {
                left: first.capacity(),
                right: singleton(-1),
            },
            None,
        )
        .unwrap();
        let value = native(
            second
                .admit(Args::Binary {
                    left: value,
                    right: N::new(-1),
                })
                .unwrap(),
            &mut meter,
        )
        .completed()
        .unwrap();
        completed = Some((
            value,
            evaluate_native_integer_ordering(OrderingOperator::Less, value, N::new(0), &mut meter),
        ));
    });
    assert_eq!(allocations.count_total, 0);
    let _ = allocations;
    assert_eq!(completed, Some((N::new(-1000), Outcome::Completed(true))));
    assert_eq!(N::new(i128::MIN).to_integer(), Integer::from(i128::MIN));
}
