// SPDX-License-Identifier: AGPL-3.0-or-later
//! Raw quantity-conversion stages retain their native order and funding owner.
use filament_exact::{
    power_of_ten_bits, power_of_ten_bits_with_funding, rational_arithmetic_bits,
    rational_arithmetic_bits_with_funding, sbits, sbits_with_funding, sdigits,
    sdigits_with_funding, Admitted, Bounds, Cancel, CancelCause, DecimalRepresentation,
    DecimalResult, DecimalType, IllTypedCause, InexactTarget, Integer, IntegerInterval, LimitKind,
    Placed, Placement, Rational, RationalArithmetic, RationalDomain, Refusal, RoundingMode,
    ValueFundingError, ValueFundingRequest, ValueLimits,
};
use ix_trace_rs::trace;

fn n(value: i64) -> Integer {
    Integer::from(value)
}
fn ratio(numerator: i64, denominator: i64) -> Rational {
    Rational::new(n(numerator), n(denominator)).unwrap()
}
fn permit(_: ValueFundingRequest) -> Result<(), usize> {
    Ok(())
}
fn target(scale: u64, mode: RoundingMode) -> DecimalType {
    DecimalType::new(n(-1_000_000), n(1_000_000), 0, scale, mode).unwrap()
}
fn funded(target: &DecimalType, value: &Rational) -> Result<DecimalResult, Refusal> {
    let placement = target.placement_with_funding(value, &mut permit).unwrap()?;
    let placed = placement.materialize_with_funding(&mut permit).unwrap()?;
    let admitted = placed.admit_with_funding(&mut permit).unwrap()?;
    Ok(admitted.retain_with_funding(&mut permit).unwrap())
}

#[trace("FR-418-AC-7", "FR-418-AC-9")]
#[test]
fn raw_exact_stages_preserve_authored_grid_normalization_and_semantic_refusal() {
    let ty = target(3, RoundingMode::Exact);
    for (value, coefficient, normalized, normalized_scale) in [
        (ratio(0, 1), 0, 0, 0),
        (ratio(1, 2), 500, 5, 1),
        (ratio(-7, 8), -875, -875, 3),
        (ratio(25, 2), 12_500, 125, 1),
    ] {
        let result = funded(&ty, &value).unwrap();
        assert_eq!(
            result.value().representation().coefficient(),
            &n(coefficient)
        );
        assert_eq!(result.value().representation().scale(), 3);
        assert_eq!(result.value().normalized().coefficient(), &n(normalized));
        assert_eq!(result.value().normalized().scale(), normalized_scale);
        assert!(result.loss().is_none());
        let legacy = ty
            .placement(&value)
            .unwrap()
            .materialize()
            .unwrap()
            .admit()
            .unwrap()
            .retain();
        assert_eq!(
            result.value().representation(),
            legacy.value().representation()
        );
    }
    for value in [ratio(1, 3), ratio(1, 16)] {
        assert!(
            matches!(funded(&ty, &value), Err(Refusal::InexactDecimal { target: InexactTarget::Decimal(target) }) if *target == ty)
        );
    }
    // Placement is exact but outside this type's normalized membership.
    let narrow = DecimalType::new(n(0), n(100), 0, 2, RoundingMode::Exact).unwrap();
    let placed = narrow
        .placement_with_funding(&ratio(7, 4), &mut permit)
        .unwrap()
        .unwrap()
        .materialize_with_funding(&mut permit)
        .unwrap()
        .unwrap();
    assert!(
        matches!(placed.admit_with_funding(&mut permit).unwrap(), Err(Refusal::DecimalOutOfDomain { target }) if *target == narrow)
    );
}

#[trace("FR-418-AC-9")]
#[test]
fn raw_rounding_preserves_independent_ties_signs_and_native_loss_provenance() {
    for (mode, positive, negative) in [
        (RoundingMode::TowardZero, 2, -2),
        (RoundingMode::TowardPositive, 3, -2),
        (RoundingMode::TowardNegative, 2, -3),
        (RoundingMode::NearestEven, 2, -2),
        (RoundingMode::NearestAway, 3, -3),
    ] {
        for (value, expected) in [(ratio(5, 2), positive), (ratio(-5, 2), negative)] {
            let ty = target(0, mode);
            let result = funded(&ty, &value).unwrap();
            assert_eq!(result.value().representation().coefficient(), &n(expected));
            let loss = result.loss().expect("a noninteger rounded at scale zero");
            assert_eq!(
                loss.exact(
                    &filament_exact::Bounds::new(
                        filament_exact::ValueLimits {
                            integer_bits: u64::MAX,
                            decimal_digits: u64::MAX,
                            scale_expansion: u64::MAX,
                            text_input_bytes: u64::MAX,
                            text_scalars: u64::MAX,
                            normalized_scalars: u64::MAX,
                            unit_edges: u64::MAX,
                            value_occurrences: u64::MAX
                        },
                        filament_exact::Cancel::new()
                    ),
                    &filament_exact::StorageBudget::new(
                        filament_exact::StorageClass::Workspace,
                        1 << 30
                    )
                )
                .unwrap(),
                value
            );
            assert_eq!(loss.rounded_coefficient(), &n(expected));
            assert_eq!(loss.rounded_scale(), 0);
            assert_eq!(loss.mode(), mode);
            let legacy = ty
                .placement(&value)
                .unwrap()
                .materialize()
                .unwrap()
                .admit()
                .unwrap()
                .retain();
            assert_eq!(result.loss(), legacy.loss());
        }
    }
    let third = funded(&target(2, RoundingMode::NearestEven), &ratio(1, 3)).unwrap();
    assert_eq!(third.value().representation().coefficient(), &n(33));
    assert_eq!(
        third
            .loss()
            .unwrap()
            .exact(
                &filament_exact::Bounds::new(
                    filament_exact::ValueLimits {
                        integer_bits: u64::MAX,
                        decimal_digits: u64::MAX,
                        scale_expansion: u64::MAX,
                        text_input_bytes: u64::MAX,
                        text_scalars: u64::MAX,
                        normalized_scalars: u64::MAX,
                        unit_edges: u64::MAX,
                        value_occurrences: u64::MAX
                    },
                    filament_exact::Cancel::new()
                ),
                &filament_exact::StorageBudget::new(
                    filament_exact::StorageClass::Workspace,
                    1 << 30
                )
            )
            .unwrap(),
        ratio(1, 3)
    );
    assert_eq!(third.loss().unwrap().rounded_scale(), 2);
}

#[trace("FR-418-AC-2", "FR-418-AC-9")]
#[test]
fn target_validation_preserves_conversion_then_bound_then_scale_order() {
    for (min, max, expected_events) in [(0, u64::MAX, 1), (u64::MAX, 0, 2)] {
        let mut events = 0;
        let result = DecimalType::new_with_funding(
            n(2),
            n(1),
            min,
            max,
            RoundingMode::Exact,
            &mut |event| {
                events += 1;
                Ok::<_, usize>(())
            },
        )
        .unwrap();
        assert_eq!(
            result.unwrap_err().cause,
            IllTypedCause::MalformedDecimalType
        );
        assert_eq!(
            events, expected_events,
            "invalid scale stops before endpoint comparison"
        );
    }
    let mut bound_events = Vec::new();
    let result =
        DecimalType::new_with_funding(n(2), n(1), 1, 0, RoundingMode::Exact, &mut |event| {
            bound_events.push(event);
            Ok::<_, usize>(())
        })
        .unwrap();
    assert_eq!(
        result.unwrap_err().cause,
        IllTypedCause::MalformedDecimalType
    );
    let mut seen = 0;
    let valid_bounds =
        DecimalType::new_with_funding(n(1), n(2), 1, 0, RoundingMode::Exact, &mut |_| {
            seen += 1;
            Ok::<_, usize>(())
        })
        .unwrap();
    assert!(valid_bounds.is_err());
    assert_eq!(
        seen,
        bound_events.len() + 1,
        "scale relation is checked only after valid bounds"
    );
    assert!(matches!(
        DecimalType::new_with_funding(n(2), n(1), 0, u64::MAX, RoundingMode::Exact, &mut |_| Err(
            "original stop"
        )),
        Err(ValueFundingError::Policy("original stop"))
    ));
    let funded =
        DecimalType::new_with_funding(n(-1), n(9), 0, 2, RoundingMode::NearestEven, &mut permit)
            .unwrap()
            .unwrap();
    assert_eq!(
        funded,
        DecimalType::new(n(-1), n(9), 0, 2, RoundingMode::NearestEven).unwrap()
    );
}

#[trace("FR-418-AC-7", "FR-418-AC-9")]
#[test]
fn integer_admission_preserves_owned_coefficient_and_success_only_domain_copy() {
    let domain = IntegerInterval::new(n(-2), n(3)).unwrap();
    for value in [-2, 0, 3] {
        let admitted = domain
            .admit_with_funding(n(value), &mut permit)
            .unwrap()
            .unwrap();
        assert_eq!(admitted.value(), &n(value));
        assert_eq!(admitted.domain(), &domain);
        assert_eq!(admitted, domain.admit(n(value)).unwrap());
    }
    for value in [-3, 4] {
        let mut initialized = 0;
        assert!(domain
            .admit_with_funding(n(value), &mut |event| {
                if matches!(event, ValueFundingRequest::InitializeInteger { .. }) {
                    initialized += 1;
                }
                Ok::<_, usize>(())
            })
            .unwrap()
            .is_err());
        assert_eq!(
            initialized, 0,
            "invalid values never copy retained endpoints"
        );
    }
    let integer = target(0, RoundingMode::NearestAway)
        .placement_with_funding(&ratio(-5, 2), &mut permit)
        .unwrap()
        .unwrap()
        .materialize_with_funding(&mut permit)
        .unwrap()
        .unwrap()
        .admit_with_funding(&mut permit)
        .unwrap()
        .unwrap()
        .into_integer()
        .unwrap();
    assert_eq!(integer.0, n(-3));
    assert_eq!(
        integer
            .1
            .unwrap()
            .exact(
                &filament_exact::Bounds::new(
                    filament_exact::ValueLimits {
                        integer_bits: u64::MAX,
                        decimal_digits: u64::MAX,
                        scale_expansion: u64::MAX,
                        text_input_bytes: u64::MAX,
                        text_scalars: u64::MAX,
                        normalized_scalars: u64::MAX,
                        unit_edges: u64::MAX,
                        value_occurrences: u64::MAX
                    },
                    filament_exact::Cancel::new()
                ),
                &filament_exact::StorageBudget::new(
                    filament_exact::StorageClass::Workspace,
                    1 << 30
                )
            )
            .unwrap(),
        ratio(-5, 2)
    );
}

#[trace("FR-418-AC-9", "FR-418-AC-11")]
#[test]
fn raw_sizing_has_independent_expected_values_and_inline_initialization_without_blocks() {
    for (value, shift, bits, digits) in [(0, 0, 1, 1), (7, 2, 10, 3), (-100, 3, 17, 6)] {
        assert_eq!(
            sbits_with_funding(&n(value), shift, &mut permit).unwrap(),
            n(bits)
        );
        assert_eq!(
            sdigits_with_funding(&n(value), shift, &mut permit).unwrap(),
            n(digits)
        );
        assert_eq!(sbits(&n(value), shift), n(bits));
        assert_eq!(sdigits(&n(value), shift), n(digits));
    }
    let mut events = Vec::with_capacity(16);
    assert_eq!(
        sbits_with_funding(&n(7), 0, &mut |event| {
            events.push(event);
            Ok::<_, usize>(())
        }),
        Ok(n(3))
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(
                event,
                ValueFundingRequest::InitializeInteger {
                    previous_limbs32: 0,
                    initialized_limbs32: 1
                }
            ))
            .count(),
        1
    );
    assert!(!events
        .iter()
        .any(|event| matches!(event, ValueFundingRequest::Reserve { .. })));
    assert_eq!(
        sbits_with_funding(&n(7), 0, &mut |event| {
            if matches!(event, ValueFundingRequest::InitializeInteger { .. }) {
                Err("sizing init")
            } else {
                Ok(())
            }
        }),
        Err(ValueFundingError::Policy("sizing init"))
    );
}

enum Stage {
    New(Integer, Integer),
    Placement(DecimalType, Rational),
    Materialize(Placement),
    Admit(Placed),
    Retain(Admitted),
    Bits(Integer),
    Digits(Integer),
    IntegerAdmit(IntegerInterval, Integer),
    RationalBits(Rational, Rational),
    PowerBits,
    Representation(DecimalRepresentation),
    IntegerTarget(IntegerInterval),
    RationalTarget(RationalDomain),
}
impl Stage {
    fn prepare(which: usize) -> Self {
        let wide = Integer::one().shifted_left(128).add(&Integer::one());
        let lower = Integer::one().shifted_left(200).neg();
        let upper = Integer::one().shifted_left(200);
        let ty = DecimalType::new(
            lower.clone(),
            upper.clone(),
            0,
            3,
            RoundingMode::NearestEven,
        )
        .unwrap();
        let value = Rational::new(wide.clone(), n(3)).unwrap();
        match which {
            0 => Self::New(lower, upper),
            1 => Self::Placement(ty, value),
            2 => Self::Materialize(ty.placement(&value).unwrap()),
            3 => Self::Admit(ty.placement(&value).unwrap().materialize().unwrap()),
            4 => Self::Retain(
                ty.placement(&value)
                    .unwrap()
                    .materialize()
                    .unwrap()
                    .admit()
                    .unwrap(),
            ),
            5 => Self::Bits(wide),
            6 => Self::Digits(wide),
            7 => Self::IntegerAdmit(IntegerInterval::new(lower, upper).unwrap(), wide),
            8 => Self::Placement(
                DecimalType::new(lower, upper, 0, 3, RoundingMode::Exact).unwrap(),
                value,
            ),
            9 => Self::Admit(
                DecimalType::new(n(0), n(1), 0, 3, RoundingMode::Exact)
                    .unwrap()
                    .placement(&Rational::from_integer(wide))
                    .unwrap()
                    .materialize()
                    .unwrap(),
            ),
            10 => Self::RationalBits(value, Rational::from_integer(n(7))),
            11 => Self::PowerBits,
            12 => Self::Representation(DecimalRepresentation::new(wide, 5)),
            13 => Self::IntegerTarget(IntegerInterval::new(lower, upper).unwrap()),
            14 => Self::RationalTarget(
                RationalDomain::new(
                    IntegerInterval::new(lower, upper).unwrap(),
                    IntegerInterval::new(n(1), wide).unwrap(),
                )
                .unwrap(),
            ),
            _ => unreachable!(),
        }
    }
    fn run<E>(
        self,
        before: &mut impl FnMut(ValueFundingRequest) -> Result<(), E>,
    ) -> Result<bool, ValueFundingError<E>> {
        let refused = match self {
            Self::New(lower, upper) => DecimalType::new_with_funding(
                lower,
                upper,
                0,
                3,
                RoundingMode::NearestEven,
                before,
            )?
            .is_err(),
            Self::Placement(ty, value) => ty.placement_with_funding(&value, before)?.is_err(),
            Self::Materialize(value) => value.materialize_with_funding(before)?.is_err(),
            Self::Admit(value) => value.admit_with_funding(before)?.is_err(),
            Self::Retain(value) => {
                value.retain_with_funding(before)?;
                false
            }
            Self::Bits(value) => {
                sbits_with_funding(&value, 3, before)?;
                false
            }
            Self::Digits(value) => {
                sdigits_with_funding(&value, 3, before)?;
                false
            }
            Self::IntegerAdmit(domain, value) => domain.admit_with_funding(value, before)?.is_err(),
            Self::RationalBits(left, right) => {
                rational_arithmetic_bits_with_funding(
                    RationalArithmetic::Add(&left, &right),
                    before,
                )?;
                false
            }
            Self::PowerBits => {
                power_of_ten_bits_with_funding(40, before)?;
                false
            }
            Self::Representation(value) => {
                let _result = value.to_rational_with_funding(&filament_exact::Bounds::new(filament_exact::ValueLimits { integer_bits: u64::MAX, decimal_digits: u64::MAX, scale_expansion: 4096, text_input_bytes: u64::MAX, text_scalars: u64::MAX, normalized_scalars: u64::MAX, unit_edges: u64::MAX, value_occurrences: u64::MAX }, filament_exact::Cancel::new()), &filament_exact::StorageBudget::new(filament_exact::StorageClass::Workspace, 1 << 30), before)?;
                false
            }
            Self::IntegerTarget(value) => {
                value.refusal_target_with_funding(before)?;
                false
            }
            Self::RationalTarget(value) => {
                value.refusal_target_with_funding(before)?;
                false
            }
        };
        Ok(refused)
    }
}

#[trace("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9", "FR-418-AC-11")]
#[test]
fn every_raw_stage_admits_each_actual_block_and_stops_at_each_event_before_action() {
    for which in 0..15 {
        let stage = Stage::prepare(which);
        let mut events = Vec::with_capacity(50_000);
        let mut result = None;
        let actual = allocation_counter::measure(|| {
            result = Some(stage.run(&mut |event| {
                assert!(events.len() < events.capacity());
                events.push(event);
                Ok::<_, usize>(())
            }));
        });
        assert_eq!(result, Some(Ok(which == 8 || which == 9)));
        assert!(!events.is_empty());
        let blocks: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                ValueFundingRequest::Reserve { bytes } if *bytes != 0 => Some(*bytes),
                _ => None,
            })
            .collect();
        assert_eq!(
            actual.count_total,
            u64::try_from(blocks.len()).unwrap(),
            "stage {which} physical block count"
        );
        assert_eq!(
            actual.bytes_total,
            u64::try_from(blocks.iter().sum::<usize>()).unwrap(),
            "stage {which} physical bytes"
        );
        for denied in 0..events.len() {
            let stage = Stage::prepare(which);
            let mut seen = 0;
            let mut stopped = None;
            let actual = allocation_counter::measure(|| {
                stopped = Some(stage.run(&mut |event| {
                    assert_eq!(event, events[seen]);
                    let at = seen;
                    seen += 1;
                    if at == denied {
                        Err(at)
                    } else {
                        Ok(())
                    }
                }));
            });
            assert_eq!(
                stopped,
                Some(Err(ValueFundingError::Policy(denied))),
                "stage {which}"
            );
            assert_eq!(seen, denied + 1, "no request follows original stop");
            let permitted: Vec<_> = events[..denied]
                .iter()
                .filter_map(|event| match event {
                    ValueFundingRequest::Reserve { bytes } if *bytes != 0 => Some(*bytes),
                    _ => None,
                })
                .collect();
            let admitted_count = u64::try_from(permitted.len()).unwrap();
            let admitted_bytes = u64::try_from(permitted.iter().sum::<usize>()).unwrap();
            // A native block permission is necessary, but a subsequent work
            // admission may still stop before its allocator is invoked.
            assert!(
                actual.count_total <= admitted_count,
                "stage {which} denied {denied}"
            );
            assert!(actual.bytes_total <= admitted_bytes, "no unadmitted block");
            if matches!(events[denied], ValueFundingRequest::Reserve { .. }) {
                assert_eq!(
                    actual.count_total, admitted_count,
                    "the denied block was not allocated"
                );
                assert_eq!(actual.bytes_total, admitted_bytes);
            }
        }
    }
}

fn limits(_work_units: u64) -> ValueLimits {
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

#[trace("FR-418-AC-9", "FR-418-AC-11")]
#[test]
fn exact_materialization_moves_its_initialized_coefficient_without_a_second_adoption() {
    let placement = target(2, RoundingMode::Exact)
        .placement(&ratio(1, 2))
        .unwrap();
    let mut events = Vec::with_capacity(8);
    let placed = placement
        .materialize_with_funding(&mut |event| {
            events.push(event);
            Ok::<_, usize>(())
        })
        .unwrap()
        .unwrap();

    let result = placed
        .admit_with_funding(&mut permit)
        .unwrap()
        .unwrap()
        .retain_with_funding(&mut permit)
        .unwrap();
    assert_eq!(result.value().representation().coefficient(), &n(50));
}

#[trace("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
#[test]
fn canonical_zero_reserved_sibling_initializes_two_inline_parts_without_a_block() {
    use filament_exact::{RationalReserveError, Reservation, ReservationDenied};
    struct InlinePolicy {
        initialized: usize,
        denied: Option<usize>,
    }
    impl Reservation for InlinePolicy {
        fn reserve(&mut self, _: usize) -> Result<(), ReservationDenied> {
            panic!("inline0/1 has no physical block")
        }
        fn initialize_integer(
            &mut self,
            previous: usize,
            limbs: usize,
        ) -> Result<(), ReservationDenied> {
            assert_eq!((previous, limbs), (0, 1));
            let at = self.initialized;
            self.initialized += 1;
            if self.denied == Some(at) {
                Err(ReservationDenied)
            } else {
                Ok(())
            }
        }
    }
    let mut policy = InlinePolicy {
        initialized: 0,
        denied: None,
    };
    let zero = Rational::new_reserved(&n(0), &n(7), &mut policy).unwrap();
    assert_eq!(zero.numerator(), &n(0));
    assert_eq!(zero.denominator(), &n(1));
    assert_eq!(policy.initialized, 2);
    for denied in 0..2 {
        let mut policy = InlinePolicy {
            initialized: 0,
            denied: Some(denied),
        };
        assert!(matches!(
            Rational::new_reserved(&n(0), &n(7), &mut policy),
            Err(RationalReserveError::Reserve(
                filament_exact::IntegerReserveError::Denied
            ))
        ));
        assert_eq!(policy.initialized, denied + 1);
    }
    let mut policy = InlinePolicy {
        initialized: 0,
        denied: Some(0),
    };
    assert!(matches!(
        Rational::new_reserved(&n(0), &n(0), &mut policy),
        Err(RationalReserveError::ZeroDenominator(_))
    ));
    assert_eq!(
        policy.initialized, 0,
        "zero denominator keeps its original first failure"
    );
}

#[trace("FR-418-AC-2", "FR-418-AC-9", "FR-418-AC-11")]
#[test]
fn raw_rational_sizing_admits_actual_inline_amounts_and_preserves_native_size_rules() {
    let left = ratio(3, 4); // bit lengths2/3
    let right = ratio(5, 8); // bit lengths3/4
    for (operation, expected, initialized) in [
        (RationalArithmetic::Add(&left, &right), 7, 10),
        (RationalArithmetic::Subtract(&left, &right), 7, 10),
        (RationalArithmetic::Multiply(&left, &right), 7, 6),
        (RationalArithmetic::Divide(&left, &right), 6, 6),
        (RationalArithmetic::Negate(&left), 3, 2),
    ] {
        let mut events = Vec::with_capacity(256);
        let mut result = None;
        let actual = allocation_counter::measure(|| {
            result = Some(rational_arithmetic_bits_with_funding(
                operation,
                &mut |event| {
                    events.push(event);
                    Ok::<_, usize>(())
                },
            ));
        });
        assert_eq!(result, Some(Ok(n(expected))));
        assert_eq!(rational_arithmetic_bits(operation), n(expected));
        assert_eq!(
            actual.count_total, 0,
            "four fixed magnitude metadata values stay inline"
        );
        let numeric: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                ValueFundingRequest::InitializeInteger {
                    previous_limbs32,
                    initialized_limbs32,
                } => Some((*previous_limbs32, *initialized_limbs32)),
                _ => None,
            })
            .collect();
        assert_eq!(
            numeric,
            vec![(0, 1); initialized],
            "each fresh bits/sum amount is initialized once; max moves its choice"
        );
        for denied in 0..events.len() {
            let mut seen = 0;
            let stopped = rational_arithmetic_bits_with_funding(operation, &mut |event| {
                assert_eq!(event, events[seen]);
                let at = seen;
                seen += 1;
                if at == denied {
                    Err(at)
                } else {
                    Ok(())
                }
            });
            assert_eq!(stopped, Err(ValueFundingError::Policy(denied)));
            assert_eq!(seen, denied + 1);
        }
    }
}

#[trace("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9", "FR-418-AC-11")]
#[test]
fn decimal_representation_conversion_preserves_authored_scale_and_reduced_value() {
    for (coefficient, scale, expected) in [
        (11_750, 3, ratio(47, 4)),
        (-2_500, 3, ratio(-5, 2)),
        (0, 40, ratio(0, 1)),
        (7, 0, ratio(7, 1)),
    ] {
        let representation = DecimalRepresentation::new(n(coefficient), scale);
        let result = representation
            .to_rational_with_funding(&filament_exact::Bounds::new(filament_exact::ValueLimits { integer_bits: u64::MAX, decimal_digits: u64::MAX, scale_expansion: 4096, text_input_bytes: u64::MAX, text_scalars: u64::MAX, normalized_scalars: u64::MAX, unit_edges: u64::MAX, value_occurrences: u64::MAX }, filament_exact::Cancel::new()), &filament_exact::StorageBudget::new(filament_exact::StorageClass::Workspace, 1 << 30), &mut permit)
            .unwrap().unwrap();
        assert_eq!(result, expected);
        assert_eq!(
            representation
                .to_rational(
                    &filament_exact::Bounds::new(
                        filament_exact::ValueLimits {
                            integer_bits: u64::MAX,
                            decimal_digits: u64::MAX,
                            scale_expansion: u64::MAX,
                            text_input_bytes: u64::MAX,
                            text_scalars: u64::MAX,
                            normalized_scalars: u64::MAX,
                            unit_edges: u64::MAX,
                            value_occurrences: u64::MAX
                        },
                        filament_exact::Cancel::new()
                    ),
                    &filament_exact::StorageBudget::new(
                        filament_exact::StorageClass::Workspace,
                        1 << 30
                    )
                )
                .unwrap(),
            expected
        );
        assert_eq!(representation.coefficient(), &n(coefficient));
        assert_eq!(representation.scale(), scale);
    }
    let representation = DecimalRepresentation::new(n(1), u32::MAX);
    assert_eq!(
        representation.to_rational_with_funding(&filament_exact::Bounds::new(filament_exact::ValueLimits { integer_bits: u64::MAX, decimal_digits: u64::MAX, scale_expansion: 4096, text_input_bytes: u64::MAX, text_scalars: u64::MAX, normalized_scalars: u64::MAX, unit_edges: u64::MAX, value_occurrences: u64::MAX }, filament_exact::Cancel::new()), &filament_exact::StorageBudget::new(filament_exact::StorageClass::Workspace, 1 << 30), &mut |_| Err("pre-existing stop")),
        Ok(Err(filament_exact::Stop::ValueLimit { limit: filament_exact::LimitKind::ScaleExpansion, bound: 4096, needed: filament_exact::Needed::Exact(u64::from(u32::MAX)) }))
    );
}

#[trace("FR-418-AC-9", "FR-418-AC-11")]
#[test]
fn power_of_ten_sizing_preserves_exact_counts_and_admits_its_exponent_zero_result() {
    for (shift, expected) in [(0, 1), (1, 4), (2, 7), (9, 30), (40, 133), (200, 665)] {
        assert_eq!(
            power_of_ten_bits_with_funding(shift, &mut permit),
            Ok(n(expected))
        );
        assert_eq!(power_of_ten_bits(shift), n(expected));
    }
    let mut numeric = Vec::with_capacity(16);
    let mut blocks = 0;
    let value = power_of_ten_bits_with_funding(0, &mut |event| {
        match event {
            ValueFundingRequest::InitializeInteger {
                previous_limbs32,
                initialized_limbs32,
            } => numeric.push((previous_limbs32, initialized_limbs32)),
            ValueFundingRequest::Reserve { .. } => blocks += 1,
            _ => {}
        }
        Ok::<_, usize>(())
    })
    .unwrap();
    assert_eq!(value, n(1));
    assert_eq!(blocks, 0);
    assert_eq!(
        numeric,
        vec![(0, 1); 5],
        "shift amount, three absolute copies, fresh bit count; no repeated adoption"
    );
}

#[trace("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9", "FR-418-AC-11")]
#[test]
fn refusal_targets_copy_validated_domains_into_one_actual_native_box() {
    let integer = IntegerInterval::new(n(-5), n(20)).unwrap();
    let rational = RationalDomain::new(
        IntegerInterval::new(n(-5), n(20)).unwrap(),
        IntegerInterval::new(n(1), n(1000)).unwrap(),
    )
    .unwrap();
    for rational_target in [false, true] {
        let mut initialized = 0;
        let mut blocks = 0;
        let mut bytes = 0;
        let actual = allocation_counter::measure(|| {
            let mut before = |event| {
                match event {
                    ValueFundingRequest::InitializeInteger {
                        previous_limbs32,
                        initialized_limbs32,
                    } => {
                        assert_eq!((previous_limbs32, initialized_limbs32), (0, 1));
                        initialized += 1;
                    }
                    ValueFundingRequest::Reserve { bytes: requested } => {
                        blocks += 1;
                        bytes += requested;
                    }
                    _ => {}
                }
                Ok::<_, usize>(())
            };
            if rational_target {
                rational.refusal_target_with_funding(&mut before).unwrap();
            } else {
                integer.refusal_target_with_funding(&mut before).unwrap();
            }
        });
        assert_eq!(actual.count_total, 1);
        assert_eq!(actual.count_current, 0);
        assert_eq!(blocks, 1);
        let expected = if rational_target {
            std::mem::size_of::<RationalDomain>()
        } else {
            std::mem::size_of::<IntegerInterval>()
        };
        assert_eq!(bytes, expected);
        assert_eq!(actual.bytes_total, u64::try_from(expected).unwrap());
        assert_eq!(initialized, if rational_target { 4 } else { 2 });
    }
    let out = Refusal::RationalOutOfDomain {
        target: rational.refusal_target_with_funding(&mut permit).unwrap(),
    };
    let Refusal::RationalOutOfDomain { target: copied } = out else {
        unreachable!()
    };
    assert_eq!(copied.numerator().lower(), &n(-5));
    assert_eq!(copied.numerator().upper(), &n(20));
    assert_eq!(copied.denominator().lower(), &n(1));
    assert_eq!(copied.denominator().upper(), &n(1000));
    for carried in [false, true] {
        let target =
            InexactTarget::Integer(integer.refusal_target_with_funding(&mut permit).unwrap());
        let refusal = if carried {
            Refusal::InexactConversion { target }
        } else {
            Refusal::InexactDecimal { target }
        };
        let copied = match refusal {
            Refusal::InexactDecimal {
                target: InexactTarget::Integer(target),
            }
            | Refusal::InexactConversion {
                target: InexactTarget::Integer(target),
            } => target,
            _ => unreachable!(),
        };
        assert_eq!(copied.lower(), &n(-5));
        assert_eq!(copied.upper(), &n(20));
    }
    assert_eq!(integer.lower(), &n(-5));
    assert_eq!(rational.denominator().upper(), &n(1000));
}

#[trace("FR-418-AC-2", "FR-418-AC-4", "FR-418-AC-9", "FR-418-AC-11")]
#[test]
fn shared_ieee_integer_and_decimal_conversion_owners_fund_every_actual_event() {
    use filament_exact::{exact_to_ieee_with_funding, Decimal, ExactScalar, IeeeWidth};
    let integer = n(3);
    let half = Decimal::new(n(50), 2);
    let zero = Decimal::new(n(0), 0);
    for (source, expected) in [
        (ExactScalar::from(&integer), 0x4008_0000_0000_0000),
        (ExactScalar::from(&half), 0x3fe0_0000_0000_0000),
        (ExactScalar::from(&zero), 0),
    ] {
        let mut events = Vec::with_capacity(50_000);
        let mut meter = Bounds::new(limits(u64::MAX), filament_exact::Cancel::new());
        let mut answer = None;
        let actual = allocation_counter::measure(|| {
            answer = Some(exact_to_ieee_with_funding(
                source,
                IeeeWidth::Binary64,
                RoundingMode::NearestEven,
                &mut meter,
                &filament_exact::StorageBudget::new(
                    filament_exact::StorageClass::Workspace,
                    1 << 30,
                ),
                &mut |event| {
                    assert!(events.len() < events.capacity());
                    events.push(event);
                    Ok::<_, usize>(())
                },
            ));
        });
        let result = answer.unwrap().unwrap().completed().unwrap();
        assert_eq!(result.value().bits(), expected);
        assert!(result.flags().is_empty());
        let blocks: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                ValueFundingRequest::Reserve { bytes } if *bytes != 0 => Some(*bytes),
                _ => None,
            })
            .collect();
        assert_eq!(actual.count_total, u64::try_from(blocks.len()).unwrap());
        assert_eq!(
            actual.bytes_total,
            u64::try_from(blocks.iter().sum::<usize>()).unwrap()
        );
        for denied in 0..events.len() {
            let mut seen = 0;
            let stopped = exact_to_ieee_with_funding(
                source,
                IeeeWidth::Binary64,
                RoundingMode::NearestEven,
                &mut Bounds::new(limits(u64::MAX), filament_exact::Cancel::new()),
                &filament_exact::StorageBudget::new(
                    filament_exact::StorageClass::Workspace,
                    1 << 30,
                ),
                &mut |event| {
                    assert_eq!(event, events[seen]);
                    let at = seen;
                    seen += 1;
                    if at == denied {
                        Err(at)
                    } else {
                        Ok(())
                    }
                },
            );
            assert!(matches!(stopped,Err(ValueFundingError::Policy(at)) if at==denied));
            assert_eq!(seen, denied + 1);
        }
    }
}
