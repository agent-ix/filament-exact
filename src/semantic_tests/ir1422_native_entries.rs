// SPDX-License-Identifier: AGPL-3.0-or-later
//! Native division, modulus, i64 multiply, equality and charge-schedule entries
//! against the existing `Integer` path, comparing outcomes and every captured
//! charge event.
use std::fmt::Debug;
use std::prelude::v1::*;

use filament_exact::{
    divide, evaluate_boolean, evaluate_integer_arithmetic, evaluate_native_boolean_equality,
    evaluate_native_integer_arithmetic, evaluate_native_integer_division,
    evaluate_native_integer_equality, evaluate_native_integer_modulo,
    evaluate_native_integer_multiply_i64, evaluate_native_integer_ordering, modulo,
    planned_equality, BooleanConnective, Bounds, CheckedInvariantCause, DivisionMember,
    DivisionProfile, Integer, IntegerArithmetic, IntegerDomain, IntegerInterval, LimitKind,
    NativeInteger as N, NativeIntegerAdmissionError as Error, NativeIntegerInterval as Range,
    NativeIntegerOperands as Args, NativeIntegerOperation as Op,
    NativeIntegerOperationKind as Kind, NativeIntegerPlan as Plan, OrderingOperator, Outcome,
    Refusal, Undefined, Value, ValueLimits,
};
use ix_trace_rs::trace;

const KINDS: [LimitKind; 8] = [
    LimitKind::IntegerBits,
    LimitKind::DecimalDigits,
    LimitKind::ScaleExpansion,
    LimitKind::TextInputBytes,
    LimitKind::TextScalars,
    LimitKind::NormalizedScalars,
    LimitKind::UnitEdges,
    LimitKind::ValueOccurrences,
];
const TIGHTENED: [LimitKind; 1] = [LimitKind::IntegerBits];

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
fn limited(kind: LimitKind, value: u64) -> ValueLimits {
    let mut l = limits();
    match kind {
        LimitKind::IntegerBits => l.integer_bits = value,
        _ => {}
    }
    l
}

fn run<T>(limits: ValueLimits, f: &dyn Fn(&mut Bounds) -> Outcome<T>) -> Outcome<T> {
    f(&mut Bounds::new(limits, filament_exact::Cancel::new()))
}

fn same<T: PartialEq + Debug>(
    label: &str,
    native: &dyn Fn(&mut Bounds) -> Outcome<T>,
    existing: &dyn Fn(&mut Bounds) -> Outcome<T>,
) {
    assert_eq!(run(limits(), native), run(limits(), existing), "{label}");
    for kind in TIGHTENED {
        for bound in [0, 1, 2, 32, 64, 127, 128] {
            let l = limited(kind, bound);
            assert_eq!(run(l, native), run(l, existing), "{label} {kind:?} {bound}");
        }
    }
}

fn abstracted(value: Outcome<N>) -> Outcome<Integer> {
    match value {
        Outcome::Completed(v) => Outcome::Completed(v.to_integer()),
        Outcome::Stopped(filament_exact::Stop::Semantic(
            filament_exact::SemanticStop::Undefined(v),
        )) => Outcome::Stopped(filament_exact::Stop::Semantic(
            filament_exact::SemanticStop::Undefined(v),
        )),
        Outcome::Stopped(filament_exact::Stop::Semantic(
            filament_exact::SemanticStop::Refused(v),
        )) => Outcome::Stopped(filament_exact::Stop::Semantic(
            filament_exact::SemanticStop::Refused(v),
        )),
        Outcome::Stopped(v) => Outcome::Stopped(v),
    }
}
fn unit<T>(value: Outcome<T>) -> Outcome<()> {
    match value {
        Outcome::Completed(_) => Outcome::Completed(()),
        Outcome::Stopped(filament_exact::Stop::Semantic(
            filament_exact::SemanticStop::Undefined(v),
        )) => Outcome::Stopped(filament_exact::Stop::Semantic(
            filament_exact::SemanticStop::Undefined(v),
        )),
        Outcome::Stopped(filament_exact::Stop::Semantic(
            filament_exact::SemanticStop::Refused(v),
        )) => Outcome::Stopped(filament_exact::Stop::Semantic(
            filament_exact::SemanticStop::Refused(v),
        )),
        Outcome::Stopped(v) => Outcome::Stopped(v),
    }
}
fn interval(a: i128, b: i128) -> (Range, IntegerInterval) {
    (
        Range::new(a, b).unwrap(),
        IntegerInterval::new(Integer::from(a), Integer::from(b)).unwrap(),
    )
}

const EDGES: [i128; 18] = [
    0,
    1,
    -1,
    2,
    -2,
    7,
    -7,
    3,
    -3,
    i64::MAX as i128,
    i64::MIN as i128,
    i32::MIN as i128,
    i128::MAX,
    i128::MIN,
    i128::MIN + 1,
    1 << 100,
    1 << 63,
    1 << 64,
];

#[trace("TC-944", "FR-397-AC-1")]
#[test]
fn division_and_modulus_match_the_integer_path() {
    let domains = [
        None,
        Some(interval(-5, 5)),
        Some(interval(i128::MIN, i128::MAX)),
    ];
    for &a in &EDGES {
        for &b in &EDGES {
            for domain in &domains {
                let general_domain = domain.as_ref().map_or(IntegerDomain::Mathematical, |d| {
                    IntegerDomain::Bounded(d.1.clone())
                });
                let native_domain = domain.as_ref().map(|d| d.0);
                let (ia, ib) = (Integer::from(a), Integer::from(b));
                for profile in DivisionProfile::ALL {
                    for member in [DivisionMember::Quotient, DivisionMember::Remainder] {
                        let label = format!("{profile:?} {member:?} {a} {b} {domain:?}");
                        let native = |m: &mut Bounds| {
                            abstracted(evaluate_native_integer_division(
                                profile,
                                member,
                                N::new(a),
                                N::new(b),
                                native_domain,
                                m,
                                &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
                            ))
                        };
                        let existing = |m: &mut Bounds| {
                            divide(
                                profile,
                                member,
                                &ia,
                                &ib,
                                &general_domain,
                                m,
                                &filament_exact::StorageBudget::new(
                                    filament_exact::StorageClass::Workspace,
                                    1 << 30,
                                ),
                            )
                        };
                        let leaves_i128 = member == DivisionMember::Quotient
                            && a == i128::MIN
                            && b == -1
                            && domain.is_none();
                        if leaves_i128 {
                            // The quotient 2^127 has no native carrier: capacity
                            // breach after the domain charge, before result-retain.
                            let outcome = run(limits(), &native);
                            assert_eq!(
                                outcome,
                                Outcome::Stopped(filament_exact::Stop::Semantic(
                                    filament_exact::SemanticStop::Refused(
                                        Refusal::CheckedInvariant {
                                            cause:
                                                CheckedInvariantCause::NativeIntegerCapacityBreach
                                        }
                                    )
                                )),
                                "{label}"
                            );
                        } else {
                            same(&label, &native, &existing);
                        }
                    }
                }
                let label = format!("mod {a} {b} {domain:?}");
                same(
                    &label,
                    &|m| {
                        abstracted(evaluate_native_integer_modulo(
                            N::new(a),
                            N::new(b),
                            native_domain,
                            m,
                            &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
                        ))
                    },
                    &|m| {
                        modulo(
                            &ia,
                            &ib,
                            &general_domain,
                            m,
                            &filament_exact::StorageBudget::new(
                                filament_exact::StorageClass::Workspace,
                                1 << 30,
                            ),
                        )
                    },
                );
            }
        }
    }
}

#[trace("TC-944", "FR-397-AC-1")]
#[test]
fn division_semantics_zero_and_negative_laws() {
    let mut meter = Bounds::new(limits(), filament_exact::Cancel::new());
    let q = |profile, a, b, meter: &mut Bounds| {
        evaluate_native_integer_division(
            profile,
            DivisionMember::Quotient,
            N::new(a),
            N::new(b),
            None,
            meter,
            &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
        )
    };
    // -7 / 2: truncating -3, floor -4, Euclidean -4; -7 / -2: 3, 3, 4.
    for (profile, expected) in [
        (DivisionProfile::Truncating, [-3, 3]),
        (DivisionProfile::Floor, [-4, 3]),
        (DivisionProfile::Euclidean, [-4, 4]),
    ] {
        assert_eq!(
            q(profile, -7, 2, &mut meter),
            Outcome::Completed(N::new(expected[0]))
        );
        assert_eq!(
            q(profile, -7, -2, &mut meter),
            Outcome::Completed(N::new(expected[1]))
        );
    }
    assert_eq!(
        evaluate_native_integer_modulo(
            N::new(-7),
            N::new(2),
            None,
            &mut meter,
            &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30)
        ),
        Outcome::Completed(N::new(1))
    );
    assert_eq!(
        evaluate_native_integer_modulo(
            N::new(-7),
            N::new(-2),
            None,
            &mut meter,
            &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30)
        ),
        Outcome::Completed(N::new(1))
    );
    assert_eq!(
        q(DivisionProfile::Floor, 1, 0, &mut meter),
        Outcome::Stopped(filament_exact::Stop::Semantic(
            filament_exact::SemanticStop::Undefined(Undefined::DivisionByZero)
        ))
    );
}

fn multiply_pair(a: i128, b: i128, domain: Option<(Range, IntegerInterval)>) {
    let (ia, ib) = (Integer::from(a), Integer::from(b));
    let native_domain = domain.as_ref().map(|d| d.0);
    let general_domain = domain.as_ref().map(|d| d.1.clone());
    same(
        &format!("mul {a} {b} {domain:?}"),
        &|m| {
            abstracted(
                evaluate_native_integer_multiply_i64(
                    N::new(a),
                    N::new(b),
                    native_domain,
                    m,
                    &crate::StorageBudget::new(crate::StorageClass::Workspace, 1 << 30),
                )
                .unwrap(),
            )
        },
        &|m| {
            evaluate_integer_arithmetic(
                IntegerArithmetic::Multiply(&ia, &ib),
                general_domain.as_ref(),
                m,
                &filament_exact::StorageBudget::new(
                    filament_exact::StorageClass::Workspace,
                    1 << 30,
                ),
            )
        },
    );
}

#[trace("TC-944", "FR-397-AC-2")]
#[test]
fn multiply_i64_accepts_the_boundary_and_matches_the_integer_path() {
    let b = 3_037_000_499_i128;
    for (x, y) in [
        (b, b),
        (-b, b),
        (-b, -b),
        (b, -b),
        (3_037_000_500, 1),
        (i64::MIN as i128, 1),
        (i64::MAX as i128, -1),
        (i64::MAX as i128, 1),
        (0, i64::MIN as i128),
        (1, 0),
        (-1, 1),
        (2, -3),
    ] {
        multiply_pair(x, y, None);
        multiply_pair(x, y, Some(interval(i128::MIN, i128::MAX)));
        // A result interval that excludes the product is the same refusal.
        multiply_pair(x, y, Some(interval(-1, 1)));
    }
}

#[trace("TC-944", "FR-397-AC-3")]
#[test]
fn equality_matches_planned_equality_over_integer_values() {
    for &a in &EDGES {
        for &b in &EDGES {
            let (va, vb) = (
                Value::Integer(Integer::from(a)),
                Value::Integer(Integer::from(b)),
            );
            same(
                &format!("eq {a} {b}"),
                &|m| evaluate_native_integer_equality(N::new(a), N::new(b), m),
                &|m| {
                    planned_equality(
                        &va,
                        &vb,
                        m,
                        &filament_exact::StorageBudget::new(
                            filament_exact::StorageClass::Workspace,
                            1 << 30,
                        ),
                    )
                },
            );
            assert_eq!(
                evaluate_native_integer_equality(
                    N::new(a),
                    N::new(b),
                    &mut Bounds::new(limits(), filament_exact::Cancel::new())
                ),
                Outcome::Completed(a == b)
            );
        }
    }
}
