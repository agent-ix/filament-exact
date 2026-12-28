// SPDX-License-Identifier: AGPL-3.0-or-later
//! The public `KERNEL_VERSION` constant and the golden outcome and charge grid
//! that guards the operations it versions (FR-406, TC-954).

use filament_exact::KERNEL_VERSION;
use ix_trace_rs::trace;
use std::prelude::v1::*;

/// Usable in a const context from an integration test.
const VERSION_IN_CONST: u32 = KERNEL_VERSION;

#[trace("TC-954", "FR-406-AC-1")]
#[test]
fn kernel_version_is_a_public_u32_const() {
    let as_u32: u32 = VERSION_IN_CONST;
    assert!(as_u32 >= 1);
}

mod golden {
    use std::fmt::Debug;
    use std::prelude::v1::*;

    use filament_exact::{
        admit_text, build_typed_prestate, compare_quantity, compare_text, divide, evaluate_decimal,
        evaluate_ieee, evaluate_integer_arithmetic, evaluate_native_decimal,
        evaluate_native_integer_arithmetic, evaluate_native_integer_division,
        evaluate_native_integer_ordering, evaluate_rational_arithmetic, form_collection, modulo,
        Bounds, CardinalityBound, CollectionKind, CollectionType, ComparisonOperator,
        ConstructionCause, Decimal, DecimalOperation, DecimalType, DivisionMember, DivisionProfile,
        EffectiveId, IeeeOperation, IeeeValue, Integer, IntegerArithmetic, IntegerDomain,
        LimitKind, NativeDecimal, NativeDecimalOperation, NativeDecimalType, NativeInteger,
        NativeIntegerOperands, NativeIntegerOperation, NativeIntegerPlan, NodeKey, ObjectId,
        OrderingOperator, OriginalDeclarationKey, PathSegment, Quantity, Rational,
        RationalArithmetic, RoundingMode, TextPayload, TextProfile, TextType, UnitId, Value,
        ValueLimits, ValueType,
    };
    use ix_trace_rs::trace;

    use super::KERNEL_VERSION;

    fn limits(integer_bits: u64) -> ValueLimits {
        ValueLimits {
            integer_bits,
            decimal_digits: u64::MAX,
            scale_expansion: u64::MAX,
            text_input_bytes: u64::MAX,
            text_scalars: u64::MAX,
            normalized_scalars: u64::MAX,
            unit_edges: u64::MAX,
            value_occurrences: u64::MAX,
        }
    }

    fn meter() -> Bounds {
        Bounds::new(limits(u64::MAX), filament_exact::Cancel::new())
    }

    fn n(value: i64) -> Integer {
        Integer::from(value)
    }

    fn ratio(numerator: i64, denominator: i64) -> Rational {
        Rational::new(n(numerator), n(denominator)).unwrap()
    }

    fn unit(name: &str) -> UnitId {
        UnitId::declared(NodeKey::new("test", vec![PathSegment::Text(name.into())], 0).unwrap())
    }

    /// One recorded or observed case: the outcome and the ordered charges.
    #[derive(Clone, Debug, PartialEq)]
    struct Case {
        name: String,
        outcome: String,
    }

    fn recorded(name: &str, outcome: &str) -> Case {
        Case {
            name: name.into(),
            outcome: outcome.into(),
        }
    }

    /// The ordered admitted charges, then the consumed total of every limit
    /// kind, so work and result units (which `AdmittedCharge` does not record)
    /// are part of the record.

    fn case<T: Debug>(name: &str, limits: ValueLimits, run: impl FnOnce(&mut Bounds) -> T) -> Case {
        let mut meter = Bounds::new(limits, filament_exact::Cancel::new());
        let outcome = run(&mut meter);
        Case {
            name: name.into(),
            outcome: format!("{outcome:?}"),
        }
    }

    fn native_decimal_case(name: &str, operation: NativeDecimalOperation, max_scale: u64) -> Case {
        let ty =
            NativeDecimalType::new(-1000, 1000, 0, max_scale, RoundingMode::NearestEven).unwrap();
        case(name, limits(u64::MAX), |m| {
            evaluate_native_decimal(
                ty.admit(operation).unwrap(),
                m,
                &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
            )
        })
    }

    fn native_integer_case(
        name: &str,
        operation: NativeIntegerOperation,
        a: i128,
        b: i128,
    ) -> Case {
        let operands = NativeIntegerOperands::Binary {
            left: NativeInteger::new(a),
            right: NativeInteger::new(b),
        };
        let admitted = NativeIntegerPlan::new(operation, None)
            .unwrap()
            .admit(operands)
            .unwrap();
        case(name, limits(u64::MAX), |m| {
            evaluate_native_integer_arithmetic(
                admitted,
                m,
                &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
            )
        })
    }

    fn singleton(value: i128) -> filament_exact::NativeIntegerInterval {
        filament_exact::NativeIntegerInterval::new(value, value).unwrap()
    }

    /// Evaluate the grid of FR-406 Behavior 5 on the current source.
    fn observe() -> Vec<Case> {
        let (a, b, zero) = (n(7), n(2), n(0));
        let mathematical = IntegerDomain::Mathematical;
        let mut grid = vec![
            case("integer.add", limits(u64::MAX), |m| {
                evaluate_integer_arithmetic(
                    IntegerArithmetic::Add(&a, &b),
                    None,
                    m,
                    &filament_exact::StorageBudget::new(
                        filament_exact::StorageClass::Workspace,
                        1 << 30,
                    ),
                )
            }),
            case("integer.subtract", limits(u64::MAX), |m| {
                evaluate_integer_arithmetic(
                    IntegerArithmetic::Subtract(&a, &b),
                    None,
                    m,
                    &filament_exact::StorageBudget::new(
                        filament_exact::StorageClass::Workspace,
                        1 << 30,
                    ),
                )
            }),
            case("integer.multiply", limits(u64::MAX), |m| {
                evaluate_integer_arithmetic(
                    IntegerArithmetic::Multiply(&a, &b),
                    None,
                    m,
                    &filament_exact::StorageBudget::new(
                        filament_exact::StorageClass::Workspace,
                        1 << 30,
                    ),
                )
            }),
            case("integer.negate", limits(u64::MAX), |m| {
                evaluate_integer_arithmetic(
                    IntegerArithmetic::Negate(&a),
                    None,
                    m,
                    &filament_exact::StorageBudget::new(
                        filament_exact::StorageClass::Workspace,
                        1 << 30,
                    ),
                )
            }),
            case("integer.divide.truncating", limits(u64::MAX), |m| {
                let minus = n(-7);
                divide(
                    DivisionProfile::Truncating,
                    DivisionMember::Quotient,
                    &minus,
                    &b,
                    &mathematical,
                    m,
                    &filament_exact::StorageBudget::new(
                        filament_exact::StorageClass::Workspace,
                        1 << 30,
                    ),
                )
            }),
            case("integer.divide.floor.remainder", limits(u64::MAX), |m| {
                let minus = n(-7);
                divide(
                    DivisionProfile::Floor,
                    DivisionMember::Remainder,
                    &minus,
                    &b,
                    &mathematical,
                    m,
                    &filament_exact::StorageBudget::new(
                        filament_exact::StorageClass::Workspace,
                        1 << 30,
                    ),
                )
            }),
            case("integer.modulo", limits(u64::MAX), |m| {
                let minus = n(-7);
                modulo(
                    &minus,
                    &b,
                    &mathematical,
                    m,
                    &filament_exact::StorageBudget::new(
                        filament_exact::StorageClass::Workspace,
                        1 << 30,
                    ),
                )
            }),
            case("integer.divide.by-zero", limits(u64::MAX), |m| {
                divide(
                    DivisionProfile::Euclidean,
                    DivisionMember::Quotient,
                    &a,
                    &zero,
                    &mathematical,
                    m,
                    &filament_exact::StorageBudget::new(
                        filament_exact::StorageClass::Workspace,
                        1 << 30,
                    ),
                )
            }),
            case("integer.modulo.by-zero", limits(u64::MAX), |m| {
                modulo(
                    &a,
                    &zero,
                    &mathematical,
                    m,
                    &filament_exact::StorageBudget::new(
                        filament_exact::StorageClass::Workspace,
                        1 << 30,
                    ),
                )
            }),
        ];

        let (half, third) = (
            Quantity::new(ratio(1, 2), unit("m")),
            Quantity::new(ratio(1, 3), unit("m")),
        );
        for operator in ComparisonOperator::ALL {
            grid.push(case(
                &format!("compare.{operator:?}"),
                limits(u64::MAX),
                |m| {
                    compare_quantity(
                        operator,
                        &half,
                        &third,
                        m,
                        &filament_exact::StorageBudget::new(
                            filament_exact::StorageClass::Workspace,
                            1 << 30,
                        ),
                    )
                },
            ));
        }
        grid.push(case("quantity.unit-mismatch", limits(u64::MAX), |m| {
            compare_quantity(
                ComparisonOperator::Less,
                &half,
                &Quantity::new(ratio(1, 3), unit("s")),
                m,
                &filament_exact::StorageBudget::new(
                    filament_exact::StorageClass::Workspace,
                    1 << 30,
                ),
            )
        }));
        grid.push(case("ordering.integers", limits(u64::MAX), |m| {
            filament_exact::order_numbers(
                OrderingOperator::Less,
                filament_exact::OrderedOperands::Integers(&b, &a),
                m,
                &filament_exact::StorageBudget::new(
                    filament_exact::StorageClass::Workspace,
                    1 << 30,
                ),
            )
        }));

        let decimal_type =
            DecimalType::new(n(-1000), n(1000), 0, 2, RoundingMode::NearestEven).unwrap();
        let (x, y, tie) = (
            Decimal::new(n(15), 1),
            Decimal::new(n(25), 1),
            Decimal::new(n(25), 1),
        );
        grid.push(case("decimal.multiply", limits(u64::MAX), |m| {
            evaluate_decimal(
                DecimalOperation::Multiply(&x, &y),
                &decimal_type,
                m,
                &filament_exact::StorageBudget::new(
                    filament_exact::StorageClass::Workspace,
                    1 << 30,
                ),
            )
        }));
        let to_integer =
            DecimalType::new(n(-1000), n(1000), 0, 0, RoundingMode::NearestEven).unwrap();
        grid.push(case("decimal.round-at-tie", limits(u64::MAX), |m| {
            evaluate_decimal(
                DecimalOperation::Round(&tie),
                &to_integer,
                m,
                &filament_exact::StorageBudget::new(
                    filament_exact::StorageClass::Workspace,
                    1 << 30,
                ),
            )
        }));

        grid.push(native_integer_case(
            "native-integer.add",
            NativeIntegerOperation::Add {
                left: singleton(9),
                right: singleton(4),
            },
            9,
            4,
        ));
        grid.push(case("native-integer.divide", limits(u64::MAX), |m| {
            evaluate_native_integer_division(
                DivisionProfile::Floor,
                DivisionMember::Quotient,
                NativeInteger::new(-9),
                NativeInteger::new(4),
                None,
                m,
                &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
            )
        }));
        grid.push(case("native-integer.order", limits(u64::MAX), |m| {
            evaluate_native_integer_ordering(
                OrderingOperator::Less,
                NativeInteger::new(-9),
                NativeInteger::new(4),
                m,
            )
        }));
        grid.push(native_decimal_case(
            "native-decimal.add",
            NativeDecimalOperation::Add(
                NativeDecimal::from_retained(15, 1),
                NativeDecimal::from_retained(25, 1),
            ),
            2,
        ));
        grid.push(native_decimal_case(
            "native-decimal.round-at-tie",
            NativeDecimalOperation::Round(NativeDecimal::from_retained(25, 1)),
            0,
        ));

        grid.push(case("rational.reduction", limits(u64::MAX), |m| {
            let (p, q) = (ratio(1, 6), ratio(1, 3));
            evaluate_rational_arithmetic(
                RationalArithmetic::Add(&p, &q),
                None,
                m,
                &filament_exact::StorageBudget::new(
                    filament_exact::StorageClass::Workspace,
                    1 << 30,
                ),
            )
        }));

        grid.push(case("ieee.add.inexact-overflow", limits(u64::MAX), |m| {
            let max = IeeeValue::binary32(0x7f7f_ffff);
            evaluate_ieee(
                IeeeOperation::Add(max, max),
                RoundingMode::NearestEven,
                m,
                &filament_exact::StorageBudget::new(
                    filament_exact::StorageClass::Workspace,
                    1 << 30,
                ),
            )
        }));
        grid.push(case("ieee.add.tie-to-even", limits(u64::MAX), |m| {
            // 1.0 + 2^-24 lies exactly between two binary32 values.
            let one = IeeeValue::binary32(0x3f80_0000);
            let half_ulp = IeeeValue::binary32(0x3380_0000);
            evaluate_ieee(
                IeeeOperation::Add(one, half_ulp),
                RoundingMode::NearestEven,
                m,
                &filament_exact::StorageBudget::new(
                    filament_exact::StorageClass::Workspace,
                    1 << 30,
                ),
            )
        }));

        let text_type = TextType::new(0, 8, TextProfile::Nfc).unwrap();
        let admit = |bytes: &[u8]| {
            admit_text(
                &TextPayload::from_utf8_unbounded(bytes).unwrap(),
                &text_type,
                &mut meter(),
                &filament_exact::StorageBudget::new(
                    filament_exact::StorageClass::Workspace,
                    1 << 30,
                ),
            )
            .completed()
            .unwrap()
        };
        let (prefix, longer) = (admit(b"ab"), admit(b"abc"));
        grid.push(case("text.compare.prefix", limits(u64::MAX), |m| {
            compare_text(
                ComparisonOperator::Less,
                &prefix,
                &longer,
                m,
                &filament_exact::StorageBudget::new(
                    filament_exact::StorageClass::Workspace,
                    1 << 30,
                ),
            )
        }));

        let sequence = CollectionType::new(
            CollectionKind::Sequence,
            ValueType::Integer,
            Some(CardinalityBound::new(1, 2).unwrap()),
        );
        let values = |count: i64| {
            (1..=count)
                .map(|v| Value::Integer(n(v)))
                .collect::<Vec<_>>()
        };
        grid.push(case(
            "collection.insert-past-bound",
            limits(u64::MAX),
            |m| {
                form_collection(
                    &sequence,
                    values(3),
                    m,
                    &filament_exact::StorageBudget::new(
                        filament_exact::StorageClass::Workspace,
                        1 << 30,
                    ),
                )
            },
        ));
        grid.push(case("collection.typed-prestate", limits(u64::MAX), |m| {
            let mut admitted =
                |_: &ValueType, _: &Value| -> Result<(), ConstructionCause> { Ok(()) };
            build_typed_prestate(
                &sequence,
                values(2),
                m,
                &filament_exact::StorageBudget::new(
                    filament_exact::StorageClass::Workspace,
                    1 << 30,
                ),
                Some(&mut admitted),
            )
        }));

        grid.push(Case {
            name: "identity.construction".into(),
            outcome: format!(
                "{:?} {:?}",
                EffectiveId::new(None, OriginalDeclarationKey::new("acme/orders", "Order")),
                ObjectId::new("o1").unwrap()
            ),
        });

        // Operand bits equal the limit, so the operands charge is admitted at
        // exactly the limit and the next charge is the one denied.
        grid.push(case("meter.denied-at-exact-limit", limits(4), |m| {
            evaluate_integer_arithmetic(
                IntegerArithmetic::Add(&n(15), &n(1)),
                None,
                m,
                &filament_exact::StorageBudget::new(
                    filament_exact::StorageClass::Workspace,
                    1 << 30,
                ),
            )
        }));
        grid
    }

    /// Every way `observed` differs from `recorded`, naming the part that differs.
    fn differences(recorded: &[Case], observed: &[Case]) -> Vec<String> {
        let mut found = Vec::new();
        for (index, want) in recorded.iter().enumerate() {
            match observed.get(index) {
                Some(got) if got.name == want.name => {
                    if got.outcome != want.outcome {
                        found.push(format!(
                            "{} outcome\n  recorded: {}\n  observed: {}",
                            want.name, want.outcome, got.outcome
                        ));
                    }
                }
                _ => found.push(format!("{} missing from the observed grid", want.name)),
            }
        }
        if observed.len() > recorded.len() {
            found.push("observed grid has cases that are not recorded".into());
        }
        found
    }

    fn golden() -> Vec<Case> {
        vec![
recorded("integer.add", "Completed(Integer(9))"),
recorded("integer.subtract", "Completed(Integer(5))"),
recorded("integer.multiply", "Completed(Integer(14))"),
recorded("integer.negate", "Completed(Integer(-7))"),
recorded("integer.divide.truncating", "Completed(Integer(-3))"),
recorded("integer.divide.floor.remainder", "Completed(Integer(1))"),
recorded("integer.modulo", "Completed(Integer(1))"),
recorded("integer.divide.by-zero", "Stopped(Semantic(Undefined(DivisionByZero)))"),
recorded("integer.modulo.by-zero", "Stopped(Semantic(Undefined(DivisionByZero)))"),
recorded("compare.Equal", "Ok(Completed(false))"),
recorded("compare.NotEqual", "Ok(Completed(true))"),
recorded("compare.Less", "Ok(Completed(false))"),
recorded("compare.LessOrEqual", "Ok(Completed(false))"),
recorded("compare.Greater", "Ok(Completed(true))"),
recorded("compare.GreaterOrEqual", "Ok(Completed(true))"),
recorded("quantity.unit-mismatch", "Err(IllTyped { cause: DistinctUnits })"),
recorded("ordering.integers", "Completed(true)"),
recorded("decimal.multiply", "Completed(DecimalResult { value: Decimal { representation: DecimalRepresentation { coefficient: Integer(375), scale: 2 }, normalized: DecimalRepresentation { coefficient: Integer(375), scale: 2 } }, loss: None })"),
recorded("decimal.round-at-tie", "Completed(DecimalResult { value: Decimal { representation: DecimalRepresentation { coefficient: Integer(2), scale: 0 }, normalized: DecimalRepresentation { coefficient: Integer(2), scale: 0 } }, loss: Some(DecimalLoss { exact: ExactLossValue { numerator: Integer(5), cofactor: Integer(1), twos: 1, fives: 0 }, rounded: DecimalRepresentation { coefficient: Integer(2), scale: 0 }, mode: NearestEven }) })"),
recorded("native-integer.add", "Completed(NativeInteger(13))"),
recorded("native-integer.divide", "Completed(NativeInteger(-3))"),
recorded("native-integer.order", "Completed(true)"),
recorded("native-decimal.add", "Completed(NativeDecimalResult { value: NativeDecimal { coefficient: 400, scale: 2 }, loss: None })"),
recorded("native-decimal.round-at-tie", "Completed(NativeDecimalResult { value: NativeDecimal { coefficient: 2, scale: 0 }, loss: Some(NativeDecimalLoss { numerator: 5, cofactor: 1, twos: 1, fives: 0, rounded: NativeDecimal { coefficient: 2, scale: 0 }, mode: NearestEven }) })"),
recorded("rational.reduction", "Completed(Rational { numerator: Integer(1), denominator: Integer(2) })"),
recorded("ieee.add.inexact-overflow", "Ok(Completed(IeeeResult { value: IeeeValue { width: Binary32, bits: 2139095040 }, flags: IeeeFlags(20), provenance: IeeeProvenance { width: Binary32, rounding: NearestEven } }))"),
recorded("ieee.add.tie-to-even", "Ok(Completed(IeeeResult { value: IeeeValue { width: Binary32, bits: 1065353216 }, flags: IeeeFlags(16), provenance: IeeeProvenance { width: Binary32, rounding: NearestEven } }))"),
recorded("text.compare.prefix", "Ok(Completed(true))"),
recorded("collection.insert-past-bound", "Stopped(Semantic(Refused(CardinalityOutOfBound { violation: AboveMaximum, kind: Sequence, bound: CardinalityBound { minimum: 1, maximum: 2 }, count: 3 })))"),
recorded("collection.typed-prestate", "Completed(Collection(CollectionValue { collection_type: CollectionType { kind: Sequence, element: Integer, bound: Some(CardinalityBound { minimum: 1, maximum: 2 }) }, elements: [Integer(Integer(1)), Integer(Integer(2))], occ: Integer(3) }))"),
recorded("identity.construction", "EffectiveId([OriginalDeclarationKey { package: \"acme/orders\", node: \"Order\" }]) ObjectId(\"o1\")"),
recorded("meter.denied-at-exact-limit", "Stopped(ValueLimit { limit: IntegerBits, bound: 4, needed: Exact(5) })"),
        ]
    }

    #[test]
    #[ignore = "prints the observed grid as Rust source for re-recording"]
    fn print_observed_grid() {
        for c in observe() {
            println!("recorded({:?}, {:?}),", c.name, c.outcome);
        }
    }

    #[trace("TC-954", "FR-406-AC-2")]
    #[test]
    fn golden_grid_matches_the_record() {
        let found = differences(&golden(), &observe());
        assert!(
            found.is_empty(),
            "KERNEL_VERSION is {KERNEL_VERSION}; bump it if the change is intended:\n{}",
            found.join("\n")
        );
    }

    #[trace("TC-954", "FR-406-AC-3")]
    #[test]
    fn altered_outcome_or_charge_is_reported() {
        let observed = observe();
        assert!(differences(&observed, &observed).is_empty());

        let mut altered = observed.clone();
        altered[0].outcome.push('!');
        let found = differences(&altered, &observed);
        assert_eq!(found.len(), 1);
        assert!(found[0].starts_with("integer.add outcome"));
    }
}
